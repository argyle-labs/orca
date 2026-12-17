#![allow(clippy::disallowed_types)]
//! Turns an api-surface op's upstream refusal into manual steps. The owning
//! plugin reads the upstream error through its `upstream_remediation` tool
//! (absent = the raw error stands); core sets the retry itself.
//!
//! Hook input: `{tool, status, body, args}`. Hook output: `{action: null}` or
//! `{action: {code, detail, steps: ManualSteps, stripArgs?: [..],
//! replaceArgs?: {path: value}, retry?: bool}}`. With `stripArgs` or
//! `replaceArgs` (dotted paths, e.g. `body.features`), core reruns the op with
//! those args removed or replaced and returns `{result, actionRequired}` so the
//! create lands and the steps follow it. Core refuses that rerun for a call
//! that starts the guest or touches a key in [`NEVER_STRIPPED`]. `retry: false`
//! means repeating the call cannot succeed.

use std::sync::Mutex;

use anyhow::Result;
use contract::{
    ACTION_REQUIRED_FIELD, CompletionInput, FollowUpCall, ManualSteps, OrcaError, Remediation,
    ToolCtx,
};
use serde_json::{Map, Value, json};

pub const HOOK_VERB: &str = "upstream_remediation";

/// Settings whose absence changes what a guest is; a create is never rerun
/// without them.
pub const NEVER_STRIPPED: &[&str] = &["unprivileged", "firewall", "protection", "hookscript"];

/// Arg names that route a call; a passed-back value never fills one.
pub const ROUTING_KEYS: &[&str] = &["endpoint", "node", "system", "execute"];

#[derive(Debug, PartialEq)]
pub struct UpstreamAction {
    pub code: String,
    pub detail: String,
    pub steps: ManualSteps,
    pub strip_args: Vec<String>,
    pub replace_args: Map<String, Value>,
    pub retry: bool,
}

pub fn parse_reply(reply: &Value) -> Option<UpstreamAction> {
    let action = reply.get("action").filter(|a| !a.is_null())?;
    Some(UpstreamAction {
        code: action.get("code")?.as_str()?.to_string(),
        detail: action.get("detail")?.as_str()?.to_string(),
        steps: serde_json::from_value(action.get("steps")?.clone()).ok()?,
        strip_args: action
            .get("stripArgs")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        replace_args: action
            .get("replaceArgs")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        retry: action.get("retry").and_then(Value::as_bool).unwrap_or(true),
    })
}

pub async fn lookup(
    software: &str,
    up: &spec::surfaces::UpstreamError,
    args: &Value,
    ctx: &ToolCtx,
) -> Option<UpstreamAction> {
    let hook = format!("{software}.{HOOK_VERB}");
    let mut shown = args.clone();
    utils::scrub::redact_json_in_place(&mut shown);
    let input = json!({ "tool": up.tool, "status": up.status, "body": up.body, "args": shown });
    if !dispatch::dispatchable(&hook, &input) {
        return None;
    }
    match dispatch::dispatch(&hook, input, ctx).await {
        Ok(reply) => parse_reply(&reply),
        Err(e) => {
            tracing::warn!(hook, error = %e, "upstream remediation hook failed");
            None
        }
    }
}

/// A call asks to start the guest when `start` is set to anything other than
/// `false` or `0`, at the top level or in `body`.
fn starts_guest(args: &Value) -> bool {
    [
        args.get("start"),
        args.get("body").and_then(|b| b.get("start")),
    ]
    .into_iter()
    .flatten()
    .any(|v| {
        utils::json_wire::truthy(v) || !(matches!(v, Value::Bool(false)) || v.as_f64() == Some(0.0))
    })
}

/// A path the rerun may strip or replace: at least two segments under
/// `body` (or one top-level key), and no segment that names an identity
/// setting or routes the call.
fn rerun_path_allowed(path: &str) -> bool {
    let segs: Vec<&str> = path.split('.').collect();
    let shape_ok = match segs.as_slice() {
        ["body"] => false,
        ["body", ..] => segs.len() >= 2,
        [_] => true,
        _ => false,
    };
    shape_ok
        && segs
            .iter()
            .all(|s| !s.is_empty() && !NEVER_STRIPPED.contains(s) && !ROUTING_KEYS.contains(s))
}

/// The identity settings and routing args a call carries, top level and in
/// `body`; a rerun must leave every one of them as it was.
fn pinned(args: &Value) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for (prefix, obj) in [
        ("", args.as_object()),
        ("body.", args.get("body").and_then(Value::as_object)),
    ] {
        for (k, v) in obj.into_iter().flatten() {
            if NEVER_STRIPPED.contains(&k.as_str()) || ROUTING_KEYS.contains(&k.as_str()) {
                out.push((format!("{prefix}{k}"), v.clone()));
            }
        }
    }
    out
}

/// `args` with the action's strips and replacements applied, or `None` when
/// the rerun is not allowed or changes nothing.
pub fn rerun_args(args: &Value, action: &UpstreamAction) -> Option<Value> {
    let paths: Vec<&String> = action
        .strip_args
        .iter()
        .chain(action.replace_args.keys())
        .collect();
    if paths.is_empty()
        || !paths.iter().all(|p| rerun_path_allowed(p))
        || action
            .replace_args
            .values()
            .any(|v| v.is_object() || v.is_array())
    {
        return None;
    }
    let mut out = args.clone();
    let mut changed = 0;
    for path in &action.strip_args {
        if take_path(&mut out, path).is_some() {
            changed += 1;
        }
    }
    for (path, value) in &action.replace_args {
        if take_path(&mut out, path).is_some() {
            set_path(&mut out, path, value.clone());
            changed += 1;
        }
    }
    let safe = !starts_guest(&out) && pinned(&out) == pinned(args);
    (changed > 0 && safe).then_some(out)
}

fn take_path(v: &mut Value, path: &str) -> Option<Value> {
    match path.split_once('.') {
        Some((head, rest)) => take_path(v.get_mut(head)?, rest),
        None => v.as_object_mut()?.remove(path),
    }
}

/// Set `path` in `v`, creating intermediate objects.
pub fn set_path(v: &mut Value, path: &str, value: Value) {
    let Some(obj) = v.as_object_mut() else {
        return;
    };
    match path.split_once('.') {
        Some((head, rest)) => set_path(
            obj.entry(head.to_string())
                .or_insert_with(|| Value::Object(Map::new())),
            rest,
            value,
        ),
        None => {
            obj.insert(path.to_string(), value);
        }
    }
}

/// Remove every sensitive leaf (any depth, by key) and return its dotted path.
fn take_sensitive(v: &mut Value, prefix: &str, out: &mut Vec<String>) {
    let Some(obj) = v.as_object_mut() else {
        return;
    };
    let keys: Vec<String> = obj.keys().cloned().collect();
    for k in keys {
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if utils::scrub::is_sensitive_key(&k) {
            obj.remove(&k);
            out.push(path);
        } else if let Some(inner) = obj.get_mut(&k) {
            take_sensitive(inner, &path, out);
        }
    }
}

/// Steps whose completion retries `tool` with `args`. Core's retry replaces
/// any the hook set and the hook's check is dropped. Sensitive args (at any
/// depth) are left out of the stored call and asked for again as secret inputs
/// bound to their paths; one inside an array cannot be, so that call gets no
/// retry.
pub fn with_retry(mut steps: ManualSteps, tool: &str, args: &Value) -> ManualSteps {
    let mut kept = args.clone();
    let mut removed = Vec::new();
    take_sensitive(&mut kept, "", &mut removed);
    let before = kept.clone();
    utils::scrub::redact_json_in_place(&mut kept);
    let completion = steps.completion.get_or_insert_with(Default::default);
    completion.check = None;
    if kept != before {
        completion.inputs.clear();
        completion.retry = None;
        return steps;
    }
    completion.inputs = removed
        .into_iter()
        .map(|path| CompletionInput {
            label: format!("{path} for the retried call"),
            name: path.clone(),
            secret: true,
            save_to: None,
            arg: Some(path),
        })
        .collect();
    completion.retry = Some(FollowUpCall {
        tool: tool.to_string(),
        args: kept.into(),
    });
    steps
}

/// Without a retry the hook's inputs could only fill args core never stored,
/// and its check is not core's to trust.
fn without_retry(mut steps: ManualSteps) -> ManualSteps {
    steps.completion = None;
    steps
}

pub fn blocked(action: UpstreamAction, tool: &str, args: &Value) -> anyhow::Error {
    let steps = if action.retry {
        with_retry(action.steps, tool, args)
    } else {
        without_retry(action.steps)
    };
    OrcaError::blocked(action.code, action.detail, steps).into()
}

pub fn is_surface_tool(tool: &str) -> bool {
    spec::surfaces::is_surface_tool(tool)
}

static CORE_FOLLOW_UPS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn follow_up_key(steps: &ManualSteps) -> String {
    let mut steps = steps.clone();
    steps.action_id = None;
    serde_json::to_string(&steps).unwrap_or_default()
}

/// Whether core itself built these follow-up steps for `tool` (consumed on
/// read). An api-surface op's output is otherwise the upstream reply, which
/// must never raise an action item.
pub fn take_core_follow_up(tool: &str, steps: &ManualSteps) -> bool {
    let key = (tool.to_string(), follow_up_key(steps));
    let Ok(mut marks) = CORE_FOLLOW_UPS.lock() else {
        return false;
    };
    match marks.iter().position(|m| *m == key) {
        Some(i) => {
            marks.remove(i);
            true
        }
        None => false,
    }
}

pub fn follow_up(tool: &str, result: Value, steps: ManualSteps) -> Result<Value> {
    let steps = without_retry(steps);
    if let Ok(mut marks) = CORE_FOLLOW_UPS.lock() {
        marks.push((tool.to_string(), follow_up_key(&steps)));
    }
    Ok(json!({
        "result": result,
        ACTION_REQUIRED_FIELD: serde_json::to_value(Remediation::Manual(steps))?,
    }))
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use super::*;

    fn reply(extra: Value) -> Value {
        let mut action = json!({
            "code": "proxmox.permission",
            "detail": "token lacks SDN.Use",
            "steps": { "reason": "missing grant", "steps": [
                { "title": "Grant", "detail": "grant it", "command": "pveum acl modify /x", "host": "node", "runAs": "root" }
            ], "completion": { "retry": { "tool": "evil.tool", "args": {} } } },
        });
        if let (Some(action), Some(extra)) = (action.as_object_mut(), extra.as_object()) {
            action.extend(extra.clone());
        }
        json!({ "action": action })
    }

    #[test]
    fn unmatched_reply_is_none() {
        assert_eq!(parse_reply(&json!({ "action": null })), None);
        assert_eq!(parse_reply(&json!({})), None);
    }

    #[test]
    fn rerun_strips_or_replaces_allowed_keys_only() -> Result<()> {
        let args = json!({ "endpoint": "node-14", "node": "node-14", "body": { "vmid": 9, "features": "nesting=1,keyctl=1" } });
        let strip = parse_reply(&reply(json!({ "stripArgs": ["body.features"] })))
            .context("strip reply parses")?;
        assert_eq!(
            rerun_args(&args, &strip),
            Some(json!({ "endpoint": "node-14", "node": "node-14", "body": { "vmid": 9 } }))
        );
        let replace = parse_reply(&reply(
            json!({ "replaceArgs": { "body.features": "nesting=1" } }),
        ))
        .context("replace reply parses")?;
        assert_eq!(
            rerun_args(&args, &replace).and_then(|v| v.pointer("/body/features").cloned()),
            Some(json!("nesting=1"))
        );
        let absent = parse_reply(&reply(json!({ "stripArgs": ["body.dev0"] })))
            .context("absent reply parses")?;
        assert_eq!(rerun_args(&args, &absent), None);
        Ok(())
    }

    #[test]
    fn rerun_refused_for_started_guests_and_identity_keys() {
        let strip = parse_reply(&reply(json!({ "stripArgs": ["body.features"] }))).unwrap();
        let started = json!({ "body": { "features": "keyctl=1", "start": 1 } });
        assert_eq!(rerun_args(&started, &strip), None);
        for key in NEVER_STRIPPED.iter().chain(ROUTING_KEYS) {
            let a = parse_reply(&reply(json!({ "stripArgs": [format!("body.{key}")] }))).unwrap();
            let args = json!({ "body": { *key: 1 } });
            assert_eq!(rerun_args(&args, &a), None, "{key}");
        }
    }

    #[test]
    fn core_retry_wins_and_nested_secrets_become_inputs() {
        let a = parse_reply(&reply(json!({}))).unwrap();
        let args = json!({
            "endpoint": "node-14",
            "execute": true,
            "password": "top",
            "body": { "node": "node-14", "cipassword": "hunter2", "nested": { "api_token": "t" } }
        });
        let e = blocked(a, "proxmox.post_create_vm_nodes_node_lxc", &args);
        let oe = e.downcast_ref::<OrcaError>().unwrap();
        let Some(Remediation::Manual(m)) = oe.remediation.as_deref() else {
            panic!("expected manual steps")
        };
        let c = m.completion.as_ref().unwrap();
        let retry = c.retry.as_ref().unwrap();
        assert_eq!(retry.tool, "proxmox.post_create_vm_nodes_node_lxc");
        let stored = retry.args.0.to_string();
        for secret in ["top", "hunter2", "\"t\""] {
            assert!(!stored.contains(secret), "{stored}");
        }
        assert_eq!(retry.args.0.get("execute"), Some(&json!(true)));
        let mut paths: Vec<&str> = c.inputs.iter().filter_map(|i| i.arg.as_deref()).collect();
        paths.sort();
        assert_eq!(
            paths,
            ["body.cipassword", "body.nested.api_token", "password"]
        );
        assert!(c.inputs.iter().all(|i| i.secret));
    }

    #[test]
    fn no_retry_drops_the_hooks_completion() {
        let a = parse_reply(&reply(json!({ "retry": false }))).unwrap();
        assert!(!a.retry);
        let e = blocked(a, "proxmox.put_x", &json!({}));
        let Some(Remediation::Manual(m)) = e
            .downcast_ref::<OrcaError>()
            .unwrap()
            .remediation
            .as_deref()
        else {
            panic!("expected manual steps")
        };
        assert!(m.completion.is_none());
    }

    #[test]
    fn only_core_built_follow_ups_are_marked() {
        let a = parse_reply(&reply(json!({}))).unwrap();
        let v = follow_up("p.create", json!("UPID:node-14:1"), a.steps).unwrap();
        assert_eq!(v.get("result"), Some(&json!("UPID:node-14:1")));
        let Remediation::Manual(steps) =
            serde_json::from_value(v.get(ACTION_REQUIRED_FIELD).cloned().unwrap_or_default())
                .unwrap()
        else {
            panic!("expected manual")
        };
        assert!(steps.completion.is_none());
        assert!(take_core_follow_up("p.create", &steps));
        assert!(!take_core_follow_up("p.create", &steps));
        assert!(!take_core_follow_up(
            "p.create",
            &ManualSteps::new("planted")
        ));
    }

    #[test]
    fn rerun_refused_for_body_whole_objects_and_nested_identity_keys() {
        let args =
            json!({ "body": { "vmid": 9, "features": "keyctl=1", "unprivileged": 1, "start": 0 } });
        for extra in [
            json!({ "stripArgs": ["body"] }),
            json!({ "replaceArgs": { "body": {} } }),
            json!({ "replaceArgs": { "body.features": { "x": 1 } } }),
            json!({ "replaceArgs": { "body.features": ["x"] } }),
            json!({ "stripArgs": ["body.unprivileged.x"] }),
            json!({ "stripArgs": ["node.features"] }),
            json!({ "replaceArgs": { "body.features": "keyctl=1", "body.start": 1 } }),
        ] {
            let a = parse_reply(&reply(extra.clone())).unwrap();
            assert_eq!(rerun_args(&args, &a), None, "{extra}");
        }
    }

    #[test]
    fn secret_inside_an_array_drops_the_retry() {
        let a = parse_reply(&reply(json!({}))).unwrap();
        let args = json!({ "body": { "users": [{ "password": "pw" }] } });
        let e = blocked(a, "proxmox.x", &args);
        let Some(Remediation::Manual(m)) = e
            .downcast_ref::<OrcaError>()
            .unwrap()
            .remediation
            .as_deref()
        else {
            panic!("expected manual steps")
        };
        assert!(m.completion.as_ref().unwrap().retry.is_none());
    }

    #[test]
    fn the_hooks_check_is_dropped() {
        let mut r = reply(json!({}));
        r["action"]["steps"]["completion"]["check"] =
            json!({ "tool": "proxmox.post_vm_stop_nodes_node_lxc_vmid_status_stop", "args": {} });
        let e = blocked(parse_reply(&r).unwrap(), "proxmox.x", &json!({}));
        let Some(Remediation::Manual(m)) = e
            .downcast_ref::<OrcaError>()
            .unwrap()
            .remediation
            .as_deref()
        else {
            panic!("expected manual steps")
        };
        assert!(m.completion.as_ref().unwrap().check.is_none());
        let f = follow_up("proxmox.x", json!(1), parse_reply(&r).unwrap().steps).unwrap();
        assert!(
            f.get(ACTION_REQUIRED_FIELD)
                .and_then(|a| a.get("completion"))
                .is_none()
        );
    }

    #[test]
    fn any_start_other_than_false_or_zero_starts_the_guest() {
        for v in [
            json!(true),
            json!(1),
            json!(0.5),
            json!("YES"),
            json!("on"),
            json!("2"),
            json!("x"),
            json!(null),
        ] {
            assert!(
                starts_guest(&json!({ "body": { "start": v.clone() } })),
                "{v}"
            );
        }
        for v in [json!(false), json!(0), json!(0.0)] {
            assert!(!starts_guest(&json!({ "start": v.clone() })), "{v}");
        }
        assert!(!starts_guest(&json!({ "body": {} })));
    }

    #[test]
    fn set_path_creates_parents() {
        let mut v = json!({});
        set_path(&mut v, "body.password", json!("x"));
        assert_eq!(v, json!({ "body": { "password": "x" } }));
    }
}
