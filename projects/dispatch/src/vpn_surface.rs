//! Runtime VPN surface — projects the
//! [`contract::vpn`] registry onto MCP, HTTP (OpenAPI), and CLI as
//! two fixed ops, each routed to the named provider:
//!
//! - `vpn.session`      → open a session for a client pubkey.
//! - `vpn.port_forward` → request a forwarded port.
//!
//! Both write to the provider's external account and honour `dryRun`: the
//! named provider is resolved and not called.

// MCP/CLI wire schemas are assembled from schemars output as untyped JSON, so
// `serde_json::Value` is unavoidable here.
#![allow(clippy::disallowed_types)]

use anyhow::Result;
use serde_json::{Value, json};

use contract::vpn::{self, PortForwardArgs, SessionArgs};

pub const SESSION_TOOL: &str = "vpn.session";
pub const PORT_FORWARD_TOOL: &str = "vpn.port_forward";

fn schema_value<T: schemars::JsonSchema>() -> Value {
    let mut v: Value = serde_json::to_value(schemars::schema_for!(T))
        .unwrap_or_else(|_| json!({ "type": "object" }));
    if let Some(m) = v.as_object_mut() {
        m.remove("$schema");
        m.remove("title");
    }
    v
}

fn mutation_schema<T: schemars::JsonSchema>() -> Value {
    let mut v = schema_value::<T>();
    if let Some(props) = v.get_mut("properties").and_then(Value::as_object_mut) {
        props.insert(
            contract::plan::DRY_RUN_FIELD.into(),
            json!({
                "type": "boolean",
                "default": false,
                "description": "Describe the request without making it: resolves the named provider and does not call it."
            }),
        );
    }
    v
}

#[must_use]
pub fn vpn_owns(name: &str) -> bool {
    name == SESSION_TOOL || name == PORT_FORWARD_TOOL
}

/// Both ops spend the provider's stored account credentials, so they require
/// `admin`.
#[must_use]
pub fn vpn_role_pairs() -> Vec<(&'static str, &'static str)> {
    vec![(SESSION_TOOL, "admin"), (PORT_FORWARD_TOOL, "admin")]
}

#[must_use]
pub fn vpn_mutation_names() -> Vec<&'static str> {
    vec![SESSION_TOOL, PORT_FORWARD_TOOL]
}

/// The ops that honour `dryRun` in this surface.
#[must_use]
pub fn vpn_dry_run_ok(name: &str) -> bool {
    vpn_owns(name)
}

#[must_use]
pub fn vpn_mcp_defs() -> Vec<Value> {
    vec![
        json!({
            "name": SESSION_TOOL,
            "description": "Open a VPN tunnel session for a client public key via the named provider; returns endpoint, server key and addresses.",
            "inputSchema": mutation_schema::<SessionArgs>(),
        }),
        json!({
            "name": PORT_FORWARD_TOOL,
            "description": "Request a forwarded port on a session's server via the named provider.",
            "inputSchema": mutation_schema::<PortForwardArgs>(),
        }),
    ]
}

/// Route a `vpn.*` call. Returns `None` when `name` isn't one.
pub async fn vpn_dispatch(name: &str, args: &Value) -> Option<Result<Value>> {
    match name {
        SESSION_TOOL => Some(run_session(args).await),
        PORT_FORWARD_TOOL => Some(run_port_forward(args).await),
        _ => None,
    }
}

fn args_without_dry_run(args: &Value) -> Result<(Value, bool)> {
    let dry_run = tool_registry::dry_run_requested(args)?;
    let mut args = args.clone();
    if let Some(obj) = args.as_object_mut() {
        obj.remove(contract::plan::DRY_RUN_FIELD);
    }
    Ok((args, dry_run))
}

async fn run_session(args: &Value) -> Result<Value> {
    let (args, dry_run) = args_without_dry_run(args)?;
    let a: SessionArgs = tool_registry::parse_named_args(SESSION_TOOL, args)?;
    if dry_run {
        let owner = vpn::provider_named(&a.provider)?;
        return Ok(json!({
            "dryRun": true,
            "changed": null,
            "would_request": { "provider": owner.name(), "session": a.session },
            "message": format!("dry run: would open a session for client key '{}' on {}", a.session.client_pubkey, owner.name()),
        }));
    }
    let s = vpn::session(a).await?;
    serde_json::to_value(&s).map_err(|e| anyhow::anyhow!("encode tunnel session: {e}"))
}

async fn run_port_forward(args: &Value) -> Result<Value> {
    let (args, dry_run) = args_without_dry_run(args)?;
    let a: PortForwardArgs = tool_registry::parse_named_args(PORT_FORWARD_TOOL, args)?;
    if dry_run {
        let owner = vpn::provider_named(&a.provider)?;
        return Ok(json!({
            "dryRun": true,
            "changed": null,
            "would_request": { "provider": owner.name(), "port_forward": a.port_forward },
            "message": format!("dry run: would request a forwarded port on {}", owner.name()),
        }));
    }
    let pf = vpn::port_forward(a).await?;
    serde_json::to_value(&pf).map_err(|e| anyhow::anyhow!("encode port forward: {e}"))
}

/// The top-level `orca vpn` clap command.
#[must_use]
pub fn vpn_cli_command() -> clap::Command {
    let body = clap::Arg::new("args")
        .long("args")
        .required(true)
        .value_name("JSON");
    let dry_run = clap::Arg::new("dry-run")
        .long("dry-run")
        .action(clap::ArgAction::SetTrue)
        .help("resolve the named provider and do not call it");
    clap::Command::new("vpn")
        .about("Issue VPN tunnel settings (plugin-driven providers)")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            clap::Command::new("session")
                .about("Open a session (JSON body: {provider, session})")
                .arg(body.clone())
                .arg(dry_run.clone()),
        )
        .subcommand(
            clap::Command::new("port-forward")
                .about("Request a forwarded port (JSON body: {provider, port_forward})")
                .arg(body)
                .arg(dry_run),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::BoxFuture;
    use contract::vpn::{
        PortForward, PortForwardReq, Session, SessionReq, VpnProvider, register_provider,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    static CALLS: AtomicU32 = AtomicU32::new(0);

    struct TestVpn;
    impl VpnProvider for TestVpn {
        fn name(&self) -> &'static str {
            "tpsurf-test"
        }
        fn session(&self, req: SessionReq) -> BoxFuture<'_, Result<Session>> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(Session {
                    endpoint_host: "h".into(),
                    endpoint_port: 1337,
                    server_pubkey: format!("for-{}", req.client_pubkey),
                    local_address: "10.0.9.2/32".into(),
                    dns: vec![],
                    server_vip: "10.0.9.1".into(),
                    server_cn: "cn".into(),
                    expires_at: None,
                })
            })
        }
        fn port_forward(&self, _r: PortForwardReq) -> BoxFuture<'_, Result<PortForward>> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(PortForward {
                    port: 40000,
                    expires_at: None,
                    refresh_secs: 900,
                })
            })
        }
    }

    #[tokio::test]
    async fn bad_args_are_invalid_naming_the_field() {
        let err = vpn_dispatch(SESSION_TOOL, &json!({ "provider": 7 }))
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            tool_registry::invalid_message(&err).is_some_and(|m| m.contains("provider")),
            "{err}"
        );
    }

    #[test]
    fn owns_only_the_two_ops() {
        assert!(vpn_owns(SESSION_TOOL));
        assert!(vpn_owns(PORT_FORWARD_TOOL));
        assert!(!vpn_owns("vpn.nope"));
    }

    #[test]
    fn both_ops_are_mutations_advertising_dry_run() {
        assert_eq!(vpn_mutation_names(), vec![SESSION_TOOL, PORT_FORWARD_TOOL]);
        for d in vpn_mcp_defs() {
            assert_eq!(d["inputSchema"]["properties"]["dryRun"]["type"], "boolean");
        }
    }

    #[tokio::test]
    async fn ops_route_to_named_provider() {
        register_provider(Arc::new(TestVpn));
        let r = vpn_dispatch(
            SESSION_TOOL,
            &json!({ "provider": "tpsurf-test", "session": { "client_pubkey": "cpk" }, "dryRun": true }),
        )
        .await
        .unwrap()
        .expect("dry");
        assert_eq!(r["dryRun"], true);
        assert!(r["changed"].is_null());
        assert_eq!(r["would_request"]["session"]["client_pubkey"], "cpk");
        let r = vpn_dispatch(
            PORT_FORWARD_TOOL,
            &json!({ "provider": "tpsurf-test", "port_forward": { "server_cn": "cn", "server_vip": "10.0.9.1" }, "dryRun": true }),
        )
        .await
        .unwrap()
        .expect("dry");
        assert_eq!(r["dryRun"], true);
        assert!(r["changed"].is_null());
        assert_eq!(r["would_request"]["port_forward"]["server_cn"], "cn");
        assert_eq!(
            CALLS.load(Ordering::SeqCst),
            0,
            "a dry run called the provider"
        );

        let s = vpn_dispatch(
            SESSION_TOOL,
            &json!({ "provider": "tpsurf-test", "session": { "client_pubkey": "cpk" } }),
        )
        .await
        .expect("is a vpn op")
        .expect("ok");
        assert_eq!(s["server_pubkey"], "for-cpk");

        let pf = vpn_dispatch(
            PORT_FORWARD_TOOL,
            &json!({ "provider": "tpsurf-test", "port_forward": { "server_cn": "cn", "server_vip": "10.0.9.1" } }),
        )
        .await
        .unwrap()
        .expect("ok");
        assert_eq!(pf["port"], 40000);
        assert!(vpn::deregister_provider("tpsurf-test"));
    }

    #[tokio::test]
    async fn unknown_name_returns_none() {
        assert!(vpn_dispatch("vpn.nope", &json!({})).await.is_none());
    }
}
