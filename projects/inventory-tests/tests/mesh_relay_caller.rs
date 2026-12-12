use std::sync::Arc;

use contract::{CallerIdentity, RemoteExec};

const NEXT_HOP: &str = "019f0000-0000-7000-8000-0000000000c3";
const RELAY: &str = "019f0000-0000-7000-8000-0000000000b2";

fn relayed_ctx(transport: Arc<dyn RemoteExec>) -> anyhow::Result<contract::ToolCtx> {
    let mut ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::load()?));
    ctx.register_service(transport);
    ctx.register_service(system::mesh::RelayingPeer(RELAY.into()));
    ctx.set_peer(Some(NEXT_HOP.into()));
    Ok(ctx)
}

fn identity(name: &str, role: &str) -> CallerIdentity {
    CallerIdentity {
        user_id: format!("u_{name}"),
        username: name.into(),
        role: role.into(),
        can_mutate: true,
    }
}

fn assert_opaque(text: &str, leaks: &[&str]) {
    assert!(text.contains("permission denied (ref "), "{text}");
    for leak in leaks {
        assert!(!text.contains(leak), "refusal leaks {leak}: {text}");
    }
}

#[tokio::test]
async fn a_relay_cannot_sign_the_original_caller_onward() -> anyhow::Result<()> {
    dispatch::init().map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let mut ctx = relayed_ctx(Arc::new(system::mesh::RelayedMeshRemoteExec))?;
    ctx.set_verified_caller(Some(identity("admin", "admin")));

    let Err(err) = dispatch::dispatch(
        "config.delete",
        serde_json::json!({ "noun": "orca-gate-probe", "name": "no-such-row" }),
        &ctx,
    )
    .await
    else {
        anyhow::bail!("a relayed caller was re-signed by the relay");
    };

    assert_opaque(
        &format!("{err:#}"),
        &[NEXT_HOP, RELAY, "admin", "role", "relay"],
    );
    Ok(())
}

#[tokio::test]
async fn a_relay_transport_refuses_any_caller_it_did_not_authenticate() -> anyhow::Result<()> {
    let Err(err) = system::mesh::RelayedMeshRemoteExec
        .exec(
            NEXT_HOP,
            "config.list",
            serde_json::json!({}),
            Some(identity("forged", "super-admin")),
            None,
        )
        .await
    else {
        anyhow::bail!("the relay transport minted a token for a caller");
    };

    assert_opaque(&format!("{err:#}"), &[NEXT_HOP, "forged"]);
    Ok(())
}

struct CallerSpy(tokio::sync::Mutex<Vec<Option<CallerIdentity>>>);

#[async_trait::async_trait]
impl RemoteExec for CallerSpy {
    #[expect(
        clippy::disallowed_types,
        reason = "RemoteExec carries untyped wire JSON"
    )]
    async fn exec(
        &self,
        _peer: &str,
        _tool: &str,
        _args: serde_json::Value,
        caller: Option<CallerIdentity>,
        _cid: Option<String>,
    ) -> anyhow::Result<serde_json::Value> {
        self.0.lock().await.push(caller);
        Ok(serde_json::json!({ "removed": true }))
    }
}

#[tokio::test]
async fn a_relay_never_forwards_its_host_operator_as_the_caller() -> anyhow::Result<()> {
    let spy = Arc::new(CallerSpy(tokio::sync::Mutex::new(Vec::new())));
    let mut ctx = relayed_ctx(Arc::<CallerSpy>::clone(&spy))?;
    ctx.set_caller(Some(identity("operator", "super-admin")));

    dispatch::dispatch(
        "config.delete",
        serde_json::json!({ "noun": "orca-gate-probe", "name": "no-such-row" }),
        &ctx,
    )
    .await?;

    let calls = spy.0.lock().await.clone();
    assert!(
        matches!(calls.as_slice(), [None]),
        "relay forwarded its host operator: {calls:?}"
    );
    Ok(())
}
