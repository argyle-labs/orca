use std::sync::Arc;

use contract::{CallerIdentity, PeerRef, RemoteExec};

const OWNER: &str = "019f0000-0000-7000-8000-0000000000d4";
const RELAY: &str = "019f0000-0000-7000-8000-0000000000b2";
const RECORD: &str = r#"{"level":"WARN","target":"audit","fields":{"detail":"denied"}}"#;

fn identity(name: &str, role: &str) -> CallerIdentity {
    CallerIdentity {
        user_id: format!("u_{name}"),
        username: name.into(),
        role: role.into(),
        can_mutate: true,
    }
}

struct OwnerLogs;

#[async_trait::async_trait]
impl RemoteExec for OwnerLogs {
    #[expect(
        clippy::disallowed_types,
        reason = "RemoteExec carries untyped wire JSON"
    )]
    async fn exec(
        &self,
        _peer: &str,
        _tool: &str,
        _args: serde_json::Value,
        _caller: Option<CallerIdentity>,
        _cid: Option<String>,
    ) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({
            "id": "web",
            "runtime": "docker",
            "logs": format!("a\n{RECORD}\nb\n"),
        }))
    }

    async fn peers(&self) -> anyhow::Result<Vec<PeerRef>> {
        Ok(vec![PeerRef {
            id: OWNER.into(),
            name: "owner".into(),
            is_local: false,
        }])
    }
}

fn host_ctx(relayed: bool) -> anyhow::Result<contract::ToolCtx> {
    let mut ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::load()?));
    ctx.register_service::<Arc<dyn RemoteExec>>(Arc::new(OwnerLogs));
    ctx.set_caller(Some(identity("host_admin", "admin")));
    if relayed {
        ctx.register_service(system::mesh::RelayingPeer(RELAY.into()));
    }
    Ok(ctx)
}

#[derive(serde::Deserialize)]
struct Logs {
    logs: String,
}

async fn owner_logs(ctx: &contract::ToolCtx) -> anyhow::Result<String> {
    let out = dispatch::dispatch(
        "container.detail",
        serde_json::json!({ "id": "web", "system": OWNER }),
        ctx,
    )
    .await?;
    Ok(serde_json::from_value::<Logs>(out)?.logs)
}

#[tokio::test]
async fn a_relayed_caller_less_container_detail_strips_audit_records() -> anyhow::Result<()> {
    let logs = owner_logs(&host_ctx(true)?).await?;
    assert_eq!(logs, "a\nb\n");
    Ok(())
}

#[tokio::test]
async fn the_local_host_operator_reads_audit_records() -> anyhow::Result<()> {
    let logs = owner_logs(&host_ctx(false)?).await?;
    assert!(logs.contains(RECORD), "{logs}");
    Ok(())
}
