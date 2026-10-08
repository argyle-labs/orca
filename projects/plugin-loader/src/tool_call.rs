// Tool args and outputs cross this seam as opaque JSON, exactly as they do in
// `dispatch::ErasedTool::run_json`.
#![allow(clippy::disallowed_types)]

//! Host side of the `tool.call` capability: a plugin tool calling an orca tool.
//!
//! The call runs as the verified caller of the plugin invocation that asked
//! for it — the identity #776 forwards on `Frame::Invoke` — and is gated
//! exactly as that caller's direct call would be: the per-tool role check every
//! authenticated surface applies, then `dispatch`, whose execute gate and
//! execute authorization act on the same identity. A plugin cannot widen what
//! its caller may do, and with no verified caller there is nothing to act as,
//! so the call is refused.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use anyhow::{Result, anyhow, bail};
use contract::{CallerIdentity, ToolCtx};
use plugin_proto::VerifiedCaller;
use plugin_toolkit::abi::ToolCall;
use serde_json::Value;

/// Builds the base context a `tool.call` dispatches under — the same service
/// wiring the daemon's REST and MCP surfaces use. Installed by the host.
pub type CtxFactory = dyn Fn() -> Result<ToolCtx> + Send + Sync;

static CTX_FACTORY: OnceLock<Box<CtxFactory>> = OnceLock::new();

/// Plugins blocked in a `tool.call`. Each plugin session serves one invoke at a
/// time, so a call that lands back on one of them would wait on itself.
static IN_FLIGHT: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Install the context factory. First call wins.
pub fn set_ctx_factory(factory: Box<CtxFactory>) {
    if CTX_FACTORY.set(factory).is_err() {
        tracing::warn!("tool.call context factory already installed; ignoring second install");
    }
}

/// Run one `tool.call` for plugin `principal`, as `caller`.
pub fn handle(principal: &str, args: Value, caller: Option<&VerifiedCaller>) -> Result<Value> {
    let call: ToolCall =
        serde_json::from_value(args).map_err(|e| anyhow!("tool.call: bad payload: {e}"))?;
    let Some(caller) = caller else {
        bail!(
            "tool.call {} refused: the invocation of plugin '{principal}' carries no verified \
             caller, so there is no identity to run it as",
            call.tool
        );
    };
    let caller = CallerIdentity {
        user_id: caller.user_id.clone(),
        username: caller.username.clone(),
        role: caller.role.clone(),
        can_mutate: caller.can_mutate,
    };
    let tool_args: Value = if call.args_json.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_str(&call.args_json)
            .map_err(|e| anyhow!("tool.call {}: args_json is not JSON: {e}", call.tool))?
    };
    let (tool_args, peer, correlation_id) = dispatch::take_ambient(tool_args);

    if let Err(required) =
        dispatch::tool_roles::may_invoke(&call.tool, Some(&caller.role), caller.can_mutate)
    {
        bail!(
            "tool.call {} requires role '{required}'; caller '{}' has '{}'",
            call.tool,
            caller.username,
            caller.role
        );
    }

    let owner = plugin_owner(&call.tool);
    let _flight = InFlight::enter(principal, &call.tool, owner.as_deref())?;

    // A plugin-owned tool is invoked here, on this blocking thread, the way
    // `dispatch`'s dynamic fallback does it — only with the identity in hand.
    if peer.is_none()
        && let Some((backing, software)) = crate::backing_for(&call.tool)
    {
        let result = backing.invoke(&call.tool, tool_args, Some(crate::wire_caller(&caller)));
        return crate::parse_invoke_result(result, &call.tool, &software);
    }

    let factory = CTX_FACTORY
        .get()
        .ok_or_else(|| anyhow!("tool.call unavailable: this host has no tool context"))?;
    let mut ctx = factory()?;
    ctx.set_verified_caller(Some(caller.clone()));
    ctx.set_caller(Some(caller));
    ctx.set_peer(peer);
    ctx.set_correlation_id(correlation_id);
    run_on_tool_runtime(call.tool, tool_args, ctx)
}

/// The plugin that serves `tool`, if any.
fn plugin_owner(tool: &str) -> Option<String> {
    crate::backing_for(tool).map(|(_, software)| software)
}

/// Marks `principal` as blocked in a `tool.call` for its lifetime.
struct InFlight(String);

impl InFlight {
    fn enter(principal: &str, tool: &str, owner: Option<&str>) -> Result<Self> {
        let mut guard = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        let set = guard.get_or_insert_with(HashSet::new);
        if let Some(owner) = owner {
            refuse_reentry(principal, tool, owner, set)?;
        }
        set.insert(principal.to_string());
        Ok(Self(principal.to_string()))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut guard = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(set) = guard.as_mut() {
            set.remove(&self.0);
        }
    }
}

fn refuse_reentry(
    principal: &str,
    tool: &str,
    owner: &str,
    in_flight: &HashSet<String>,
) -> Result<()> {
    if owner == principal {
        bail!(
            "tool.call {tool} refused: plugin '{principal}' cannot call its own tools through orca"
        );
    }
    if in_flight.contains(owner) {
        bail!(
            "tool.call {tool} refused: plugin '{owner}' is itself waiting in a tool.call, so the \
             call would never be served"
        );
    }
    Ok(())
}

/// Run a dispatch to completion on a runtime of its own. The capability is
/// served on whatever thread drives the plugin invoke, which may already be
/// inside a runtime where blocking on another is not allowed.
fn run_on_tool_runtime(tool: String, args: Value, ctx: ToolCtx) -> Result<Value> {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("orca-tool-call")
            .enable_all()
            .build()
            .expect("build tool.call runtime")
    });
    let (tx, rx) = std::sync::mpsc::channel();
    rt.spawn(async move {
        _ = tx.send(dispatch::dispatch(&tool, args, &ctx).await);
    });
    rx.recv()
        .map_err(|_| anyhow!("tool.call: the dispatch task ended without a result"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::prelude::*;
    use serde_json::json;
    use std::sync::Arc;

    #[orca_struct(args)]
    pub struct ProbeArgs {
        #[arg(long)]
        #[serde(default)]
        pub tag: String,
    }

    #[orca_struct]
    pub struct ProbeOut {
        pub user: String,
        pub tag: String,
    }

    /// Reports who it ran as.
    #[orca_tool(domain = "tcall", verb = "detail", role = "read")]
    async fn tcall_detail(args: ProbeArgs, ctx: &ToolCtx) -> Result<ProbeOut> {
        Ok(ProbeOut {
            user: ctx.caller().map(|c| c.username).unwrap_or_default(),
            tag: args.tag,
        })
    }

    /// Gated by default: an admin data mutation that plans unless opted in.
    #[orca_tool(domain = "tcall", verb = "update")]
    async fn tcall_update(args: ProbeArgs, ctx: &ToolCtx) -> Result<ProbeOut> {
        Ok(ProbeOut {
            user: ctx.caller().map(|c| c.username).unwrap_or_default(),
            tag: args.tag,
        })
    }

    fn install() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            dispatch::tool_roles::install(dispatch::role_table());
            dispatch::tool_roles::install_mutations(dispatch::data_mutation_names());
            set_ctx_factory(Box::new(|| {
                use contract::config::{Config, Model};
                Ok(ToolCtx::new(Arc::new(Config {
                    anthropic_api_key: None,
                    lmstudio_url: String::new(),
                    ollama_url: String::new(),
                    default_model: Model::LMStudio {
                        id: String::new(),
                        url: String::new(),
                    },
                    app_dir: std::path::PathBuf::from("/tmp"),
                    memory_root: std::path::PathBuf::from("/tmp"),
                    db_path: std::path::PathBuf::from("/tmp/orca-tool-call-test.db"),
                    ports: Default::default(),
                })))
            }));
        });
    }

    fn who(name: &str, role: &str) -> VerifiedCaller {
        VerifiedCaller {
            user_id: format!("u-{name}"),
            username: name.into(),
            role: role.into(),
            can_mutate: false,
        }
    }

    fn call(tool: &str, args: Value) -> Value {
        json!({ "tool": tool, "args_json": args.to_string() })
    }

    #[test]
    fn dispatches_as_the_caller() {
        install();
        let out = handle(
            "mylar3",
            call("tcall.detail", json!({ "tag": "t1" })),
            Some(&who("alice", "admin")),
        )
        .unwrap();
        assert_eq!(out, json!({ "user": "alice", "tag": "t1" }));
    }

    #[test]
    fn the_callers_role_gates_the_call() {
        install();
        let err = handle(
            "mylar3",
            call("tcall.detail", json!({})),
            Some(&who("bob", "member")),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("requires role 'read'") && err.contains("bob"),
            "{err}"
        );

        // A read caller clears the read gate but not an admin verb, opted in or not.
        let read = who("carol", "read");
        assert!(handle("mylar3", call("tcall.detail", json!({})), Some(&read)).is_ok());
        let err = handle(
            "mylar3",
            call("tcall.update", json!({ "execute": true })),
            Some(&read),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("requires role 'admin'"), "{err}");
    }

    #[test]
    fn dry_run_stays_the_default() {
        install();
        let admin = who("alice", "admin");
        let plan = handle(
            "mylar3",
            call("tcall.update", json!({ "tag": "t" })),
            Some(&admin),
        )
        .unwrap();
        assert_eq!(plan["dryRun"], json!(true), "{plan}");
        let applied = handle(
            "mylar3",
            call("tcall.update", json!({ "tag": "t", "execute": true })),
            Some(&admin),
        )
        .unwrap();
        assert_eq!(applied, json!({ "user": "alice", "tag": "t" }));
    }

    #[test]
    fn refuses_without_a_caller() {
        install();
        let err = handle("mylar3", call("tcall.detail", json!({})), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("no verified caller"), "{err}");
    }

    #[test]
    fn an_unknown_tool_is_an_error() {
        install();
        let err = handle(
            "mylar3",
            call("tcall.nope", json!({})),
            Some(&who("alice", "admin")),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unknown tool"), "{err}");
    }

    #[test]
    fn a_malformed_payload_is_an_error() {
        let err = handle("mylar3", json!({ "nope": 1 }), Some(&who("a", "admin")))
            .unwrap_err()
            .to_string();
        assert!(err.contains("tool.call: bad payload"), "{err}");
        let err = handle(
            "mylar3",
            json!({ "tool": "tcall.detail", "args_json": "{" }),
            Some(&who("a", "admin")),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("args_json is not JSON"), "{err}");
    }

    #[test]
    fn calls_that_would_wait_on_themselves_are_refused() {
        let none = HashSet::new();
        assert!(refuse_reentry("a", "b.x", "b", &none).is_ok());
        let err = refuse_reentry("a", "a.x", "a", &none)
            .unwrap_err()
            .to_string();
        assert!(err.contains("its own tools"), "{err}");
        let busy: HashSet<String> = ["b".to_string()].into();
        let err = refuse_reentry("a", "b.x", "b", &busy)
            .unwrap_err()
            .to_string();
        assert!(err.contains("waiting in a tool.call"), "{err}");
    }
}
