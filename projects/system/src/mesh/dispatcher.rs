//! Process-global handle for in-process tool dispatch from the mesh relay.
//!
//! Was: mesh/exec POSTed back to `https://127.0.0.1:12000/api/v1/<name>`
//! using the loopback admin token. That impersonated `role=admin` for every
//! peer-relayed call (M4 in the v1 hardening punch list). Now: the daemon
//! installs the shared `ToolCtx` here at startup, and `handle_exec`
//! dispatches directly via the free-fn `dispatch::dispatch` — no HTTP
//! hop, no token impersonation. The dispatchers walk the `inventory` slice
//! directly, so there's no registry to ship through this handle.
//!
//! Authorization flows through `crate::mesh::listener::authorize_exec`. It enforces
//! the `REMOTE_OK` allowlist and (until per-user identity is wired over
//! mesh/exec) refuses any tool with a non-`"any"` required role. The target
//! model is per-user role checks against a mesh-replicated identity registry,
//! not per-peer trust: mTLS proves who is on the wire, but admin delegation
//! is a property of the invoking user, not the relaying peer.
//!
//! `serde_json::Value` is unavoidable here: `dispatch::dispatch` is the
//! heterogeneous-tool entry point and takes/returns opaque JSON by contract.
//! Callers serialize the typed Args before this hop and deserialize the typed
//! Output immediately after, so opaque JSON never escapes the wire boundary.
#![allow(clippy::disallowed_types)]

use anyhow::Result;
use contract::ToolCtx;
use serde_json::Value;
use std::sync::{Arc, Mutex};

static CTX: Mutex<Option<Arc<ToolCtx>>> = Mutex::new(None);

/// Wire the shared ctx into the process-global slot so the mesh relay can
/// dispatch directly. Same `Arc` the axum router uses, so all surfaces
/// share one set of service handles. Idempotent.
pub fn install(ctx: Arc<ToolCtx>) {
    let mut guard = CTX.lock().expect("mesh dispatcher mutex poisoned");
    if guard.is_none() {
        *guard = Some(ctx);
    }
}

/// Dispatch a tool through the shared inventory, returning its structured
/// JSON output. Returns `Err` when the dispatcher has not been installed yet
/// (daemon not fully started) or when the tool itself errors.
///
/// `caller` is the user `listener::authorize_role_gated` re-resolved from a
/// verified caller token, or `None`. It is the only identity a plugin sees:
/// the shared ctx carries the host operator, which a peer must never act as.
pub async fn dispatch(
    name: &str,
    args: Value,
    correlation_id: Option<String>,
    caller: Option<contract::CallerIdentity>,
    relaying_peer: &str,
) -> Result<Value> {
    dispatch_proven(name, args, correlation_id, caller, relaying_peer, false).await
}

pub async fn dispatch_proven(
    name: &str,
    args: Value,
    correlation_id: Option<String>,
    caller: Option<contract::CallerIdentity>,
    relaying_peer: &str,
    ca_proven: bool,
) -> Result<Value> {
    let ctx = {
        let guard = CTX.lock().expect("mesh dispatcher mutex poisoned");
        guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("mesh dispatcher not installed yet"))?
            .clone()
    };
    let mut local = (*ctx).clone();
    local.set_local_transport(false);
    local.set_second_factor(false);
    // Inherit the originator's correlation_id so this peer's logs join the
    // same trace as the host that initiated the request.
    if correlation_id.is_some() {
        local.set_correlation_id(correlation_id);
    }
    local.set_caller(None);
    local.set_verified_caller(caller);
    local.register_service(crate::mesh::RelayingPeer(relaying_peer.to_owned()));
    if ca_proven {
        local.register_service(crate::mesh::CaProven);
    }
    local.register_service::<Arc<dyn contract::RemoteExec>>(Arc::new(
        crate::mesh::RelayedMeshRemoteExec,
    ));
    dispatch::dispatch(name, args, &local).await
}

#[cfg(test)]
pub(crate) fn reset_for_tests() {
    *CTX.lock().expect("mesh dispatcher mutex poisoned") = None;
}

/// Serializes tests that install/reset the process-global ctx.
#[cfg(test)]
pub(crate) async fn test_guard() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn make_ctx() -> Arc<ToolCtx> {
        use contract::config::{Config, Model};
        use std::path::PathBuf;
        let cfg = Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: "http://localhost:1234".into(),
            ollama_url: "http://localhost:11434".into(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/test.db"),
            ports: Default::default(),
        });
        Arc::new(ToolCtx::new(cfg))
    }

    #[tokio::test]
    async fn dispatch_before_install_returns_err() {
        let _g = test_guard().await;
        reset_for_tests();
        let err = dispatch("some.tool", serde_json::json!({}), None, None, "peer")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not installed"));
    }

    #[tokio::test]
    async fn install_and_dispatch_unknown_tool_returns_err() {
        let _g = test_guard().await;
        reset_for_tests();
        install(make_ctx());
        let err = dispatch("ghost.tool", serde_json::json!({}), None, None, "peer")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("ghost.tool") || !err.to_string().is_empty());
    }

    fn identity(name: &str, role: &str) -> contract::CallerIdentity {
        contract::CallerIdentity {
            user_id: format!("u_{name}"),
            username: name.into(),
            role: role.into(),
            can_mutate: true,
        }
    }

    fn install_host_operator() {
        let mut host = (*make_ctx()).clone();
        host.set_caller(Some(identity("host_admin", "admin")));
        install(Arc::new(host));
    }

    #[tokio::test]
    async fn a_relayed_viewer_gets_no_quota_policy() {
        let _g = test_guard().await;
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_env::pin_home(home.path());
        crate::host_identity::init(home.path()).ok();
        dispatch::init().expect("core-verb key claimable in this test process");
        reset_for_tests();
        install_host_operator();
        let out = dispatch(
            "storage.quota.list",
            serde_json::json!({}),
            None,
            Some(identity("vic", "viewer")),
            "peer",
        )
        .await
        .unwrap();
        assert_eq!(out["floorPct"], serde_json::json!(0), "{out}");
    }

    #[tokio::test]
    async fn the_host_operator_keeps_quota_policy_off_the_mesh() {
        let _g = test_guard().await;
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_env::pin_home(home.path());
        crate::host_identity::init(home.path()).ok();
        reset_for_tests();
        let mut host = (*make_ctx()).clone();
        host.set_caller(Some(identity("host_admin", "admin")));
        let out = dispatch::dispatch("storage.quota.list", serde_json::json!({}), &host)
            .await
            .unwrap();
        assert_ne!(out["floorPct"], serde_json::json!(0), "{out}");
    }

    #[tokio::test]
    async fn install_is_idempotent() {
        let _g = test_guard().await;
        reset_for_tests();
        let ctx = make_ctx();
        install(Arc::clone(&ctx));
        install(ctx);
    }
}
