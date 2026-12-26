use crate::StorageError;
use derive::orca_async;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Observed sync health of one replication relationship, measured host-local and on-demand (never a poll-cache). The failover-safety gate consults `healthy`; `last_sync_ms` / `detail` are for surfacing (\"nas-11↔nas-12 100%, synced 2m ago\")."
)]
pub struct ReplicationStatus {
    #[schemars(description = "Backend that produced this reading (`syncthing`).")]
    pub provider: String,
    #[schemars(
        description = "Whether every member of the relationship is currently in sync — the one signal the failover gate requires before permitting an active-route swap."
    )]
    pub healthy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Epoch-millis of the last confirmed sync across members, when the provider tracks it ([[time-values-in-milliseconds]])."
    )]
    pub last_sync_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Human-readable state for display / diagnostics, when the provider offers one. Never secrets."
    )]
    pub detail: Option<String>,
}

#[orca_async]
pub trait ReplicationStatusProvider: Send + Sync {
    fn name(&self) -> &str;

    async fn status(
        &self,
        folder: &str,
        members: &[String],
    ) -> Result<ReplicationStatus, StorageError>;
}

static PROVIDERS: LazyLock<RwLock<Vec<Arc<dyn ReplicationStatusProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_status_provider(provider: Arc<dyn ReplicationStatusProvider>) {
    let mut g = PROVIDERS.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn status_providers() -> Vec<Arc<dyn ReplicationStatusProvider>> {
    PROVIDERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_status_provider(name: &str) -> bool {
    let mut g = PROVIDERS.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn resolve(
    provider: &str,
    folder: &str,
    members: &[String],
) -> Option<ReplicationStatus> {
    let p = status_providers()
        .into_iter()
        .find(|p| p.name() == provider)?;
    match p.status(folder, members).await {
        Ok(status) => Some(status),
        Err(e) => Some(ReplicationStatus {
            provider: provider.to_owned(),
            healthy: false,
            last_sync_ms: None,
            detail: Some(e.to_string()),
        }),
    }
}

pub const STATUS_OP: &str = "status";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StatusArgs {
    folder: String,
    members: Vec<String>,
}

#[expect(
    clippy::disallowed_types,
    reason = "the plugin FFI invoke boundary carries raw JSON-RPC args and results"
)]
pub async fn dispatch_op(
    provider: &dyn ReplicationStatusProvider,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    fn err<E: std::fmt::Display>(e: E) -> serde_json::Value {
        serde_json::Value::String(e.to_string())
    }
    match op {
        STATUS_OP => {
            let a: StatusArgs = serde_json::from_value(args)
                .map_err(|e| err(format!("invalid `{STATUS_OP}` args: {e}")))?;
            let status = provider.status(&a.folder, &a.members).await.map_err(err)?;
            serde_json::to_value(&status).map_err(|e| err(format!("failed to encode result: {e}")))
        }
        other => Err(serde_json::Value::String(format!(
            "replication provider has no operation '{other}'"
        ))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: crate::InvokeThunk) -> Result<(), StorageError> {
    register_status_provider(Arc::new(ReplicationStatusProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct ReplicationStatusProxy {
    name: String,
    invoke: crate::InvokeThunk,
}

#[cfg(feature = "in-process")]
#[orca_async]
impl ReplicationStatusProvider for ReplicationStatusProxy {
    fn name(&self) -> &str {
        &self.name
    }

    async fn status(
        &self,
        folder: &str,
        members: &[String],
    ) -> Result<ReplicationStatus, StorageError> {
        let args = StatusArgs {
            folder: folder.to_owned(),
            members: members.to_vec(),
        };
        let args_json = serde_json::to_string(&args)
            .map_err(|e| StorageError::Other(format!("encode `{STATUS_OP}` args: {e}")))?;
        let invoke = Arc::clone(&self.invoke);
        let call = utils::invocation_scope::capture("replication", &self.name);
        let out = tokio::task::spawn_blocking(move || invoke(STATUS_OP, args_json, call))
            .await
            .map_err(|e| {
                StorageError::Transport(format!("`{STATUS_OP}` proxy task failed: {e}"))
            })??;
        serde_json::from_str(&out)
            .map_err(|e| StorageError::Other(format!("decode `{STATUS_OP}` result: {e}")))
    }
}

#[cfg(all(test, feature = "in-process"))]
mod proxy_tests {
    use super::*;

    struct FakeSync {
        name: String,
        healthy: bool,
    }

    #[orca_async]
    impl ReplicationStatusProvider for FakeSync {
        fn name(&self) -> &str {
            &self.name
        }
        async fn status(
            &self,
            folder: &str,
            members: &[String],
        ) -> Result<ReplicationStatus, StorageError> {
            Ok(ReplicationStatus {
                provider: self.name.clone(),
                healthy: self.healthy && !members.is_empty(),
                last_sync_ms: Some(42),
                detail: Some(format!("{folder}: {} members", members.len())),
            })
        }
    }

    #[tokio::test]
    async fn register_from_def_proxy_round_trips() {
        let thunk: crate::InvokeThunk = Arc::new(move |op: &str, args_json: String, _call| {
            assert_eq!(op, STATUS_OP);
            let args: StatusArgs =
                serde_json::from_str(&args_json).map_err(|e| StorageError::Other(e.to_string()))?;
            let status = ReplicationStatus {
                provider: "syncthing".to_owned(),
                healthy: !args.members.is_empty(),
                last_sync_ms: Some(42),
                detail: Some(format!("{}: {} members", args.folder, args.members.len())),
            };
            serde_json::to_string(&status).map_err(|e| StorageError::Other(e.to_string()))
        });

        register_from_def("syncthing".to_owned(), thunk).expect("register");

        let members = vec!["10.0.0.10".to_owned(), "10.0.0.11".to_owned()];
        let status = resolve("syncthing", "media", &members)
            .await
            .expect("provider registered → Some");
        assert!(status.healthy, "both members present → healthy");
        assert_eq!(status.last_sync_ms, Some(42));
        assert_eq!(status.detail.as_deref(), Some("media: 2 members"));

        assert!(deregister_status_provider("syncthing"));
        assert!(resolve("syncthing", "media", &members).await.is_none());
    }

    #[tokio::test]
    async fn dispatch_op_rejects_unknown_op() {
        let p = FakeSync {
            name: "syncthing".to_owned(),
            healthy: true,
        };
        let e = dispatch_op(&p, "nope", serde_json::json!({}))
            .await
            .expect_err("unknown op errors");
        assert!(e.to_string().contains("no operation 'nope'"));
    }
}
