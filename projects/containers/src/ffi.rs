#![expect(
    clippy::disallowed_types,
    reason = "erased-invoke FFI seam: InvokeThunk and dispatch_op carry plugin wire JSON"
)]

use std::sync::Arc;

use container_runtime::{
    AdapterError, CAP_BUILD_CACHE_PRUNE, CAP_CONTAINER_RECREATE, CAP_DANGLING_IMAGE_PRUNE,
    CAP_ENGINE_LOG_POLICY, CAP_WEDGE_RECOVER, Container, ContainerExecOutput, ContainerLogFile,
    EngineLogPolicy, EngineLogPolicyChange, EngineLogPolicySetArg, ExecArg, HostObservation, IdArg,
    ListFilter, Liveness, LogTail, LogsArg, PruneBuildCacheArg, PruneDanglingImagesArg,
    PruneReport, RuntimeAdapter, RuntimeKind, WedgeRecoverer,
};
use derive::orca_async;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::register_entry;

pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            serde_json::Value,
            Option<contract::invocation_scope::BackendCall>,
        ) -> Result<serde_json::Value, serde_json::Value>
        + Send
        + Sync
        + 'static,
>;

struct ContainerRuntimeProxy {
    kind: RuntimeKind,
    capabilities: Vec<String>,
    invoke: InvokeThunk,
}

impl ContainerRuntimeProxy {
    fn advertises(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    async fn call<A: Serialize, R: DeserializeOwned>(
        &self,
        op: &'static str,
        args: A,
    ) -> Result<R, AdapterError> {
        let args = serde_json::to_value(&args)
            .map_err(|e| AdapterError::Malformed(format!("encode {op} args: {e}")))?;
        let invoke = Arc::clone(&self.invoke);
        let call =
            utils::invocation_scope::capture("container_runtime", &format!("{:?}", self.kind));
        let out = tokio::task::spawn_blocking(move || {
            let out = invoke(op, args, call);
            if changes_containers(op) {
                contract::swr::forget_container_listings();
            }
            out
        })
        .await
        .map_err(|e| AdapterError::Transport(format!("{op} join: {e}")))?
        .map_err(|e| {
            serde_json::from_value::<AdapterError>(e.clone())
                .unwrap_or_else(|_| AdapterError::Transport(contract::render_invoke_error(&e)))
        })?;
        serde_json::from_value(out)
            .map_err(|e| AdapterError::Malformed(format!("decode {op} result: {e}")))
    }
}

fn changes_containers(op: &str) -> bool {
    matches!(
        op,
        "start"
            | "stop"
            | "restart"
            | "exec"
            | "attempt_unwedge"
            | "prune_build_cache"
            | "prune_dangling_images"
            | "set_engine_log_policy"
            | "recreate"
    )
}

#[orca_async]
impl RuntimeAdapter for ContainerRuntimeProxy {
    fn kind(&self) -> RuntimeKind {
        self.kind
    }

    async fn list(&self, filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
        self.call("list", filter).await
    }

    async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
        self.call("inspect", IdArg { id: id.to_owned() }).await
    }

    async fn start(&self, id: &str) -> Result<(), AdapterError> {
        self.call("start", IdArg { id: id.to_owned() }).await
    }

    async fn stop(&self, id: &str) -> Result<(), AdapterError> {
        self.call("stop", IdArg { id: id.to_owned() }).await
    }

    async fn restart(&self, id: &str) -> Result<(), AdapterError> {
        self.call("restart", IdArg { id: id.to_owned() }).await
    }

    async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError> {
        self.call(
            "logs",
            LogsArg {
                id: id.to_owned(),
                tail,
            },
        )
        .await
    }

    async fn exec(
        &self,
        id: &str,
        cmd: &[String],
        stdin: Option<String>,
    ) -> Result<ContainerExecOutput, AdapterError> {
        self.call(
            "exec",
            ExecArg {
                id: id.to_owned(),
                cmd: cmd.to_vec(),
                stdin,
            },
        )
        .await
    }

    fn supports_build_cache_prune(&self) -> bool {
        self.advertises(CAP_BUILD_CACHE_PRUNE)
    }

    async fn prune_build_cache(
        &self,
        keep_bytes: u64,
        dry_run: bool,
    ) -> Result<PruneReport, AdapterError> {
        if !self.supports_build_cache_prune() {
            return Err(AdapterError::Refused(
                "build-cache prune not supported by this runtime adapter".into(),
            ));
        }
        self.call(
            "prune_build_cache",
            PruneBuildCacheArg {
                keep_bytes,
                dry_run,
            },
        )
        .await
    }

    fn supports_dangling_image_prune(&self) -> bool {
        self.advertises(CAP_DANGLING_IMAGE_PRUNE)
    }

    async fn prune_dangling_images(&self, dry_run: bool) -> Result<PruneReport, AdapterError> {
        if !self.supports_dangling_image_prune() {
            return Err(AdapterError::Refused(
                "dangling-image prune not supported by this runtime adapter".into(),
            ));
        }
        self.call("prune_dangling_images", PruneDanglingImagesArg { dry_run })
            .await
    }

    async fn observe(&self, container: &Container) -> HostObservation {
        self.call("observe", container).await.unwrap_or_default()
    }

    async fn probe_liveness(&self, container: &Container) -> Liveness {
        self.call("probe_liveness", container)
            .await
            .unwrap_or(Liveness::Unknown)
    }

    fn wedge_recoverer(&self) -> Option<&dyn WedgeRecoverer> {
        self.advertises(CAP_WEDGE_RECOVER).then_some(self)
    }

    fn supports_engine_log_policy(&self) -> bool {
        self.advertises(CAP_ENGINE_LOG_POLICY)
    }

    async fn engine_log_policy(&self) -> Result<EngineLogPolicy, AdapterError> {
        self.call("engine_log_policy", ()).await
    }

    async fn set_engine_log_policy(
        &self,
        arg: &EngineLogPolicySetArg,
    ) -> Result<EngineLogPolicyChange, AdapterError> {
        self.call("set_engine_log_policy", arg).await
    }

    async fn container_log_files(&self) -> Result<Vec<ContainerLogFile>, AdapterError> {
        self.call("container_log_files", ()).await
    }

    fn supports_container_recreate(&self) -> bool {
        self.advertises(CAP_CONTAINER_RECREATE)
    }

    async fn recreate(&self, id: &str) -> Result<(), AdapterError> {
        self.call("recreate", IdArg { id: id.to_owned() }).await
    }
}

#[orca_async]
impl WedgeRecoverer for ContainerRuntimeProxy {
    async fn attempt_unwedge(&self, container: &Container) -> Result<(), AdapterError> {
        self.call("attempt_unwedge", container).await
    }
}

pub fn register_from_def(
    name: String,
    kind: &str,
    capabilities: &[String],
    invoke: InvokeThunk,
) -> Result<(), String> {
    let kind = RuntimeKind::parse(kind)
        .ok_or_else(|| format!("unknown container runtime kind '{kind}'"))?;
    register_entry(
        Some(name),
        Arc::new(ContainerRuntimeProxy {
            kind,
            capabilities: capabilities.to_vec(),
            invoke,
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy() -> ContainerRuntimeProxy {
        ContainerRuntimeProxy {
            kind: RuntimeKind::Docker,
            capabilities: Vec::new(),
            invoke: Arc::new(|op, _, _| match op {
                "logs" => Ok(serde_json::json!("")),
                _ => Ok(serde_json::Value::Null),
            }),
        }
    }

    #[tokio::test]
    async fn a_start_through_the_proxy_expires_the_listing() {
        crate::LOCAL_LISTING
            .refresh("proxy-start", || async {
                Ok((Vec::new(), Vec::new(), Vec::new()))
            })
            .await;
        proxy().start("c1").await.unwrap();
        assert!(
            crate::LOCAL_LISTING
                .peek("proxy-start")
                .is_some_and(|c| c.stale && c.value.is_some())
        );
    }

    #[test]
    fn only_container_writes_change_containers() {
        for op in ["start", "stop", "restart", "exec", "attempt_unwedge"] {
            assert!(changes_containers(op), "{op}");
        }
        for op in [
            "prune_build_cache",
            "prune_dangling_images",
            "set_engine_log_policy",
            "recreate",
        ] {
            assert!(changes_containers(op), "{op}");
        }
        for op in ["list", "inspect", "logs", "observe", "probe_liveness"] {
            assert!(!changes_containers(op), "{op}");
        }
    }
}
