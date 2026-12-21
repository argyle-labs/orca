use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use utils::json::JsonRpcValue;

use anyhow::{Result, anyhow, bail};
use contract::ToolCtx;
use plugin_proto::ToolCall;
use plugin_toolkit::serde_json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub const MAX_DEPTH: usize = 4;
pub const MAX_PER_REQUEST: usize = 64;
pub const PER_USER_CONCURRENCY: usize = 2;
pub const PER_PLUGIN_CONCURRENCY: usize = 8;
const ACQUIRE_WAIT: Duration = Duration::from_secs(2);
const ACTION_LIMITS: &[(&str, &[&str])] = &[("service.create", &["deploy"])];

pub type CtxFactory = dyn Fn() -> Result<ToolCtx> + Send + Sync;

static CTX_FACTORY: OnceLock<Box<CtxFactory>> = OnceLock::new();

pub fn set_ctx_factory(factory: Box<CtxFactory>) {
    if CTX_FACTORY.set(factory).is_err() {
        tracing::warn!("tool.call context factory already installed; ignoring second install");
    }
}

type SemaphoreKey = (String, Option<String>);

fn semaphores() -> &'static Mutex<HashMap<SemaphoreKey, Arc<Semaphore>>> {
    static SEMAPHORES: OnceLock<Mutex<HashMap<SemaphoreKey, Arc<Semaphore>>>> = OnceLock::new();
    SEMAPHORES.get_or_init(Default::default)
}

fn semaphore(principal: &str, user: Option<&str>) -> Arc<Semaphore> {
    let permits = |key: &SemaphoreKey| {
        if key.1.is_some() {
            PER_USER_CONCURRENCY
        } else {
            PER_PLUGIN_CONCURRENCY
        }
    };
    let mut map = semaphores()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|key, sem| Arc::strong_count(sem) > 1 || sem.available_permits() < permits(key));
    let key = (principal.to_owned(), user.map(str::to_owned));
    let full = permits(&key);
    Arc::clone(
        map.entry(key)
            .or_insert_with(|| Arc::new(Semaphore::new(full))),
    )
}

fn acquire(
    principal: &str,
    user: &str,
    wait: Duration,
) -> Result<(OwnedSemaphorePermit, OwnedSemaphorePermit)> {
    let busy = || {
        anyhow!(
            "tool.call refused: plugin '{principal}' is at its tool.call concurrency limit; retry shortly"
        )
    };
    let plugin_permit = semaphore(principal, None)
        .try_acquire_owned()
        .map_err(|_| busy())?;
    let per_user = semaphore(principal, Some(user));
    let user_permit = match Arc::clone(&per_user).try_acquire_owned() {
        Ok(p) => p,
        Err(_) => crate::capability::run_on_cap_runtime(async move {
            tokio::time::timeout(wait, per_user.acquire_owned()).await
        })?
        .map_err(|_| busy())??,
    };
    Ok((user_permit, plugin_permit))
}

fn consume_budget(inv: &spec::surfaces::Invocation) -> Result<()> {
    if inv.call_budget().fetch_add(1, Ordering::SeqCst) >= MAX_PER_REQUEST {
        bail!("tool.call refused: more than {MAX_PER_REQUEST} tool.calls in one request");
    }
    Ok(())
}

pub fn handle(
    args: JsonRpcValue,
    principal: &str,
    inv: Option<&spec::surfaces::Invocation>,
) -> Result<JsonRpcValue> {
    let factory = CTX_FACTORY
        .get()
        .ok_or_else(|| anyhow!("tool.call unavailable: this host has no tool context"))?;
    run(args, principal, inv, factory()?)
}

#[cfg(any(test, feature = "testing"))]
pub fn handle_with(
    args: JsonRpcValue,
    principal: &str,
    inv: Option<&spec::surfaces::Invocation>,
    ctx: ToolCtx,
) -> Result<JsonRpcValue> {
    run(args, principal, inv, ctx)
}

fn run(
    args: JsonRpcValue,
    principal: &str,
    inv: Option<&spec::surfaces::Invocation>,
    ctx: ToolCtx,
) -> Result<JsonRpcValue> {
    let (tool, args, ctx) = prepare(args, principal, inv, ctx)?;
    let inv = inv.ok_or_else(|| anyhow!("tool.call: no invocation"))?;
    consume_budget(inv)?;
    let _permits = acquire(principal, &inv.caller().user_id, ACQUIRE_WAIT)?;
    let name = tool.clone();
    let result = crate::capability::run_on_cap_runtime(async move {
        dispatch::dispatch(&tool, args, &ctx).await
    })?;
    result.map(utils::scrub::redact_result).map_err(|e| {
        let full = format!("{e:#}");
        tracing::warn!(plugin = %principal, tool = %name, error = %full, "tool.call failed");
        anyhow!("{}", utils::scrub::scrub_line(&full))
    })
}

fn declared(tool: &str, tool_calls: &[String]) -> bool {
    tool_calls.iter().any(|entry| {
        entry.strip_suffix(".*").map_or_else(
            || entry == tool,
            |stem| {
                tool.strip_prefix(stem)
                    .is_some_and(|rest| rest.starts_with('.') && rest.len() > 1)
            },
        )
    })
}

fn forbidden(principal: &str, tool: &str, why: &str) -> anyhow::Error {
    contract::OrcaError::forbidden(utils::refusal::deny(
        &format!("tool.call {tool}"),
        &format!("plugin '{principal}': {why}"),
    ))
    .into()
}

pub(crate) fn prepare(
    args: JsonRpcValue,
    principal: &str,
    inv: Option<&spec::surfaces::Invocation>,
    ctx: ToolCtx,
) -> Result<(String, JsonRpcValue, ToolCtx)> {
    let call: ToolCall =
        serde_json::from_value(args).map_err(|e| anyhow!("tool.call: bad payload: {e}"))?;
    let Some(inv) = inv.filter(|i| !i.is_system()) else {
        bail!(
            "tool.call {} refused: plugin '{principal}' has no authenticated caller to act as",
            call.tool
        );
    };
    let mut chain = inv.call_chain().to_vec();
    chain.push(principal.to_owned());
    refuse_loop(&call.tool, &chain, owner(&call.tool).as_deref())?;
    let caller = authorize_call(&call.tool, principal, inv)?;
    refuse_action(&call.tool, &call.args)?;
    let (mut args, peer, correlation_id) = dispatch::take_ambient(call.args)?;
    if peer.is_some() || args.get(dispatch::SYSTEM_ID_KEY).is_some() {
        return Err(forbidden(
            principal,
            &call.tool,
            &format!(
                "remote routing (peer/{}) is not available through tool.call",
                dispatch::SYSTEM_ID_KEY
            ),
        ));
    }
    let dry_run = !inv.child_may_execute();
    if dry_run {
        let obj = args
            .as_object_mut()
            .ok_or_else(|| anyhow!("tool.call {}: args must be a JSON object", call.tool))?;
        obj.remove(contract::plan::EXECUTE_FIELD);
        obj.insert(
            contract::plan::DRY_RUN_FIELD.into(),
            JsonRpcValue::Bool(true),
        );
    }
    let ctx = child_ctx(
        ctx,
        inv,
        ChildCall {
            caller,
            chain,
            correlation_id,
            dry_run,
        },
    );
    Ok((call.tool, args, ctx))
}

fn authorize_call(
    tool: &str,
    principal: &str,
    inv: &spec::surfaces::Invocation,
) -> Result<contract::CallerIdentity> {
    if !declared(tool, inv.tool_calls()) {
        return Err(forbidden(principal, tool, "not declared in tool_calls"));
    }
    if !dispatch::tool_roles::is_tool_callable(tool) {
        return Err(forbidden(
            principal,
            tool,
            "the tool is not marked tool_callable",
        ));
    }
    if inv.relay().is_some_and(|r| !r.ca_proven) && dispatch::tool_roles::is_custody(tool) {
        return Err(forbidden(
            principal,
            tool,
            "a mesh call without a CA proof cannot reach a custody tool",
        ));
    }
    let Some(required) = dispatch::tool_roles::known_role(tool) else {
        bail!("tool.call {tool} refused: unknown tool");
    };
    if required == "super-admin" {
        return Err(forbidden(
            principal,
            tool,
            "super-admin tools are not reachable through tool.call",
        ));
    }
    let caller = inv.caller().clone();
    if !dispatch::tool_roles::authorize(
        dispatch::tool_roles::CallerGrant::new(&caller.role, caller.can_mutate),
        dispatch::tool_roles::ToolRequirement::new(
            required,
            dispatch::tool_roles::is_data_mutation(tool),
        ),
    ) {
        return Err(forbidden(
            principal,
            tool,
            &format!(
                "requires role {required}; caller '{}' has role '{}'",
                caller.username, caller.role
            ),
        ));
    }
    Ok(caller)
}

struct ChildCall {
    caller: contract::CallerIdentity,
    chain: Vec<String>,
    correlation_id: Option<String>,
    dry_run: bool,
}

fn child_ctx(mut ctx: ToolCtx, inv: &spec::surfaces::Invocation, call: ChildCall) -> ToolCtx {
    if call.dry_run {
        ctx.set_dry_run(true);
    }
    ctx.set_verified_caller(Some(call.caller.clone()));
    ctx.set_caller(Some(call.caller));
    ctx.set_unbound(false);
    ctx.set_second_factor(false);
    ctx.set_owner_cli(false);
    ctx.set_local_transport(false);
    ctx.set_peer(None);
    ctx.set_correlation_id(call.correlation_id);
    ctx.set_call_chain(call.chain);
    ctx.set_call_budget(Some(Arc::clone(inv.call_budget())));
    if let Some(relay) = inv.relay() {
        relay.apply(&mut ctx);
    }
    ctx
}

fn refuse_action(tool: &str, args: &JsonRpcValue) -> Result<()> {
    let Some((_, allowed)) = ACTION_LIMITS.iter().find(|(t, _)| *t == tool) else {
        return Ok(());
    };
    let action = args
        .get("action")
        .and_then(JsonRpcValue::as_str)
        .unwrap_or_default();
    if !allowed.contains(&action) {
        bail!(
            "tool.call {tool} refused: action '{action}' is not available through tool.call (allowed: {})",
            allowed.join(", ")
        );
    }
    Ok(())
}

fn refuse_loop(tool: &str, chain: &[String], owner: Option<&str>) -> Result<()> {
    if chain.len() > MAX_DEPTH {
        bail!(
            "tool.call {tool} refused: call depth {} exceeds {MAX_DEPTH} ({})",
            chain.len(),
            chain.join(" -> ")
        );
    }
    if let Some(owner) = owner
        && chain.iter().any(|p| p == owner)
    {
        bail!(
            "tool.call {tool} refused: plugin '{owner}' is already in the call chain ({})",
            chain.join(" -> ")
        );
    }
    Ok(())
}

fn owner(tool: &str) -> Option<String> {
    crate::backing_for(tool).map(|(_, software)| software)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::serde_json::json;

    fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(contract::config::Config::load().unwrap()))
    }

    fn inv_with(
        role: &str,
        chain: &[&str],
        gated: bool,
        args: &JsonRpcValue,
        tool_calls: &[&str],
    ) -> spec::surfaces::Invocation {
        let mut c = ctx();
        c.set_verified_caller(Some(contract::CallerIdentity {
            user_id: "u-alice".into(),
            username: "alice".into(),
            role: role.into(),
            can_mutate: false,
        }));
        c.set_call_chain(chain.iter().map(ToString::to_string).collect());
        let tool_calls: Vec<String> = tool_calls.iter().map(ToString::to_string).collect();
        spec::surfaces::Invocation::from_ctx(&c)
            .unwrap()
            .for_plugin_invoke(gated, role, &[], args)
            .with_tool_calls(&tool_calls)
    }

    fn inv(
        role: &str,
        chain: &[&str],
        gated: bool,
        args: &JsonRpcValue,
    ) -> spec::surfaces::Invocation {
        inv_with(role, chain, gated, args, &["tcall.*", "tcall2.root"])
    }

    fn executing() -> spec::surfaces::Invocation {
        inv("admin", &[], true, &json!({ "execute": true }))
    }

    fn call(tool: &str, args: &JsonRpcValue) -> JsonRpcValue {
        json!({ "tool": tool, "args": args })
    }

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The refusal text, or for an authorization refusal its audit-log detail
    /// after asserting the caller-facing text is generic.
    fn audited(f: impl FnOnce() -> Result<(String, JsonRpcValue, ToolCtx)>) -> String {
        let sink = Sink::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let outcome = tracing::subscriber::with_default(subscriber, f);
        assert!(outcome.is_err(), "expected a refusal");
        let msg = outcome.err().map(|e| e.to_string()).unwrap_or_default();
        if !msg.contains("permission denied (ref ") {
            return msg;
        }
        for leak in [
            "requires role",
            "tool_calls",
            "tool_callable",
            "CA proof",
            "super-admin",
            "remote routing",
        ] {
            assert!(
                !msg.contains(leak),
                "caller-facing refusal leaks '{leak}': {msg}"
            );
        }
        String::from_utf8(sink.0.lock().unwrap().clone()).unwrap()
    }

    macro_rules! refusal {
        ($e:expr) => {
            audited(|| $e)
        };
    }

    fn install_roles() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            use dispatch::tool_roles::ToolRole;
            dispatch::tool_roles::install([("tcall2.root", "super-admin")]);
            let policy = |name: &str, role: ToolRole, callable: bool| {
                (
                    name.to_owned(),
                    dispatch::tool_roles::PluginToolPolicy::from_manifest(role)
                        .execute_gated(true)
                        .data_mutation(true)
                        .tool_callable(callable),
                )
            };
            dispatch::tool_roles::install_plugin_tools([
                policy("tcall.detail", ToolRole::Read, true),
                policy("tcall.update", ToolRole::Admin, true),
                policy("tcall.plain", ToolRole::Admin, false),
                policy("tcall2.root", ToolRole::Admin, true),
                policy("secrets.detail", ToolRole::Admin, false),
            ]);
        });
    }

    struct NoProofRemote;

    #[async_trait::async_trait]
    impl contract::RemoteExec for NoProofRemote {
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            _args: JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<JsonRpcValue> {
            Ok(JsonRpcValue::Null)
        }
    }

    fn relayed_inv(ca_proven: bool) -> spec::surfaces::Invocation {
        let mut c = ctx();
        c.set_verified_caller(Some(contract::CallerIdentity {
            user_id: "u-alice".into(),
            username: "alice".into(),
            role: "admin".into(),
            can_mutate: true,
        }));
        c.register_service(contract::mesh_relay::RelayingPeer("peer-a".into()));
        if ca_proven {
            c.register_service(contract::mesh_relay::CaProven);
        }
        c.register_service::<Arc<dyn contract::RemoteExec>>(Arc::new(NoProofRemote));
        let args = json!({ "execute": true });
        spec::surfaces::Invocation::from_ctx(&c)
            .unwrap()
            .for_plugin_invoke(true, "admin", &[], &args)
            .with_tool_calls(&["service.create".to_owned(), "tcall.safe".to_owned()])
    }

    #[test]
    fn a_mesh_relayed_tool_call_into_a_custody_tool_without_a_proof_is_refused() {
        dispatch::tool_roles::install_plugin_tools([
            (
                "service.create".to_owned(),
                dispatch::tool_roles::PluginToolPolicy::from_manifest(
                    dispatch::tool_roles::ToolRole::Admin,
                )
                .tool_callable(true),
            ),
            (
                "tcall.safe".to_owned(),
                dispatch::tool_roles::PluginToolPolicy::from_manifest(
                    dispatch::tool_roles::ToolRole::Read,
                )
                .tool_callable(true)
                .remote_admin(true),
            ),
        ]);
        let err = refusal!(prepare(
            call("service.create", &json!({ "action": "deploy" })),
            "p",
            Some(&relayed_inv(false)),
            ctx(),
        ));
        assert!(err.contains("CA proof"), "{err}");

        let (_, _, child) = prepare(
            call("tcall.safe", &json!({})),
            "p",
            Some(&relayed_inv(false)),
            ctx(),
        )
        .unwrap();
        assert!(!contract::mesh_relay::custody_cleared(&child));
        assert!(
            !child
                .service::<Arc<dyn contract::RemoteExec>>()
                .unwrap()
                .attaches_ca_proof()
        );

        if let Err(e) = prepare(
            call("service.create", &json!({ "action": "deploy" })),
            "p",
            Some(&relayed_inv(true)),
            ctx(),
        ) {
            panic!("a proven relay must reach the custody tool: {e:#}");
        }
        dispatch::tool_roles::remove_plugin_tools(["service.create", "tcall.safe"]);
    }

    #[test]
    fn identity_is_the_callers_not_the_plugins() {
        install_roles();
        let (tool, _, ctx) = prepare(
            call("tcall.detail", &json!({})),
            "mylar3",
            Some(&executing()),
            ctx(),
        )
        .unwrap();
        assert_eq!(tool, "tcall.detail");
        let who = ctx.verified_caller().unwrap();
        assert_eq!(who.username, "alice");
        assert_eq!(who.role, "admin");
        assert_eq!(ctx.caller().unwrap().username, "alice");
        assert_eq!(ctx.call_chain(), ["mylar3".to_owned()]);
    }

    #[test]
    fn a_supplied_ctx_cannot_carry_owner_cli_or_second_factor() {
        install_roles();
        let mut supplied = ctx();
        supplied.set_owner_cli(true);
        supplied.set_second_factor(true);
        let (_, _, ctx) = prepare(
            call("tcall.detail", &json!({})),
            "mylar3",
            Some(&executing()),
            supplied,
        )
        .unwrap();
        assert!(!ctx.owner_cli());
        assert!(!ctx.second_factor());
    }

    #[test]
    fn a_read_only_caller_cannot_reach_an_admin_tool() {
        install_roles();
        let parent = inv("read-only", &[], false, &json!({}));
        let err = refusal!(prepare(
            call("tcall.update", &json!({ "execute": true })),
            "mylar3",
            Some(&parent),
            ctx(),
        ));
        assert!(err.contains("requires role admin"), "{err}");
        let reader = inv("read", &[], false, &json!({}));
        assert!(
            prepare(
                call("tcall.detail", &json!({})),
                "mylar3",
                Some(&reader),
                ctx()
            )
            .is_ok()
        );
    }

    #[test]
    fn undeclared_tools_are_refused() {
        install_roles();
        let none = inv_with("admin", &[], true, &json!({ "execute": true }), &[]);
        let err = refusal!(prepare(
            call("tcall.detail", &json!({})),
            "p",
            Some(&none),
            ctx(),
        ));
        assert!(err.contains("not declared in tool_calls"), "{err}");
        let exact = inv_with("admin", &[], false, &json!({}), &["tcall.detail"]);
        assert!(prepare(call("tcall.detail", &json!({})), "p", Some(&exact), ctx()).is_ok());
        let err = refusal!(prepare(
            call("tcall.update", &json!({})),
            "p",
            Some(&exact),
            ctx(),
        ));
        assert!(err.contains("not declared in tool_calls"), "{err}");
    }

    #[test]
    fn globs_match_only_their_prefix() {
        let globs = vec!["tcall.*".to_owned()];
        assert!(declared("tcall.detail", &globs));
        assert!(declared("tcall.a.b", &globs));
        assert!(!declared("tcall", &globs));
        assert!(!declared("tcall.", &globs));
        assert!(!declared("tcallx.detail", &globs));
    }

    #[test]
    fn tools_not_marked_tool_callable_are_refused_even_when_declared() {
        install_roles();
        for tool in ["tcall.plain", "secrets.detail"] {
            let parent = inv_with("admin", &[], true, &json!({ "execute": true }), &[tool]);
            let err = refusal!(prepare(call(tool, &json!({})), "p", Some(&parent), ctx()));
            assert!(err.contains("not marked tool_callable"), "{tool}: {err}");
        }
    }

    #[test]
    fn unknown_and_super_admin_tools_are_refused() {
        install_roles();
        let parent = inv_with(
            "admin",
            &[],
            true,
            &json!({ "execute": true }),
            &["*.x", "nope.*"],
        );
        let err = refusal!(prepare(
            call("nope.tool", &json!({})),
            "p",
            Some(&parent),
            ctx(),
        ));
        assert!(err.contains("not marked tool_callable"), "{err}");
        let err = refusal!(prepare(
            call("tcall2.root", &json!({})),
            "p",
            Some(&executing()),
            ctx(),
        ));
        assert!(err.contains("super-admin"), "{err}");
    }

    #[test]
    fn a_dry_run_parent_forces_a_dry_run_child() {
        install_roles();
        let parent = inv(
            "admin",
            &[],
            true,
            &json!({ "dryRun": true, "execute": true }),
        );
        let (_, args, ctx) = prepare(
            call("tcall.update", &json!({ "execute": true, "tag": "t" })),
            "mylar3",
            Some(&parent),
            ctx(),
        )
        .unwrap();
        assert_eq!(args, json!({ "dryRun": true, "tag": "t" }));
        assert!(ctx.dry_run());
    }

    #[test]
    fn an_ungated_read_parent_cannot_execute_an_admin_child() {
        install_roles();
        let parent = inv("admin", &[], false, &json!({ "execute": true }));
        let (_, args, ctx) = prepare(
            call("tcall.update", &json!({ "execute": true })),
            "mylar3",
            Some(&parent),
            ctx(),
        )
        .unwrap();
        assert_eq!(args, json!({ "dryRun": true }));
        assert!(ctx.dry_run());
    }

    #[test]
    fn an_unconfirmed_gated_parent_forces_a_dry_run_child() {
        install_roles();
        let parent = inv("admin", &[], true, &json!({}));
        let (_, args, _) = prepare(
            call("tcall.update", &json!({ "execute": true })),
            "mylar3",
            Some(&parent),
            ctx(),
        )
        .unwrap();
        assert_eq!(args, json!({ "dryRun": true }));
    }

    #[test]
    fn a_confirmed_gated_parent_passes_child_args_through() {
        install_roles();
        let (_, args, ctx) = prepare(
            call("tcall.update", &json!({ "execute": true, "targetId": "t" })),
            "mylar3",
            Some(&executing()),
            ctx(),
        )
        .unwrap();
        assert_eq!(args, json!({ "execute": true, "targetId": "t" }));
        assert!(!ctx.dry_run());
    }

    #[test]
    fn remote_routing_is_refused() {
        install_roles();
        let id = "00000000-0000-4000-8000-000000000001";
        for args in [json!({ "systemId": id }), json!({ "peer": id })] {
            let err = refusal!(prepare(
                call("tcall.detail", &args),
                "mylar3",
                Some(&executing()),
                ctx(),
            ));
            assert!(err.contains("remote routing"), "{err}");
        }
    }

    #[test]
    fn depth_is_limited() {
        install_roles();
        let chain = ["a", "b", "c", "d"];
        let parent = inv("admin", &chain[..MAX_DEPTH - 1], false, &json!({}));
        assert!(prepare(call("tcall.detail", &json!({})), "e", Some(&parent), ctx()).is_ok());
        let parent = inv("admin", &chain, false, &json!({}));
        let err = refusal!(prepare(
            call("tcall.detail", &json!({})),
            "e",
            Some(&parent),
            ctx(),
        ));
        assert!(err.contains("exceeds"), "{err}");
    }

    #[test]
    fn a_plugin_cannot_call_into_its_own_chain() {
        let chain: Vec<String> = ["a", "b"].iter().map(ToString::to_string).collect();
        assert!(refuse_loop("c.x", &chain, Some("c")).is_ok());
        assert!(refuse_loop("core.x", &chain, None).is_ok());
        for owner in ["a", "b"] {
            let err = refuse_loop("t.x", &chain, Some(owner))
                .unwrap_err()
                .to_string();
            assert!(err.contains("already in the call chain"), "{err}");
        }
    }

    #[test]
    fn plugin_invoke_refuses_a_principal_already_in_the_chain() {
        let mut c = ctx();
        c.set_call_chain(vec!["a".into(), "b".into()]);
        assert!(crate::refuse_reentry(&c, "c", "c.x").is_ok());
        let err = crate::refuse_reentry(&c, "a", "a.x")
            .unwrap_err()
            .to_string();
        assert!(err.contains("already in the tool.call chain"), "{err}");
    }

    #[test]
    fn nested_fan_out_shares_one_budget() {
        install_roles();
        let root = executing();
        for _ in 0..MAX_PER_REQUEST / 2 {
            consume_budget(&root).unwrap();
        }
        let (_, _, child_ctx) = prepare(
            call("tcall.detail", &json!({})),
            "mylar3",
            Some(&root),
            ctx(),
        )
        .unwrap();
        let child = spec::surfaces::Invocation::from_ctx(&child_ctx).unwrap();
        for _ in 0..MAX_PER_REQUEST / 2 {
            consume_budget(&child).unwrap();
        }
        let err = consume_budget(&child).unwrap_err().to_string();
        assert!(err.contains("more than"), "{err}");
        assert!(consume_budget(&root).is_err());
        let fresh = executing();
        assert!(consume_budget(&fresh).is_ok());
    }

    #[test]
    fn one_user_cannot_starve_another() {
        let wait = Duration::from_millis(50);
        let held: Vec<_> = (0..PER_USER_CONCURRENCY)
            .map(|_| acquire("shared", "u-a", wait).unwrap())
            .collect();
        let err = acquire("shared", "u-a", wait).unwrap_err().to_string();
        assert!(err.contains("concurrency limit"), "{err}");
        let other = acquire("shared", "u-b", wait).unwrap();
        drop(held);
        drop(other);
        assert!(acquire("shared", "u-a", wait).is_ok());
    }

    #[test]
    fn a_saturated_user_waits_once_and_idle_entries_are_evicted() {
        let wait = Duration::from_millis(100);
        let held: Vec<_> = (0..PER_USER_CONCURRENCY)
            .map(|_| acquire("deadline", "u-a", wait).unwrap())
            .collect();
        let started = std::time::Instant::now();
        assert!(acquire("deadline", "u-a", wait).is_err());
        assert!(started.elapsed() < wait * 2, "{:?}", started.elapsed());
        drop(held);
        drop(acquire("idle", "u-z", wait).unwrap());
        drop(semaphore("other", None));
        let map = semaphores().lock().unwrap();
        assert!(!map.contains_key(&("idle".to_owned(), Some("u-z".to_owned()))));
        assert!(!map.contains_key(&("deadline".to_owned(), Some("u-a".to_owned()))));
        drop(map);
    }

    #[test]
    fn service_create_is_limited_to_deploy() {
        assert!(refuse_action("service.create", &json!({ "action": "deploy" })).is_ok());
        for args in [
            json!({ "action": "backup" }),
            json!({ "action": "restore" }),
            json!({ "action": "configure" }),
            json!({}),
        ] {
            let err = refuse_action("service.create", &args)
                .unwrap_err()
                .to_string();
            assert!(err.contains("not available through tool.call"), "{err}");
        }
        assert!(refuse_action("deploy.list", &json!({ "action": "anything" })).is_ok());
    }

    #[test]
    fn the_plugin_ceiling_bounds_all_users() {
        let wait = Duration::from_millis(50);
        let held: Vec<_> = (0..PER_PLUGIN_CONCURRENCY)
            .map(|i| acquire("ceiling", &format!("u-{i}"), wait).unwrap())
            .collect();
        let err = acquire("ceiling", "u-new", wait).unwrap_err().to_string();
        assert!(err.contains("concurrency limit"), "{err}");
        drop(held);
    }

    #[test]
    fn refused_without_a_caller() {
        let err = refusal!(prepare(
            call("tcall.detail", &json!({})),
            "mylar3",
            None,
            ctx(),
        ));
        assert!(err.contains("no authenticated caller"), "{err}");
        let system = spec::surfaces::Invocation::system();
        let err = refusal!(prepare(
            call("tcall.detail", &json!({})),
            "mylar3",
            Some(&system),
            ctx(),
        ));
        assert!(err.contains("no authenticated caller"), "{err}");
    }

    #[test]
    fn a_malformed_payload_is_an_error() {
        let parent = inv("admin", &[], false, &json!({}));
        let err = refusal!(prepare(
            json!({ "nope": 1 }),
            "mylar3",
            Some(&parent),
            ctx(),
        ));
        assert!(err.contains("tool.call: bad payload"), "{err}");
    }
}
