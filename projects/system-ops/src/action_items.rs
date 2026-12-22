use contract::{
    ACTION_REQUIRED_FIELD, ActionItem, ActionState, CallerIdentity, ManualSteps, OrcaError,
    Remediation, SaveTarget,
};
use derive_tool::orca_tool;
use plugin_loader::upstream_remediation::{ROUTING_KEYS, set_path};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use sha2::{Digest, Sha256};
use utils::json::JsonRpcValue;

fn dedup_key(tool: &str, code: Option<&str>, steps: &ManualSteps) -> String {
    let mut steps = steps.clone();
    steps.action_id = None;
    let mut h = Sha256::new();
    h.update(tool.as_bytes());
    h.update([0]);
    h.update(code.unwrap_or_default().as_bytes());
    h.update([0]);
    h.update(serde_json::to_vec(&steps).unwrap_or_default());
    utils::hash::hex_encode(&h.finalize())
}

fn namespace(tool: &str) -> &str {
    tool.split('.').next().unwrap_or(tool)
}

/// Whether `steps` may be kept for `tool`: the retry is `tool` itself, and the
/// check and every saved value belong to `tool`'s plugin.
#[must_use]
pub fn admissible(tool: &str, steps: &ManualSteps) -> bool {
    let Some(c) = &steps.completion else {
        return true;
    };
    let owned = |name: &str| {
        name.strip_prefix(namespace(tool))
            .is_some_and(|rest| rest.starts_with('.'))
    };
    c.retry.as_ref().is_none_or(|r| r.tool == tool)
        && c.check
            .as_ref()
            .is_none_or(|k| owned(&k.tool) && read_only(&k.tool))
        && c.inputs.iter().all(|i| match &i.save_to {
            Some(SaveTarget::Secret { name }) => owned(name),
            Some(SaveTarget::Setting { key }) => owned(key),
            None => true,
        })
        && c.inputs
            .iter()
            .all(|i| i.arg.is_none() || c.retry.is_some())
}

/// A check only reads: it is neither a data mutation nor execute-gated.
fn read_only(tool: &str) -> bool {
    !dispatch::tool_roles::is_data_mutation(tool)
        && !dispatch::tool_roles::plugin_execute_gated(tool)
        && !dispatch::execute_gated_names().contains(&tool)
}

fn raise(
    tool: &str,
    caller: Option<&CallerIdentity>,
    code: Option<&str>,
    detail: &str,
    steps: &ManualSteps,
) -> Option<String> {
    if !admissible(tool, steps) {
        tracing::warn!(
            tool,
            "action item refused: its completion reaches outside the tool"
        );
        return None;
    }
    let key = dedup_key(tool, code, steps);
    let stored = db::open_default().and_then(|conn| {
        db::action_items::raise(
            &conn,
            db::action_items::Raise {
                dedup_key: &key,
                tool,
                code,
                detail,
                steps,
                caller: caller.map(|c| (c.username.as_str(), c.role.as_str())),
            },
        )
    });
    match stored {
        Ok(item) => Some(item.id),
        Err(e) => {
            tracing::error!(tool, error = %e, "could not persist action item");
            None
        }
    }
}

/// Keep `steps` for `tool` and stamp the id, or strip a completion that
/// reaches outside the tool so nobody acts on it.
fn keep(
    tool: &str,
    caller: Option<&CallerIdentity>,
    code: Option<&str>,
    detail: &str,
    steps: &mut ManualSteps,
) {
    match raise(tool, caller, code, detail, steps) {
        Some(id) => steps.action_id = Some(id),
        None if !admissible(tool, steps) => steps.completion = None,
        None => {}
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DbActionSink;

impl dispatch::ActionSink for DbActionSink {
    fn blocked(&self, tool: &str, caller: Option<&CallerIdentity>, err: &mut OrcaError) {
        let Some(Remediation::Manual(steps)) = err.remediation.as_deref_mut() else {
            return;
        };
        keep(tool, caller, err.code.as_deref(), &err.message, steps);
    }

    fn follow_up(&self, tool: &str, caller: Option<&CallerIdentity>, out: &mut JsonRpcValue) {
        if plugin_loader::upstream_remediation::is_surface_tool(tool) {
            stamp_follow_up(tool, caller, out, true);
            return;
        }
        if stamp_follow_up(tool, caller, out, false) {
            return;
        }
        let Some(JsonRpcValue::String(payload)) = out.get_mut("payload") else {
            return;
        };
        let Ok(mut inner) = serde_json::from_str::<JsonRpcValue>(payload) else {
            return;
        };
        if stamp_follow_up(tool, caller, &mut inner, false) {
            *payload = inner.to_string();
        }
    }
}

/// Persist follow-up steps found under `actionRequired` and stamp their id.
/// A unit item carries them inside its JSON `payload` string. For an
/// api-surface op (`core_only`) only steps core built count.
fn stamp_follow_up(
    tool: &str,
    caller: Option<&CallerIdentity>,
    out: &mut JsonRpcValue,
    core_only: bool,
) -> bool {
    let Some(slot) = out.get_mut(ACTION_REQUIRED_FIELD) else {
        return false;
    };
    let Ok(Remediation::Manual(mut steps)) = serde_json::from_value(slot.clone()) else {
        return false;
    };
    if core_only && !plugin_loader::upstream_remediation::take_core_follow_up(tool, &steps) {
        return false;
    }
    let reason = steps.reason.clone();
    keep(tool, caller, None, &reason, &mut steps);
    if let Ok(v) = serde_json::to_value(Remediation::Manual(steps)) {
        *slot = v;
    }
    true
}

pub fn install_sink() {
    dispatch::set_action_sink(Box::new(DbActionSink));
}

// ── action.list ──────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct ActionListArgs {
    #[arg(long)]
    #[orca(description = "`pending` (default) | `running` | `completed` | `dismissed` | `all`.")]
    pub state: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionListOutput {
    pub items: Vec<ActionItem>,
}

#[orca_tool(
    id = "2d001a0a-3fc1-79eb-8752-a18b2c4861d6",
    domain = "action",
    verb = "list",
    role = "admin",
    description = "List operator action items: steps orca needs a person to carry out before it retries a blocked call. Pending items by default, newest first."
)]
fn action_list(args: ActionListArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<ActionListOutput> {
    let ActionListArgs { state } = args;
    let state = match state.as_deref() {
        None => Some(ActionState::Pending),
        Some("all") => None,
        Some(s) => Some(ActionState::parse(s).ok_or_else(|| {
            OrcaError::invalid(format!(
                "state must be pending | running | completed | dismissed | all, got '{s}'"
            ))
        })?),
    };
    let conn = db::open_default()?;
    Ok(ActionListOutput {
        items: db::action_items::list(&conn, state)?,
    })
}

// ── action.complete ──────────────────────────────────────────────────────────

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionCompleteArgs {
    #[arg(long)]
    #[schemars(description = "Id of the pending action item.")]
    #[arg(help = "Id of the pending action item")]
    pub id: utils::id::Id,
    #[arg(long = "value")]
    #[serde(default)]
    #[schemars(description = "Plain values the item asks for, as `name=value`; repeatable.")]
    #[arg(help = "Plain values the item asks for, as `name=value`; repeatable")]
    pub values: Vec<String>,
    #[arg(long = "secret-value")]
    #[serde(default)]
    #[schemars(description = "Secret values the item asks for, as `name=value`; repeatable.")]
    #[arg(help = "Secret values the item asks for, as `name=value`; repeatable")]
    pub secret_values: Vec<String>,
}

impl std::fmt::Debug for ActionCompleteArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActionCompleteArgs")
            .field("id", &self.id)
            .field("values", &self.values)
            .field("secret_values", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionCompleteOutput {
    pub item: ActionItem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Output of the retried call, when the item retries one.")]
    pub retried: Option<contract::JsonAny>,
}

fn parse_values(values: &[String]) -> anyhow::Result<Map<String, JsonRpcValue>> {
    values
        .iter()
        .map(|kv| {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| OrcaError::invalid("a value is not name=value".to_owned()))?;
            Ok((k.to_owned(), JsonRpcValue::String(v.to_owned())))
        })
        .collect()
}

fn path_present(v: &JsonRpcValue, path: &str) -> bool {
    path.split('.')
        .try_fold(v, |cur, seg| cur.get(seg))
        .is_some()
}

/// The values the item asks for, each from the plain or secret set its input
/// names. Errors on a missing value or one passed in the wrong set.
pub fn collect_values(
    steps: &ManualSteps,
    plain: &Map<String, JsonRpcValue>,
    secret: &Map<String, JsonRpcValue>,
) -> anyhow::Result<Map<String, JsonRpcValue>> {
    let completion = steps.completion.as_deref().cloned().unwrap_or_default();
    completion
        .inputs
        .iter()
        .map(|input| {
            let (from, wrong) = if input.secret {
                (secret, plain)
            } else {
                (plain, secret)
            };
            if wrong.contains_key(&input.name) {
                return Err(OrcaError::invalid(format!(
                    "'{}' goes in {}",
                    input.name,
                    if input.secret {
                        "secretValues"
                    } else {
                        "values"
                    }
                ))
                .into());
            }
            let v = from.get(&input.name).ok_or_else(|| {
                OrcaError::invalid(format!("missing value '{}' ({})", input.name, input.label))
            })?;
            Ok((input.name.clone(), v.clone()))
        })
        .collect()
}

/// The retry arguments: the stored call plus every passed-back value bound to
/// an argument. A value may only fill an argument the stored call left out,
/// and never one that routes the call.
pub fn retry_args(
    steps: &ManualSteps,
    values: &Map<String, JsonRpcValue>,
) -> anyhow::Result<JsonRpcValue> {
    let completion = steps.completion.as_deref().cloned().unwrap_or_default();
    let mut args = completion
        .retry
        .as_ref()
        .map_or_else(|| JsonRpcValue::Object(Map::new()), |r| r.args.0.clone());
    for input in &completion.inputs {
        let Some(arg) = &input.arg else { continue };
        if arg.split('.').any(|seg| ROUTING_KEYS.contains(&seg)) || path_present(&args, arg) {
            return Err(OrcaError::invalid(format!(
                "value '{}' may not set the argument '{arg}'",
                input.name
            ))
            .into());
        }
        if let Some(v) = values.get(&input.name) {
            set_path(&mut args, arg, v.clone());
        }
    }
    Ok(args)
}

fn save_values(
    tool: &str,
    steps: &ManualSteps,
    values: &Map<String, JsonRpcValue>,
) -> anyhow::Result<()> {
    let Some(completion) = &steps.completion else {
        return Ok(());
    };
    if !admissible(tool, steps) {
        return Err(OrcaError::forbidden("this action item saves outside its plugin").into());
    }
    let conn = db::open_default()?;
    for input in &completion.inputs {
        let (Some(target), Some(JsonRpcValue::String(v))) =
            (&input.save_to, values.get(&input.name))
        else {
            continue;
        };
        match target {
            SaveTarget::Secret { name } => secrets::put_inline_value(&conn, name, v)?,
            SaveTarget::Setting { key } => db::settings::set(&conn, key, v)?,
        }
    }
    Ok(())
}

/// Plain values shorter than this are not redacted from text: they would
/// mangle ordinary words without hiding anything. Secrets are always redacted.
const MIN_REDACTED_LEN: usize = 4;

/// RFC 3986 percent-encoding: everything but unreserved characters.
fn rfc3986(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `text` with every match of `needle` replaced by `***`, ASCII case ignored.
fn replace_ci(text: &str, needle: &str) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    let (hay, pat) = (text.to_ascii_lowercase(), needle.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (i, _) in hay.match_indices(&pat) {
        if i >= last {
            out.push_str(text.get(last..i).unwrap_or_default());
            out.push_str("***");
            last = i + pat.len();
        }
    }
    out.push_str(text.get(last..).unwrap_or_default());
    out
}

fn written_forms(v: &str) -> Vec<(String, bool)> {
    let json = serde_json::to_string(v).unwrap_or_default();
    let form: String = url::form_urlencoded::byte_serialize(v.as_bytes()).collect();
    vec![
        (v.to_owned(), false),
        (json.trim_matches('"').to_owned(), false),
        (rfc3986(v), true),
        (form.replace('+', "%20"), true),
        (form, true),
    ]
}

/// `text` with every passed-back value replaced by `***`, as written, JSON
/// escaped or percent-encoded (form or RFC 3986, hex digits in any case).
pub fn redact(
    text: &str,
    plain: &Map<String, JsonRpcValue>,
    secret: &Map<String, JsonRpcValue>,
) -> String {
    let long_plain = plain
        .values()
        .filter_map(JsonRpcValue::as_str)
        .filter(|v| v.chars().count() >= MIN_REDACTED_LEN);
    let secrets = secret.values().filter_map(JsonRpcValue::as_str);
    long_plain
        .chain(secrets)
        .filter(|v| !v.is_empty())
        .flat_map(written_forms)
        .fold(text.to_owned(), |t, (form, encoded)| {
            if encoded {
                replace_ci(&t, &form)
            } else {
                t.replace(&form, "***")
            }
        })
}

/// Who may complete an item: the caller who made the blocked call, or an
/// owner-level (super-admin) caller.
fn authorize_completer(item: &ActionItem, caller: Option<&CallerIdentity>) -> anyhow::Result<()> {
    let Some(caller) = caller else {
        return Err(OrcaError::forbidden("completing an action item needs a caller").into());
    };
    let originator = item.principal.as_deref() == Some(caller.username.as_str());
    if originator || dispatch::tool_roles::satisfies(&caller.role, "super-admin") {
        return Ok(());
    }
    Err(OrcaError::forbidden(format!(
        "only {} or an owner can complete this action item",
        item.principal.as_deref().unwrap_or("its originator")
    ))
    .into())
}

/// The completing caller holds at least the role of whoever made the blocked
/// call, and that role is enough for the retried tool.
fn authorize_retry(item: &ActionItem, caller: Option<&CallerIdentity>) -> anyhow::Result<()> {
    let Some(retry) = item
        .steps
        .completion
        .as_ref()
        .and_then(|c| c.retry.as_ref())
    else {
        return Ok(());
    };
    let origin = item.role.as_deref().ok_or_else(|| {
        OrcaError::forbidden("this action item has no recorded caller; it cannot retry")
    })?;
    let caller_role = caller.map(|c| c.role.as_str()).unwrap_or_default();
    if !dispatch::tool_roles::satisfies(caller_role, origin)
        || !dispatch::tool_roles::satisfies(
            origin,
            dispatch::tool_roles::required_role(&retry.tool),
        )
    {
        return Err(OrcaError::forbidden(format!(
            "retrying {} needs the role of the caller who made it ({origin})",
            retry.tool
        ))
        .into());
    }
    Ok(())
}

async fn run_completion(
    item: &ActionItem,
    values: &Map<String, JsonRpcValue>,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<Option<JsonRpcValue>> {
    let call_args = retry_args(&item.steps, values)?;
    save_values(&item.tool, &item.steps, values)?;
    let completion = item
        .steps
        .completion
        .as_deref()
        .cloned()
        .unwrap_or_default();
    if let Some(check) = &completion.check {
        let mut args = check.args.0.clone();
        if let Some(obj) = args.as_object_mut() {
            obj.remove(contract::plan::EXECUTE_FIELD);
        }
        dispatch::dispatch(&check.tool, args, ctx)
            .await
            .map_err(|e| e.context("check"))?;
    }
    match &completion.retry {
        Some(retry) => Ok(Some(
            dispatch::dispatch(&retry.tool, call_args, ctx)
                .await
                .map_err(|e| e.context(format!("retry of {}", retry.tool)))?,
        )),
        None => Ok(None),
    }
}

#[orca_tool(
    id = "ed8d7a97-abb2-7060-8c04-feec9e44fe11",
    domain = "action",
    verb = "complete",
    role = "admin",
    description = "[MUTATES STATE] Mark an action item done: claim it, save the values it asks for, run its check, then retry the blocked call. The item returns to pending, with the failure recorded, when the check or the retry fails."
)]
async fn action_complete(
    args: ActionCompleteArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ActionCompleteOutput> {
    let conn = db::open_default()?;
    let item = db::action_items::get(&conn, &args.id)?
        .ok_or_else(|| OrcaError::not_found(format!("no action item '{}'", args.id)))?;
    let plain = parse_values(&args.values)?;
    let secret = parse_values(&args.secret_values)?;
    let values = collect_values(&item.steps, &plain, &secret)?;
    retry_args(&item.steps, &values)?;
    let caller = ctx.relay_caller();
    authorize_completer(&item, caller.as_ref())?;
    authorize_retry(&item, caller.as_ref())?;
    if !db::action_items::transition(
        &conn,
        &item.id,
        ActionState::Pending,
        ActionState::Running,
        None,
    )? {
        return Err(
            OrcaError::conflict(format!("action item '{}' is not pending", item.id)).into(),
        );
    }
    let result = run_completion(&item, &values, ctx).await;
    let conn = db::open_default()?;
    match result {
        Ok(retried) => {
            let outcome = match &retried {
                Some(_) => "done; call retried",
                None => "done",
            };
            if let Err(e) = db::action_items::transition(
                &conn,
                &item.id,
                ActionState::Running,
                ActionState::Completed,
                Some(outcome),
            ) {
                release(&conn, &item.id, &format!("{e:#}"));
                return Err(e);
            }
            Ok(ActionCompleteOutput {
                item: db::action_items::get(&conn, &item.id)?.unwrap_or(item),
                retried: retried.map(Into::into),
            })
        }
        Err(e) => {
            let text = redact(&format!("{e:#}"), &plain, &secret);
            release(&conn, &item.id, &text);
            Err(OrcaError::unavailable(format!(
                "action item '{}' is not done yet: {text}",
                item.id
            ))
            .into())
        }
    }
}

/// Return a claimed item to pending with `outcome`; a failure here is logged,
/// and `action.dismiss` still clears a stuck claim.
fn release(conn: &db::Conn, id: &str, outcome: &str) {
    if let Err(e) = db::action_items::transition(
        conn,
        id,
        ActionState::Running,
        ActionState::Pending,
        Some(outcome),
    ) {
        tracing::error!(id, error = %e, "could not release action item claim");
    }
}

// ── action.dismiss ───────────────────────────────────────────────────────────

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionDismissArgs {
    #[arg(long)]
    pub id: utils::id::Id,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActionDismissOutput {
    pub dismissed: bool,
}

#[orca_tool(
    id = "f9b46a5a-9be4-7549-8f46-97e849537a9e",
    domain = "action",
    verb = "dismiss",
    role = "admin",
    description = "[MUTATES STATE] Drop a pending action item, or one stuck in running, without retrying its call."
)]
fn action_dismiss(
    args: ActionDismissArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ActionDismissOutput> {
    let ActionDismissArgs { id } = args;
    let conn = db::open_default()?;
    let mut dismissed = false;
    for from in [ActionState::Pending, ActionState::Running] {
        dismissed = dismissed
            || db::action_items::transition(
                &conn,
                &id,
                from,
                ActionState::Dismissed,
                Some("dismissed"),
            )?;
    }
    Ok(ActionDismissOutput { dismissed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::{Completion, CompletionInput, FollowUpCall};
    use serde_json::json;

    const CREATE: &str = "proxmox.post_create_vm_nodes_node_lxc";

    fn input(name: &str, secret: bool, arg: Option<&str>) -> CompletionInput {
        CompletionInput {
            name: name.into(),
            label: name.into(),
            secret,
            save_to: None,
            arg: arg.map(Into::into),
        }
    }

    fn steps_with(
        inputs: Vec<CompletionInput>,
        retry_tool: &str,
        check: Option<&str>,
    ) -> ManualSteps {
        ManualSteps::new("token lacks SDN.Use")
            .step("Grant", "grant")
            .command("sudo /usr/sbin/pveum acl modify '/x' --tokens 'orca@pve!orca' --roles 'PVESDNUser'")
            .on("a Proxmox cluster node", "a sudoer")
            .completion(Completion {
                inputs,
                check: check.map(|t| FollowUpCall {
                    tool: t.into(),
                    args: json!({}).into(),
                }),
                retry: Some(FollowUpCall {
                    tool: retry_tool.into(),
                    args: json!({ "endpoint": "node-14", "node": "node-14", "execute": true, "body": { "vmid": 9 } }).into(),
                }),
            })
    }

    fn steps() -> ManualSteps {
        steps_with(
            vec![input("body.password", true, Some("body.password"))],
            CREATE,
            None,
        )
    }

    fn map(pairs: &[(&str, &str)]) -> Map<String, JsonRpcValue> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect()
    }

    #[test]
    fn only_completions_inside_the_raising_tool_are_admissible() {
        assert!(admissible(CREATE, &steps()));
        assert!(!admissible(
            CREATE,
            &steps_with(vec![], "secrets.put", None)
        ));
        assert!(!admissible(
            CREATE,
            &steps_with(vec![], CREATE, Some("system.update"))
        ));
        assert!(admissible(
            CREATE,
            &steps_with(vec![], CREATE, Some("proxmox.access_coverage"))
        ));
        let mut saving = steps_with(vec![], CREATE, None);
        saving
            .completion
            .as_mut()
            .unwrap()
            .inputs
            .push(CompletionInput {
                save_to: Some(SaveTarget::Secret {
                    name: "auth.admin_password".into(),
                }),
                ..input("x", true, None)
            });
        assert!(!admissible(CREATE, &saving));
        saving.completion.as_mut().unwrap().inputs[0].save_to = Some(SaveTarget::Setting {
            key: "proxmox.node-14.note".into(),
        });
        assert!(admissible(CREATE, &saving));
        assert!(!admissible(
            "proxmoxx.y",
            &steps_with(vec![], "proxmoxx.y", Some("proxmox.z"))
        ));
    }

    #[test]
    fn retry_args_fill_only_the_args_left_out() {
        let values = map(&[("body.password", "pw")]);
        let args = retry_args(&steps(), &values).unwrap();
        assert_eq!(args["body"]["password"], "pw");
        assert_eq!(args["node"], "node-14");
        for arg in ["node", "endpoint", "body.vmid", "execute", "body.node"] {
            let s = steps_with(vec![input("v", false, Some(arg))], CREATE, None);
            let e = retry_args(&s, &map(&[("v", "x")])).unwrap_err();
            assert!(e.to_string().contains("may not set"), "{arg}: {e}");
        }
    }

    #[test]
    fn secret_inputs_come_only_from_secret_values() {
        let s = steps();
        let e = collect_values(&s, &map(&[("body.password", "pw")]), &Map::new()).unwrap_err();
        assert!(e.to_string().contains("secretValues"), "{e}");
        let e = collect_values(&s, &Map::new(), &Map::new()).unwrap_err();
        assert!(e.to_string().contains("missing value"), "{e}");
        let v = collect_values(&s, &Map::new(), &map(&[("body.password", "pw")])).unwrap();
        assert_eq!(v["body.password"], "pw");
    }

    #[test]
    fn failure_text_is_redacted() {
        let none = Map::new();
        let text = redact(
            "retry failed: bad password hunter2!",
            &map(&[("p", "hunter2")]),
            &none,
        );
        assert_eq!(text, "retry failed: bad password ***!");
        let values = map(&[("p", "a \"b\" c/d~*"), ("q", "ab")]);
        let text = redact(
            r#"body {"password":"a \"b\" c/d~*"} form ?p=a+%22b%22+c%2Fd%7E* lower a%20%22b%22%20c%2fd%7e* rfc a%20%22b%22%20c%2Fd~%2A ab"#,
            &values,
            &none,
        );
        assert_eq!(
            text,
            r#"body {"password":"***"} form ?p=*** lower *** rfc *** ab"#
        );
    }

    #[test]
    fn short_secrets_are_redacted_short_plain_values_are_not() {
        let text = redact(
            "pin 42 and id 7",
            &map(&[("id", "7")]),
            &map(&[("pin", "42")]),
        );
        assert_eq!(text, "pin *** and id 7");
    }

    #[test]
    fn only_the_originator_or_an_owner_completes() {
        let conn = db::testing::test_conn().unwrap();
        let a = raised(&conn, &steps());
        let who = |name: &str, role: &str| CallerIdentity {
            user_id: "u".into(),
            username: name.into(),
            role: role.into(),
            can_mutate: true,
        };
        assert!(authorize_completer(&a, Some(&who("alice", "admin"))).is_ok());
        assert!(authorize_completer(&a, Some(&who("bob", "super-admin"))).is_ok());
        assert!(authorize_completer(&a, Some(&who("bob", "admin"))).is_err());
        assert!(authorize_completer(&a, None).is_err());
    }

    #[test]
    fn dedup_key_ignores_the_stamped_id() {
        let mut stamped = steps();
        stamped.action_id = Some("x".into());
        assert_eq!(
            dedup_key("t", Some("c"), &steps()),
            dedup_key("t", Some("c"), &stamped)
        );
        assert_ne!(
            dedup_key("t", Some("c"), &steps()),
            dedup_key("u", Some("c"), &steps())
        );
    }

    fn raised(conn: &db::Conn, s: &ManualSteps) -> ActionItem {
        let key = dedup_key(CREATE, Some("c"), s);
        db::action_items::raise(
            conn,
            db::action_items::Raise {
                dedup_key: &key,
                tool: CREATE,
                code: Some("c"),
                detail: "d",
                steps: s,
                caller: Some(("alice", "admin")),
            },
        )
        .unwrap()
    }

    #[test]
    fn a_check_must_only_read() {
        let gated = "proxmox.post_vm_stop_nodes_node_lxc_vmid_status_stop";
        dispatch::tool_roles::install_plugin_tools([(
            gated.to_owned(),
            dispatch::tool_roles::PluginToolPolicy::from_manifest(
                dispatch::tool_roles::ToolRole::Admin,
            )
            .execute_gated(true)
            .data_mutation(true),
        )]);
        assert!(!admissible(
            CREATE,
            &steps_with(vec![], CREATE, Some(gated))
        ));
        assert!(admissible(
            CREATE,
            &steps_with(vec![], CREATE, Some("proxmox.access_coverage"))
        ));
    }

    #[test]
    fn bad_input_is_refused_before_the_claim() {
        let conn = db::testing::test_conn().unwrap();
        let s = steps_with(vec![input("v", false, Some("node"))], CREATE, None);
        let a = raised(&conn, &s);
        let values = collect_values(&a.steps, &map(&[("v", "x")]), &Map::new()).unwrap();
        assert!(retry_args(&a.steps, &values).is_err());
        assert_eq!(
            db::action_items::get(&conn, &a.id).unwrap().unwrap().state,
            ActionState::Pending
        );
    }

    #[test]
    fn a_failed_completion_releases_and_a_stuck_claim_can_be_dismissed() {
        let conn = db::testing::test_conn().unwrap();
        let a = raised(&conn, &steps());
        let claim = |id: &str| {
            db::action_items::transition(
                &conn,
                id,
                ActionState::Pending,
                ActionState::Running,
                None,
            )
            .unwrap()
        };
        assert!(claim(&a.id));
        release(&conn, &a.id, "retry failed: ***");
        let back = db::action_items::get(&conn, &a.id).unwrap().unwrap();
        assert_eq!(back.state, ActionState::Pending);
        assert_eq!(back.outcome.as_deref(), Some("retry failed: ***"));
        assert!(claim(&a.id));
        assert!(
            db::action_items::transition(
                &conn,
                &a.id,
                ActionState::Running,
                ActionState::Dismissed,
                Some("dismissed")
            )
            .unwrap()
        );
    }

    #[test]
    fn retry_needs_the_originating_role() {
        let conn = db::testing::test_conn().unwrap();
        let a = raised(&conn, &steps());
        let who = |role: &str| CallerIdentity {
            user_id: "u".into(),
            username: "bob".into(),
            role: role.into(),
            can_mutate: true,
        };
        assert!(authorize_retry(&a, Some(&who("admin"))).is_ok());
        assert!(authorize_retry(&a, Some(&who("read"))).is_err());
        assert!(authorize_retry(&a, None).is_err());
        let mut orphan = a;
        orphan.role = None;
        assert!(authorize_retry(&orphan, Some(&who("admin"))).is_err());
    }

    #[test]
    fn claim_lets_exactly_one_completion_run() {
        let conn = db::testing::test_conn().unwrap();
        let a = raised(&conn, &steps());
        let claim = || {
            db::action_items::transition(
                &conn,
                &a.id,
                ActionState::Pending,
                ActionState::Running,
                None,
            )
            .unwrap()
        };
        assert!(claim());
        assert!(!claim());
        assert!(
            db::action_items::transition(
                &conn,
                &a.id,
                ActionState::Running,
                ActionState::Pending,
                Some("retry failed")
            )
            .unwrap()
        );
        assert!(claim());
    }
}
