use std::sync::{Arc, Mutex};

use contract::{CallerIdentity, PeerRef, RemoteExec};
use system_plugins as _;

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
        args: serde_json::Value,
        _caller: Option<CallerIdentity>,
        _cid: Option<String>,
    ) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({
            "id": args.get("id"),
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

async fn owner_logs(id: &str, ctx: &contract::ToolCtx) -> anyhow::Result<String> {
    let out = dispatch::dispatch(
        "container.detail",
        serde_json::json!({ "id": id, "system": OWNER }),
        ctx,
    )
    .await?;
    Ok(serde_json::from_value::<Logs>(out)?.logs)
}

#[tokio::test]
async fn a_relayed_caller_less_container_detail_strips_audit_records() -> anyhow::Result<()> {
    let logs = owner_logs("web", &host_ctx(true)?).await?;
    assert_eq!(logs, "a\nb\n");
    Ok(())
}

#[tokio::test]
async fn the_local_host_operator_reads_audit_records() -> anyhow::Result<()> {
    let logs = owner_logs("web", &host_ctx(false)?).await?;
    assert!(logs.contains(RECORD), "{logs}");
    Ok(())
}

const RECORDED_ID: &str = "recorded";
static RECORDED: Mutex<Vec<Option<String>>> = Mutex::new(Vec::new());

struct Recorder;

impl dispatch::action_sink::ActionSink for Recorder {
    fn blocked(
        &self,
        _tool: &str,
        _caller: Option<&CallerIdentity>,
        _err: &mut contract::OrcaError,
    ) {
    }

    #[expect(
        clippy::disallowed_types,
        reason = "the sink stamps untyped tool output"
    )]
    fn follow_up(&self, _tool: &str, caller: Option<&CallerIdentity>, out: &mut serde_json::Value) {
        if out.get("id").and_then(serde_json::Value::as_str) == Some(RECORDED_ID)
            && let Ok(mut recorded) = RECORDED.lock()
        {
            recorded.push(caller.map(|c| c.username.clone()));
        }
    }
}

#[tokio::test]
async fn a_relayed_caller_less_call_is_not_recorded_as_the_host_operator() -> anyhow::Result<()> {
    dispatch::action_sink::set_action_sink(Box::new(Recorder));
    drop(owner_logs(RECORDED_ID, &host_ctx(true)?).await);
    let recorded = RECORDED.lock().map_err(|e| anyhow::anyhow!("{e}"))?.clone();
    assert!(!recorded.is_empty());
    assert!(
        recorded.iter().all(|c| c.as_deref() != Some("host_admin")),
        "{recorded:?}"
    );
    Ok(())
}
