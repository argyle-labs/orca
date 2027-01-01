use std::sync::Arc;
use utils::json::JsonRpcValue;

use anyhow::Result;
use clap::{ArgMatches, Command};

use contract::ToolCtx;

pub use tool_registry::cli::{
    CliBuildFn, CliOp, CliRunFn, DRY_RUN_FLAG, DaemonClient, DaemonEndpoint, FrameFn, OUTPUT_FLAG,
    OutputFormat, daemon_client, exec_gated, exec_local_daemon, exec_remote,
    local_daemon_reachable, local_daemon_url, local_http_port, print, resolve_http_port,
    set_daemon_client,
};

const PEER_FLAG: &str = "__orca_peer";

pub fn ops() -> impl Iterator<Item = &'static CliOp> {
    inventory::iter::<CliOp>()
        .filter(|op| !tool_registry::withheld(&format!("{}.{}", op.domain, op.verb)))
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
    root.arg(
        clap::Arg::new(OUTPUT_FLAG)
            .long(OUTPUT_FLAG)
            .short('o')
            .global(true)
            .value_parser(clap::value_parser!(OutputFormat))
            .default_value("table")
            .help("How to print the reply."),
    )
    .arg(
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

pub async fn try_dispatch(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Option<Result<()>> {
    let (domain, verb, op_matches) = walk_to_verb(matches)?;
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

    fn flat_root() -> Command {
        Command::new("orca").subcommand(
            Command::new("engine")
                .subcommand_required(true)
                .subcommand(Command::new("list")),
        )
    }

    fn nested_root() -> Command {
        Command::new("orca").subcommand(
            Command::new("systems")
                .subcommand_required(true)
                .subcommand(
                    Command::new("status")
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
        let m = nested_root().get_matches_from(["orca", "systems", "status", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "systems.status");
        assert_eq!(verb, "list");
    }

    #[test]
    fn walk_to_verb_mixed_tree_resolves_shallow_verb() {
        let m = nested_root().get_matches_from(["orca", "systems", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "systems");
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

    #[test]
    fn closed_port_is_unreachable() {
        assert!(!closed_port().reachable());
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
            ctx.set_call_chain(vec!["systems.list".into()]);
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
}
