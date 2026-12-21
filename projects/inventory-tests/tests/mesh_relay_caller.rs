use std::sync::Arc;

use contract::{CallerIdentity, PeerRef, RemoteExec};
use system_lifecycle as _;

const NEXT_HOP: &str = "019f0000-0000-7000-8000-0000000000c3";
const AUDIT: &str = "service.instance.audit";
const RELAY: &str = "019f0000-0000-7000-8000-0000000000b2";

fn relayed_ctx(transport: Arc<dyn RemoteExec>) -> anyhow::Result<contract::ToolCtx> {
    let mut ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::load()?));
    ctx.register_service(transport);
    ctx.register_service(mesh::RelayingPeer(RELAY.into()));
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
async fn a_relay_transport_refuses_any_caller_it_did_not_authenticate() -> anyhow::Result<()> {
    let Err(err) = mesh::RelayedMeshRemoteExec
        .exec(
            NEXT_HOP,
            "config.list",
            serde_json::json!({}),
            contract::RemoteCallOrigin {
                caller: Some(identity("forged", "super-admin")),
                correlation_id: None,
            },
        )
        .await
    else {
        anyhow::bail!("the relay transport minted a token for a caller");
    };

    assert_opaque(&format!("{err:#}"), &[NEXT_HOP, "forged"]);
    Ok(())
}

struct CallerSpy {
    seen: tokio::sync::Mutex<Vec<Option<CallerIdentity>>>,
    relay: Option<mesh::RelayedMeshRemoteExec>,
}

impl CallerSpy {
    fn answering() -> Arc<Self> {
        Arc::new(Self {
            seen: tokio::sync::Mutex::new(Vec::new()),
            relay: None,
        })
    }

    fn around_relay() -> Arc<Self> {
        Arc::new(Self {
            seen: tokio::sync::Mutex::new(Vec::new()),
            relay: Some(mesh::RelayedMeshRemoteExec),
        })
    }

    async fn seen(&self) -> Vec<Option<String>> {
        self.seen
            .lock()
            .await
            .iter()
            .map(|c| c.as_ref().map(|c| c.username.clone()))
            .collect()
    }
}

#[async_trait::async_trait]
impl RemoteExec for CallerSpy {
    #[expect(
        clippy::disallowed_types,
        reason = "RemoteExec carries untyped wire JSON"
    )]
    async fn exec(
        &self,
        peer: &str,
        tool: &str,
        args: serde_json::Value,
        origin: contract::RemoteCallOrigin,
    ) -> anyhow::Result<serde_json::Value> {
        let contract::RemoteCallOrigin {
            caller,
            correlation_id: cid,
        } = origin;
        self.seen.lock().await.push(caller.clone());
        match &self.relay {
            Some(relay) => {
                relay
                    .exec(
                        peer,
                        tool,
                        args,
                        contract::RemoteCallOrigin {
                            caller,
                            correlation_id: cid,
                        },
                    )
                    .await
            }
            None => Ok(serde_json::json!({ "loopbackUpstreams": [] })),
        }
    }

    async fn peers(&self) -> anyhow::Result<Vec<PeerRef>> {
        Ok(vec![PeerRef {
            id: NEXT_HOP.into(),
            name: "beta".into(),
            is_local: false,
        }])
    }
}

#[tokio::test]
async fn a_relay_cannot_sign_the_original_caller_onward() -> anyhow::Result<()> {
    dispatch::init().map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let spy = CallerSpy::around_relay();
    let mut ctx = relayed_ctx(Arc::<CallerSpy>::clone(&spy))?;
    ctx.set_verified_caller(Some(identity("admin", "admin")));

    let Err(err) = dispatch::dispatch(AUDIT, serde_json::json!({}), &ctx).await else {
        anyhow::bail!("a relayed caller was re-signed by the relay");
    };

    assert_eq!(spy.seen().await, vec![Some(String::from("admin"))]);
    assert_opaque(
        &format!("{err:#}"),
        &[NEXT_HOP, RELAY, "admin", "role", "relay"],
    );
    Ok(())
}

#[tokio::test]
async fn a_relay_never_forwards_its_host_operator_as_the_caller() -> anyhow::Result<()> {
    let spy = CallerSpy::answering();
    let mut ctx = relayed_ctx(Arc::<CallerSpy>::clone(&spy))?;
    ctx.set_caller(Some(identity("operator", "super-admin")));

    dispatch::dispatch(AUDIT, serde_json::json!({}), &ctx).await?;

    assert_eq!(spy.seen().await, vec![None]);
    Ok(())
}

#[tokio::test]
async fn a_local_call_forwards_its_real_caller() -> anyhow::Result<()> {
    let spy = CallerSpy::answering();
    let mut ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::load()?));
    ctx.register_service::<Arc<dyn RemoteExec>>(Arc::<CallerSpy>::clone(&spy));
    ctx.set_peer(Some(NEXT_HOP.into()));
    ctx.set_caller(Some(identity("operator", "super-admin")));

    dispatch::dispatch(AUDIT, serde_json::json!({}), &ctx).await?;

    assert_eq!(spy.seen().await, vec![Some(String::from("operator"))]);
    Ok(())
}

#[tokio::test]
async fn a_relayed_forward_with_no_caller_dials_with_no_token() -> anyhow::Result<()> {
    let spy = CallerSpy::around_relay();
    let ctx = relayed_ctx(Arc::<CallerSpy>::clone(&spy))?;

    let Err(err) = dispatch::dispatch(AUDIT, serde_json::json!({}), &ctx).await else {
        anyhow::bail!("{NEXT_HOP} is not a member, so the dial cannot succeed");
    };

    assert_eq!(spy.seen().await, vec![None]);
    let text = format!("{err:#}");
    assert!(!text.contains("permission denied"), "{text}");
    Ok(())
}

#[tokio::test]
async fn a_relayed_ctx_cannot_sign_a_caller_through_a_direct_exec() -> anyhow::Result<()> {
    let mut ctx = relayed_ctx(CallerSpy::answering())?;
    ctx.set_verified_caller(Some(identity("admin", "admin")));

    let route = mesh::ExecRoute {
        origin: mesh::CallOrigin::of(&ctx),
        correlation_id: None,
        attach_ca_proof: true,
    };
    let Err(err) = mesh::exec::exec_with(
        "not-a-member",
        "system.mesh.update",
        serde_json::json!({}),
        route,
    )
    .await
    else {
        anyhow::bail!("a relayed ctx signed its caller onward");
    };

    assert_opaque(&format!("{err:#}"), &["not-a-member", "admin", "relay"]);
    Ok(())
}

#[tokio::test]
async fn a_relayed_fan_out_says_it_cannot_fan_out_further() -> anyhow::Result<()> {
    let spy = CallerSpy::answering();
    let mut ctx = relayed_ctx(Arc::<CallerSpy>::clone(&spy))?;
    ctx.set_peer(None);
    ctx.set_verified_caller(Some(identity("admin", "admin")));

    let gathered = contract::fanout::gather(&ctx, Vec::new(), |id, ctx| async move {
        contract::fanout::exec_at::<system_services::service_instance::ServiceInstanceAudit>(
            &id,
            &system_services::service_instance::ServiceInstanceAuditArgs {},
            &ctx,
        )
        .await
        .map(|out| vec![out.loopback_upstreams.len()])
    })
    .await;

    assert!(spy.seen().await.is_empty());
    assert_eq!(
        gathered.system_errors,
        vec!["beta: a relayed call cannot fan out further; run it on the originating host"]
    );
    Ok(())
}

#[tokio::test]
async fn a_relayed_call_with_no_caller_has_no_role() -> anyhow::Result<()> {
    let mut ctx = relayed_ctx(CallerSpy::answering())?;
    ctx.set_peer(None);
    ctx.set_caller(Some(identity("operator", "super-admin")));

    let Err(err) = dispatch::dispatch("config.list", serde_json::json!({}), &ctx).await else {
        anyhow::bail!("a relayed call with no caller ran as the host operator");
    };

    assert_opaque(&format!("{err:#}"), &["operator", "role", RELAY]);
    Ok(())
}
