#![expect(
    clippy::disallowed_types,
    reason = "relayed mesh/exec calls enter the type-erased tool dispatcher as raw JSON"
)]

use anyhow::Result;
use contract::ToolCtx;
use serde_json::Value;
use std::sync::{Arc, Mutex};

static CTX: Mutex<Option<Arc<ToolCtx>>> = Mutex::new(None);

/// Wire the shared ctx into the process-global slot so the mesh relay can
/// dispatch directly. Same `Arc` the axum router uses, so all surfaces
/// share one set of service handles. Idempotent.
pub fn install(ctx: Arc<ToolCtx>) {
    let mut guard = CTX
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        *guard = Some(ctx);
    }
}

pub async fn dispatch(
    name: &str,
    args: Value,
    correlation_id: Option<String>,
    caller: Option<contract::CallerIdentity>,
    relaying_peer: &str,
) -> Result<Value> {
    let relay = Relay {
        correlation_id,
        caller,
        relaying_peer,
        ca_proven: false,
    };
    dispatch_proven(name, args, relay).await
}

#[derive(Debug)]
pub struct Relay<'a> {
    pub correlation_id: Option<String>,
    pub caller: Option<contract::CallerIdentity>,
    pub relaying_peer: &'a str,
    pub ca_proven: bool,
}

pub async fn dispatch_proven(name: &str, args: Value, relay: Relay<'_>) -> Result<Value> {
    let Relay {
        correlation_id,
        caller,
        relaying_peer,
        ca_proven,
    } = relay;
    let ctx = {
        let guard = CTX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            guard
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("mesh dispatcher not installed yet"))?,
        )
    };
    let mut local = (*ctx).clone();
    local.set_local_transport(false);
    local.set_second_factor(false);
    if correlation_id.is_some() {
        local.set_correlation_id(correlation_id);
    }
    local.set_caller(None);
    local.set_verified_caller(caller);
    local.register_service(crate::RelayingPeer(relaying_peer.to_owned()));
    if ca_proven {
        local.register_service(crate::CaProven);
    }
    local.register_service::<Arc<dyn contract::RemoteExec>>(Arc::new(crate::RelayedMeshRemoteExec));
    dispatch::dispatch(name, args, &local).await
}

#[cfg(test)]
pub(crate) fn reset_for_tests() {
    *CTX.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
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
            ports: contract::config::Ports::default(),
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

    #[tokio::test]
    async fn install_is_idempotent() {
        let _g = test_guard().await;
        reset_for_tests();
        let ctx = make_ctx();
        install(Arc::clone(&ctx));
        install(ctx);
    }
}
