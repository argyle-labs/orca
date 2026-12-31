use std::sync::Arc;
use utils::json::JsonRpcValue;

use anyhow::Result;
use clap::{ArgMatches, Command};

use contract::ToolCtx;

pub use tool_registry::cli::{
    CliBuildFn, CliOp, CliRunFn, DRY_RUN_FLAG, DaemonClient, DaemonEndpoint, daemon_client,
    exec_gated, exec_local_daemon, exec_remote, local_daemon_reachable, local_daemon_url,
    local_http_port, resolve_http_port, set_daemon_client,
};

const PEER_FLAG: &str = "__orca_peer";

pub fn ops() -> impl Iterator<Item = &'static CliOp> {
    inventory::iter::<CliOp>()
        .filter(|op| !tool_registry::withheld(&format!("{}.{}", op.domain, op.verb)))
}

const CLI_ALIASES: &[(&str, &str, &str)] = &[("update", "system", "update")];

const ALIAS_ARG_DEFAULTS: &[(&str, &str, &str)] = &[];

#[must_use]
pub fn alias_target(name: &str) -> Option<(&'static str, &'static str)> {
    CLI_ALIASES
        .iter()
        .find(|(alias, _, _)| *alias == name)
        .map(|(_, domain, verb)| (*domain, *verb))
}

#[must_use]
pub fn build_root(mut root: Command) -> Command {
    fn materialize(name: &'static str, mut node: Node) -> Command {
        let mut cmd = Command::new(name)
            .about(format!("Manage {name}"))
            .subcommand_required(true)
            .arg_required_else_help(true);
        node.ops.sort_by_key(|o| o.verb);
        for op in node.ops {
            cmd = cmd.subcommand((op.build)());
        }
        for (child_name, child) in node.children {
            cmd = cmd.subcommand(materialize(child_name, child));
        }
        cmd
    }
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Node {
        children: BTreeMap<&'static str, Self>,
        ops: Vec<&'static CliOp>,
    }

    let mut tree = Node::default();
    for op in ops() {
        if op.domain.is_empty() {
            tree.ops.push(op);
            continue;
        }
        let mut cur = &mut tree;
        for seg in op.domain.split('.') {
            cur = cur.children.entry(seg).or_default();
        }
        cur.ops.push(op);
    }

    tree.ops.sort_by_key(|o| o.verb);
    for op in tree.ops {
        root = root.subcommand((op.build)());
    }
    for (name, node) in tree.children {
        root = root.subcommand(materialize(name, node));
    }
    for (alias, domain, verb) in CLI_ALIASES {
        let Some(op) = ops().find(|o| o.domain == *domain && o.verb == *verb) else {
            continue;
        };
        let mut cmd = (op.build)().name(*alias);
        for (_, arg, default) in ALIAS_ARG_DEFAULTS.iter().filter(|(a, _, _)| a == alias) {
            cmd = cmd.mut_arg(*arg, |a| a.default_value(*default));
        }
        root = root.subcommand(cmd);
    }
    root.arg(
        clap::Arg::new(PEER_FLAG)
            .long("peer")
            .value_name("HOSTNAME")
            .global(true)
            .help(
                "Run this command on a remote peer over the mesh. Any tool \
                 that isn't marked local-only can be peer-dispatched; the peer \
                 enforces the same role checks as a local call.",
            ),
    )
}

fn extract_peer_flag(matches: &ArgMatches) -> Result<Option<String>> {
    let mut cur = matches;
    loop {
        if let Some(v) = cur.try_get_one::<String>(PEER_FLAG).ok().flatten() {
            let v = JsonRpcValue::String(v.clone());
            return Ok(crate::registry::peer_selector(Some(&v))?);
        }
        match cur.subcommand() {
            Some((_, sub)) => cur = sub,
            None => return Ok(None),
        }
    }
}

pub(crate) fn post_local_daemon<'a>(
    name: &'a str,
    body: contract::JsonAny,
    ctx: &'a ToolCtx,
) -> futures::future::BoxFuture<'a, Result<contract::JsonAny>> {
    Box::pin(async move {
        let client = daemon_client().ok_or_else(|| {
            anyhow::anyhow!("no daemon client installed for local dispatch of {name}")
        })?;
        let cid = ctx.correlation_id().map(str::to_owned);
        let started = std::time::SystemTime::now();
        let _tail = spawn_progress_tail(name, started);
        let daemon = DaemonEndpoint::for_ctx(ctx);
        let out_value = match client.post_tool(&daemon, name, body.0, cid).await {
            Ok(v) => v,
            Err(e) => match recover_severed_output(name, &e, started) {
                Some(v) => v,
                None => return Err(e),
            },
        };
        Ok(contract::JsonAny(out_value))
    })
}

const SEVERING_RUN_RECORDS: &[(&str, &str)] = &[("system.update", "fleet-update-")];

fn recover_severed_output(
    name: &str,
    err: &anyhow::Error,
    started: std::time::SystemTime,
) -> Option<JsonRpcValue> {
    let (_, prefix) = SEVERING_RUN_RECORDS.iter().find(|(n, _)| *n == name)?;
    if !is_transport_error(&err.to_string()) {
        return None;
    }
    let path = newest_run_record(prefix, started)?;
    let value: JsonRpcValue = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    say_err(&format!(
        "[orca] the local daemon restarted as the last step of this operation, as designed — \
         recovered the result from {}",
        path.display()
    ));
    Some(value)
}

struct StopOnDrop(std::sync::mpsc::Sender<()>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.send(()).ok();
    }
}

fn newest_run_record(prefix: &str, started: std::time::SystemTime) -> Option<std::path::PathBuf> {
    let dir = contract::config::paths::orca_home()?.join(contract::config::APP_LOGS_SUBDIR);
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.starts_with(prefix)
                && std::path::Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        }) {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if modified + std::time::Duration::from_secs(1) < started {
            continue;
        }
        if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
            newest = Some((modified, path));
        }
    }
    newest.map(|(_, p)| p)
}

fn say_err(line: &str) {
    use std::io::Write as _;
    writeln!(std::io::stderr().lock(), "{line}").ok();
}

fn say_out(line: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    writeln!(std::io::stdout().lock(), "{line}")
}

const PROGRESS_POLL: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Default)]
struct ProgressSeen {
    systems: usize,
    notes: usize,
}

fn emit_new_progress(value: &JsonRpcValue, seen: &mut ProgressSeen) {
    if let Some(notes) = value.get("notes").and_then(|n| n.as_array()) {
        for n in notes.iter().skip(seen.notes).filter_map(|n| n.as_str()) {
            say_err(&format!("[orca] {n}"));
        }
        seen.notes = seen.notes.max(notes.len());
    }
    if let Some(systems) = value.get("systems").and_then(|s| s.as_array()) {
        for row in systems.iter().skip(seen.systems) {
            say_err(&format!("[orca] {}", system_progress_line(row)));
        }
        seen.systems = seen.systems.max(systems.len());
    }
}

fn system_progress_line(row: &JsonRpcValue) -> String {
    let field = |k: &str| row.get(k).and_then(|v| v.as_str());
    let host = field("host").unwrap_or("?");
    let reason = field("reason");
    match field("status").unwrap_or("unknown") {
        "updated" => format!("{host}: applied {}", field("applied").unwrap_or("?")),
        "failed" => format!("{host}: FAILED {}", reason.unwrap_or("?")),
        "blocked" => format!("{host}: BLOCKED {}", reason.unwrap_or("?")),
        "up_to_date" => format!("{host}: on {}", field("current").unwrap_or("?")),
        "update_available" => format!(
            "{host}: on {}, {} available",
            field("current").unwrap_or("?"),
            field("target").unwrap_or("?")
        ),
        status => reason.map_or_else(
            || format!("{host}: {status}"),
            |r| format!("{host}: {status} ({r})"),
        ),
    }
}

fn spawn_progress_tail(name: &str, started: std::time::SystemTime) -> Option<StopOnDrop> {
    let (_, prefix) = SEVERING_RUN_RECORDS.iter().find(|(n, _)| *n == name)?;
    if !std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        return None;
    }
    let prefix = prefix.to_string();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let mut seen = ProgressSeen::default();
        loop {
            match stopped.recv_timeout(PROGRESS_POLL) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let Some(path) = newest_run_record(&prefix, started) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(value) = serde_json::from_slice::<JsonRpcValue>(&bytes) else {
                continue;
            };
            emit_new_progress(&value, &mut seen);
        }
    });
    Some(StopOnDrop(stop))
}

fn is_transport_error(msg: &str) -> bool {
    !msg.contains("local daemon returned")
}

pub async fn try_dispatch(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Option<Result<()>> {
    let (domain, verb, op_matches) = walk_to_verb(matches)?;
    let (domain, verb): (&str, &str) = match alias_target(verb).filter(|_| domain.is_empty()) {
        Some((d, v)) => (d, v),
        None => (domain.as_str(), verb),
    };
    let op = ops().find(|o| o.domain == domain && o.verb == verb)?;
    let ctx = match ctx_with_peer(matches, ctx) {
        Ok(ctx) => ctx,
        Err(e) => return Some(Err(e)),
    };
    Some((op.run)(op_matches, ctx, &crate::DISPATCHER).await)
}

fn ctx_with_peer(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Result<Arc<ToolCtx>> {
    Ok(match extract_peer_flag(matches)? {
        Some(peer) => {
            let mut owned = (*ctx).clone();
            owned.set_peer(Some(peer));
            Arc::new(owned)
        }
        None => ctx,
    })
}

fn walk_to_verb(matches: &ArgMatches) -> Option<(String, &str, &ArgMatches)> {
    let mut domain_parts: Vec<&str> = Vec::new();
    let mut cur = matches.subcommand()?;
    let (verb, op_matches) = loop {
        let (name, sub) = cur;
        if sub.subcommand().is_some() {
            domain_parts.push(name);
            cur = sub.subcommand()?;
        } else {
            break (name, sub);
        }
    };
    Some((domain_parts.join("."), verb, op_matches))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Command;
    use contract::RemoteExec;
    use std::pin::Pin;

    fn flat_root() -> Command {
        Command::new("orca").subcommand(
            Command::new("engine")
                .subcommand_required(true)
                .subcommand(Command::new("list")),
        )
    }

    fn nested_root() -> Command {
        Command::new("orca").subcommand(
            Command::new("system")
                .subcommand_required(true)
                .subcommand(
                    Command::new("mesh")
                        .subcommand_required(true)
                        .subcommand(Command::new("list")),
                )
                .subcommand(Command::new("list")),
        )
    }

    #[test]
    fn walk_to_verb_flat_domain() {
        let m = flat_root().get_matches_from(["orca", "engine", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "engine");
        assert_eq!(verb, "list");
    }

    #[test]
    fn walk_to_verb_nested_domain() {
        let m = nested_root().get_matches_from(["orca", "system", "mesh", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "system.mesh");
        assert_eq!(verb, "list");
    }

    #[test]
    fn walk_to_verb_mixed_tree_resolves_shallow_verb() {
        let m = nested_root().get_matches_from(["orca", "system", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "system");
        assert_eq!(verb, "list");
    }

    #[test]
    fn walk_to_verb_bare_top_level_command_has_empty_domain() {
        let root = Command::new("orca").subcommand(Command::new("update"));
        let m = root.get_matches_from(["orca", "update"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "");
        assert_eq!(verb, "update");
    }

    #[test]
    fn walk_to_verb_no_subcommand_returns_none() {
        let m = Command::new("orca")
            .subcommand(Command::new("engine"))
            .get_matches_from(["orca"]);
        assert!(walk_to_verb(&m).is_none());
    }

    #[test]
    fn ops_iterator_returns_inventory_entries() {
        let count = ops().count();
        let _ = count;
    }

    #[test]
    fn alias_target_maps_bare_update_to_system_update() {
        assert_eq!(alias_target("update"), Some(("system", "update")));
        assert!(alias_target("system").is_none());
        assert!(alias_target("nope").is_none());
    }

    #[test]
    fn build_root_adds_global_peer_flag_even_with_empty_inventory() {
        let cmd = build_root(Command::new("orca"));
        let m = cmd.try_get_matches_from(["orca", "--peer", "host-e"]);
        assert!(m.is_ok(), "global --peer must parse: {m:?}");
    }

    #[test]
    fn extract_peer_flag_reads_top_level_then_subcommand_and_refuses_blank() {
        let root = || {
            Command::new("orca")
                .arg(clap::Arg::new(PEER_FLAG).long("peer").global(true))
                .subcommand(
                    Command::new("engine")
                        .subcommand_required(true)
                        .subcommand(Command::new("list")),
                )
        };
        let peer = |args: &[&str]| extract_peer_flag(&root().get_matches_from(args));

        assert_eq!(
            peer(&["orca", "--peer", "host-a", "engine", "list"])
                .unwrap()
                .as_deref(),
            Some("host-a")
        );
        assert_eq!(
            peer(&["orca", "engine", "list", "--peer", "host-b"])
                .unwrap()
                .as_deref(),
            Some("host-b")
        );
        for blank in ["", "   "] {
            let err = peer(&["orca", "--peer", blank, "engine", "list"]).unwrap_err();
            assert!(err.to_string().contains("peer: "), "{err}");
        }
        assert!(peer(&["orca", "engine", "list"]).unwrap().is_none());
    }

    #[tokio::test]
    async fn try_dispatch_returns_none_for_unregistered_domain() {
        let cmd = Command::new("orca").subcommand(
            Command::new("__orca_unregistered_domain_xyz")
                .subcommand_required(true)
                .subcommand(Command::new("nope")),
        );
        let m = cmd.get_matches_from(["orca", "__orca_unregistered_domain_xyz", "nope"]);
        let cfg = Arc::new(contract::config::Config::sandboxed());
        let ctx = Arc::new(ToolCtx::new(cfg));
        assert!(try_dispatch(&m, ctx).await.is_none());
    }

    #[tokio::test]
    async fn try_dispatch_returns_none_when_no_subcommand_selected() {
        let m = Command::new("orca").get_matches_from(["orca"]);
        let cfg = Arc::new(contract::config::Config::sandboxed());
        let ctx = Arc::new(ToolCtx::new(cfg));
        assert!(try_dispatch(&m, ctx).await.is_none());
    }

    #[tokio::test]
    async fn exec_remote_propagates_through_registered_remote_exec_service() {
        use contract::{OrcaToolDef, RemoteExec};
        use std::sync::Arc;

        #[orca::object(verbatim, partial_eq)]
        struct Args {
            x: u32,
        }
        #[orca::object(verbatim, partial_eq)]
        struct Out {
            y: u32,
        }
        struct ExampleTool;
        impl OrcaToolDef for ExampleTool {
            const ID: &'static str = "02e4b269-fa43-7ff0-ba42-427ac4c00d9d";
            type Args = Args;
            type Output = Out;
            const NAME: &'static str = "example.echo";
            const DESCRIPTION: &'static str = "echo";
        }

        struct DoubleExec;
        #[async_trait::async_trait]
        impl RemoteExec for DoubleExec {
            async fn exec(
                &self,
                peer: &str,
                tool: &str,
                args: JsonRpcValue,
                _origin: contract::RemoteCallOrigin,
            ) -> Result<JsonRpcValue> {
                assert_eq!(peer, "host-x");
                assert_eq!(tool, "example.echo");
                let x = u32::try_from(args["x"].as_u64().unwrap()).unwrap();
                Ok(serde_json::json!({ "y": x * 2 }))
            }
        }

        let cfg = Arc::new(contract::config::Config::sandboxed());
        let mut ctx = ToolCtx::new(cfg);
        let svc: Arc<dyn RemoteExec> = Arc::new(DoubleExec);
        ctx.register_service(svc);
        let out = exec_remote::<ExampleTool>("host-x", Args { x: 21 }, &ctx)
            .await
            .unwrap();
        assert_eq!(out, Out { y: 42 });
    }

    #[tokio::test]
    async fn exec_gated_to_a_peer_sends_execute_or_a_neutralized_dry_run() {
        use contract::{OrcaToolDef, RemoteExec};
        use std::sync::{Arc, Mutex};

        #[orca::object(verbatim, no_clone, no_debug)]
        struct Args {
            apply: bool,
        }
        struct Gated;
        impl OrcaToolDef for Gated {
            const ID: &'static str = "816f34b3-12f8-7ba7-8c34-81473bad70da";
            type Args = Args;
            type Output = ();
            const NAME: &'static str = "ex.gated";
            const DESCRIPTION: &'static str = "gated";
            const CORE_PLANNED: bool = true;
            fn neutralize_for_dry_run(args: &mut Args) {
                args.apply = false;
            }
        }

        struct Spy(Mutex<Vec<JsonRpcValue>>);
        #[async_trait::async_trait]
        impl RemoteExec for Spy {
            async fn exec(
                &self,
                _peer: &str,
                _tool: &str,
                args: JsonRpcValue,
                _origin: contract::RemoteCallOrigin,
            ) -> Result<JsonRpcValue> {
                self.0.lock().unwrap().push(args);
                Ok(JsonRpcValue::Null)
            }
        }

        let cfg = Arc::new(contract::config::Config::sandboxed());
        let mut ctx = ToolCtx::new(cfg);
        let spy = Arc::new(Spy(Mutex::new(Vec::new())));
        ctx.register_service::<Arc<dyn RemoteExec>>(Arc::<Spy>::clone(&spy));

        let d = &crate::DISPATCHER;
        exec_gated::<Gated>(d, Args { apply: true }, false, Some("host-x"), &ctx)
            .await
            .unwrap();
        exec_gated::<Gated>(d, Args { apply: true }, true, Some("host-x"), &ctx)
            .await
            .unwrap();
        let calls = spy.0.lock().unwrap().clone();
        assert_eq!(calls[0], serde_json::json!({ "apply": true }));
        assert_eq!(
            calls[1],
            serde_json::json!({ "apply": false, "dryRun": true })
        );

        exec_remote::<Gated>("host-x", Args { apply: true }, &ctx)
            .await
            .unwrap();
        let mut dry_ctx = ctx.clone();
        dry_ctx.set_dry_run(true);
        exec_remote::<Gated>("host-x", Args { apply: true }, &dry_ctx)
            .await
            .unwrap();
        let calls = spy.0.lock().unwrap();
        assert_eq!(calls[2], serde_json::json!({ "apply": true }));
        assert_eq!(
            calls[3],
            serde_json::json!({ "apply": false, "dryRun": true })
        );
        drop(calls);
    }

    #[tokio::test]
    async fn exec_remote_errors_when_no_remote_exec_service_registered() {
        use contract::OrcaToolDef;

        #[orca::object(verbatim, no_clone, no_debug)]
        struct A;
        #[orca::object(verbatim, no_clone, no_debug)]
        struct B;
        struct T2;
        impl OrcaToolDef for T2 {
            const ID: &'static str = "9e42d5e8-a98a-760c-87d6-2f73e117baab";
            type Args = A;
            type Output = B;
            const NAME: &'static str = "ex.t2";
            const DESCRIPTION: &'static str = "t2";
        }

        let cfg = Arc::new(contract::config::Config::sandboxed());
        let ctx = ToolCtx::new(cfg);
        assert!(exec_remote::<T2>("h", A, &ctx).await.is_err());
    }

    #[test]
    fn build_root_adds_global_peer_to_nested_subcommands() {
        let cmd = build_root(Command::new("orca"));
        assert!(cmd.try_get_matches_from(["orca", "--peer", "h"]).is_ok());
    }

    #[test]
    fn the_daemon_endpoint_reads_its_url_and_port_from_the_environment() {
        let url = DaemonEndpoint::from_env(&contract::config::OrcaEnv {
            daemon_url: Some("http://example.test:9999/".to_owned()),
            ..Default::default()
        });
        assert_eq!(url.url(), "http://example.test:9999");
        let port = DaemonEndpoint::from_env(&contract::config::OrcaEnv {
            http_port: Some(13579),
            ..Default::default()
        });
        assert_eq!(port.url(), "http://127.0.0.1:13579");
    }

    #[test]
    fn daemon_url_and_port_precedence() {
        assert_eq!(
            DaemonEndpoint::resolve(Some("http://example.test:9999/".into()), None, None).url(),
            "http://example.test:9999"
        );

        assert_eq!(resolve_http_port(Some(13579), None), 13579);
        assert_eq!(
            DaemonEndpoint::resolve(Some(String::new()), Some(13579), None).url(),
            "http://127.0.0.1:13579"
        );

        let empty_home = std::env::temp_dir().join(format!("orca-cli-test-{}", utils::id::new()));
        assert_eq!(
            resolve_http_port(None, Some(&empty_home)),
            contract::config::APP_REST_HTTP_PORT
        );
    }

    fn closed_port() -> DaemonEndpoint {
        DaemonEndpoint::at("http://127.0.0.1:1")
    }

    fn ctx_with_daemon(daemon: DaemonEndpoint) -> Arc<ToolCtx> {
        let mut ctx = ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
        ctx.register_service(daemon);
        Arc::new(ctx)
    }

    fn test_ctx() -> Arc<ToolCtx> {
        ctx_with_daemon(closed_port())
    }

    #[test]
    fn closed_port_is_unreachable() {
        assert!(!closed_port().reachable());
    }

    struct MockDaemon;
    impl DaemonClient for MockDaemon {
        fn post_tool<'a>(
            &'a self,
            _daemon: &'a DaemonEndpoint,
            name: &'a str,
            args: JsonRpcValue,
            _correlation_id: Option<String>,
        ) -> Pin<Box<dyn Future<Output = Result<JsonRpcValue>> + Send + 'a>> {
            Box::pin(async move {
                if name == "example.echo" {
                    let x = args["x"].as_u64().unwrap_or(0);
                    Ok(serde_json::json!({ "y": x * 2 }))
                } else {
                    Ok(serde_json::json!({ "unexpected": true }))
                }
            })
        }

        fn get_json<'a>(
            &'a self,
            _daemon: &'a DaemonEndpoint,
            _path: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<JsonRpcValue>> + Send + 'a>> {
            Box::pin(async move { anyhow::bail!("mock get_json is unused") })
        }
    }

    #[tokio::test]
    async fn exec_local_daemon_round_trips_typed_args_and_output() {
        use contract::OrcaToolDef;

        #[orca::object(verbatim, no_clone, no_debug)]
        struct Args {
            x: u32,
        }
        #[orca::object(verbatim, no_clone, partial_eq)]
        struct Out {
            y: u32,
        }
        struct EchoTool;
        impl OrcaToolDef for EchoTool {
            const ID: &'static str = "02e4b269-fa43-7ff0-ba42-427ac4c00d9d";
            type Args = Args;
            type Output = Out;
            const NAME: &'static str = "example.echo";
            const DESCRIPTION: &'static str = "echo";
        }

        set_daemon_client(Box::new(MockDaemon));
        let out = exec_local_daemon::<EchoTool>(&crate::DISPATCHER, Args { x: 21 }, &test_ctx())
            .await
            .expect("mock round-trip must succeed");
        assert_eq!(out, Out { y: 42 });
    }

    #[tokio::test]
    async fn exec_local_daemon_errors_when_output_shape_mismatches() {
        use contract::OrcaToolDef;

        #[orca::object(verbatim, no_clone, no_debug)]
        struct Args {
            x: u32,
        }
        #[orca::object(verbatim, no_clone)]
        struct Out {
            y: u32,
        }
        struct OtherTool;
        impl OrcaToolDef for OtherTool {
            const ID: &'static str = "4e01a310-6a76-7f39-ba63-306b5639eb04";
            type Args = Args;
            type Output = Out;
            const NAME: &'static str = "other.mismatch";
            const DESCRIPTION: &'static str = "mismatch";
        }

        set_daemon_client(Box::new(MockDaemon));
        let err = exec_local_daemon::<OtherTool>(&crate::DISPATCHER, Args { x: 1 }, &test_ctx())
            .await
            .expect_err("undecodable output must error");
        assert!(
            err.to_string().contains("decode other.mismatch output"),
            "error must name the failing decode: {err}"
        );
    }

    struct WireRecorder(std::sync::Mutex<Vec<(String, Option<String>)>>);

    #[async_trait::async_trait]
    impl RemoteExec for WireRecorder {
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: JsonRpcValue,
            origin: contract::RemoteCallOrigin,
        ) -> Result<JsonRpcValue> {
            let contract::RemoteCallOrigin {
                caller,
                correlation_id,
            } = origin;
            self.0
                .lock()
                .unwrap()
                .push((format!("{peer}|{tool}|{args}|{caller:?}"), correlation_id));
            Ok(JsonRpcValue::Null)
        }
    }

    struct WireProbe;

    impl contract::OrcaToolDef for WireProbe {
        const ID: &'static str = "ab2498a3-ba64-7740-bc02-6feea91ee959";
        const NAME: &'static str = "probe.detail";
        const DESCRIPTION: &'static str = "";
        type Args = ();
        type Output = ();
    }

    fn identity(name: &str, role: &str) -> contract::CallerIdentity {
        contract::CallerIdentity {
            user_id: format!("u-{name}"),
            username: name.into(),
            role: role.into(),
            can_mutate: false,
        }
    }

    #[tokio::test]
    async fn a_shared_fetch_sends_what_the_request_would_except_correlation_and_dry_run() {
        let direct = ToolCtx::new(Arc::new(contract::config::Config::sandboxed()))
            .with_auth(identity("host", "admin"));
        let mut verified = direct.clone();
        verified.set_verified_caller(Some(identity("alice", "member")));
        let mut relayed = direct.clone();
        relayed.register_service(contract::mesh_relay::RelayingPeer("peer-b".into()));
        for mut ctx in [direct, verified, relayed] {
            let wire = Arc::new(WireRecorder(std::sync::Mutex::new(Vec::new())));
            let transport: Arc<dyn RemoteExec> = Arc::<WireRecorder>::clone(&wire);
            ctx.register_service(transport);
            ctx.set_correlation_id(Some("cid-1".into()));
            ctx.set_dry_run(true);
            ctx.set_call_chain(vec!["system.list".into()]);
            let shared = ctx.for_shared_fetch();
            exec_remote::<WireProbe>("peer-a", (), &ctx).await.unwrap();
            exec_remote::<WireProbe>("peer-a", (), &shared)
                .await
                .unwrap();
            let sent = wire.0.lock().unwrap().clone();
            assert_eq!(sent[0].0, sent[1].0);
            assert_eq!(sent[0].1.as_deref(), Some("cid-1"));
            assert_eq!(sent[1].1, None);
            assert_eq!(ctx.cache_scope(), shared.cache_scope());
        }
    }

    #[test]
    fn progress_reports_each_host_exactly_once_as_the_record_grows() {
        let mut seen = ProgressSeen::default();
        let first = serde_json::json!({
            "notes": ["run record: /tmp/x.json"],
            "systems": [{"host": "a", "applied": "0.2.1", "status": "updated"}],
        });
        emit_new_progress(&first, &mut seen);
        assert_eq!(seen.systems, 1);
        assert_eq!(seen.notes, 1);

        let grown = serde_json::json!({
            "notes": ["run record: /tmp/x.json", "a: healthy on 0.2.1"],
            "systems": [
                {"host": "a", "applied": "0.2.1", "status": "updated"},
                {"host": "b", "status": "failed", "reason": "No route to host"},
            ],
        });
        emit_new_progress(&grown, &mut seen);
        assert_eq!(seen.systems, 2);
        assert_eq!(seen.notes, 2);

        emit_new_progress(&grown, &mut seen);
        assert_eq!(seen.systems, 2);
        assert_eq!(seen.notes, 2);
    }

    #[test]
    fn progress_narrates_each_row_from_its_status_and_reason() {
        let cases = [
            (
                serde_json::json!({"host": "a", "status": "updated", "applied": "0.2.1"}),
                "a: applied 0.2.1",
            ),
            (
                serde_json::json!({"host": "b", "status": "failed", "reason": "No route to host",
                    "current": "0.2.0"}),
                "b: FAILED No route to host",
            ),
            (
                serde_json::json!({"host": "c", "status": "blocked",
                    "reason": "no github_token and no trusted peer", "current": "0.2.0"}),
                "c: BLOCKED no github_token and no trusted peer",
            ),
            (
                serde_json::json!({"host": "d", "status": "unknown",
                    "reason": "host reported no channel-latest version to compare against"}),
                "d: unknown (host reported no channel-latest version to compare against)",
            ),
            (
                serde_json::json!({"host": "e", "status": "up_to_date", "current": "0.2.1"}),
                "e: on 0.2.1",
            ),
            (
                serde_json::json!({"host": "f", "current": "0.2.0", "error": "boom"}),
                "f: unknown",
            ),
        ];
        for (row, want) in cases {
            assert_eq!(system_progress_line(&row), want);
        }
    }

    #[test]
    fn progress_tolerates_a_record_missing_the_arrays_entirely() {
        let mut seen = ProgressSeen::default();
        emit_new_progress(&serde_json::json!({}), &mut seen);
        assert_eq!(seen.systems, 0);
        assert_eq!(seen.notes, 0);
    }

    #[test]
    fn a_shrinking_record_never_rewinds_the_cursor() {
        let mut seen = ProgressSeen {
            systems: 5,
            notes: 5,
        };
        emit_new_progress(
            &serde_json::json!({"systems": [{"host": "a"}], "notes": ["x"]}),
            &mut seen,
        );
        assert_eq!(seen.systems, 5);
        assert_eq!(seen.notes, 5);
    }
}
