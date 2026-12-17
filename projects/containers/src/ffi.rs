//! FFI proxy seam for the `container_runtime` capability domain.
//!
//! Mirrors the `storage` / `service` domain proxies: a plugin cdylib advertises
//! a `container_runtime` backend, and the loader hands us an [`InvokeThunk`]
//! that maps an op to a `"{prefix}.{op}"` call across the FFI boundary. We wrap
//! that thunk in a [`ContainerRuntimeProxy`] implementing [`RuntimeAdapter`],
//! so a plugin-provided runtime adapter (docker/bollard, lxc/Proxmox-API) drives
//! the reconciler exactly like an in-process adapter. No concrete runtime client
//! (bollard, PVE API) lives in core — each rides in its owning plugin.
//!
//! Plugins reuse [`dispatch_op`] to route the op set back onto their own
//! `dyn RuntimeAdapter` without hand-writing the match, symmetric with
//! `storage::dispatch_op`.

// The erased-invoke boundary (host `InvokeThunk` + plugin-side `dispatch_op`)
// carries args/results/errors as `serde_json::Value` — the wire already produces
// a parsed value, so there is no String hop. This module names that type at that
// seam — the sanctioned opaque boundary, scoped here.
#![allow(clippy::disallowed_types)]

use std::sync::Arc;

use container_runtime::{
    AdapterError, CAP_BUILD_CACHE_PRUNE, CAP_DANGLING_IMAGE_PRUNE, CAP_WEDGE_RECOVER, Container,
    ContainerExecOutput, ExecArg, HostObservation, IdArg, ListFilter, Liveness, LogTail, LogsArg,
    PruneBuildCacheArg, PruneDanglingImagesArg, PruneReport, RuntimeAdapter, RuntimeKind,
    WedgeRecoverer,
};
use derive::orca_async;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::register_entry;

/// The op→`Value` thunk a proxy drives to reach the plugin. Identical shape to
/// the loader's `BackendInvoke` and the storage/service thunks, so it passes
/// through unwrapped: `(op, args) -> Result<result, error>`, all
/// `serde_json::Value`.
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

// ── Host-side proxy ──────────────────────────────────────────────────────────

/// A [`RuntimeAdapter`] backed by a plugin across the FFI boundary. Each async
/// method serializes its args, calls the sync `invoke` on a blocking thread
/// (like `StorageProxy`), and deserializes the result. `kind` is fixed at
/// registration; `wedge_capable` reflects the backend's advertised capability.
struct ContainerRuntimeProxy {
    kind: RuntimeKind,
    wedge_capable: bool,
    build_cache_prune: bool,
    dangling_image_prune: bool,
    invoke: InvokeThunk,
}

impl ContainerRuntimeProxy {
    /// Serialize `args`, run the sync thunk off the async runtime, decode the
    /// result. FFI transport/decode failures and plugin-reported errors both
    /// map back into [`AdapterError`] — a plugin error is a JSON-encoded
    /// `AdapterError` (preserving the variant); anything else is `Transport`.
    async fn call<A: Serialize, R: DeserializeOwned>(
        &self,
        op: &'static str,
        args: A,
    ) -> Result<R, AdapterError> {
        let args = serde_json::to_value(&args)
            .map_err(|e| AdapterError::Malformed(format!("encode {op} args: {e}")))?;
        let invoke = self.invoke.clone();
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
        self.call("inspect", IdArg { id: id.to_string() }).await
    }

    async fn start(&self, id: &str) -> Result<(), AdapterError> {
        self.call("start", IdArg { id: id.to_string() }).await
    }

    async fn stop(&self, id: &str) -> Result<(), AdapterError> {
        self.call("stop", IdArg { id: id.to_string() }).await
    }

    async fn restart(&self, id: &str) -> Result<(), AdapterError> {
        self.call("restart", IdArg { id: id.to_string() }).await
    }

    async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError> {
        self.call(
            "logs",
            LogsArg {
                id: id.to_string(),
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
                id: id.to_string(),
                cmd: cmd.to_vec(),
                stdin,
            },
        )
        .await
    }

    fn supports_build_cache_prune(&self) -> bool {
        self.build_cache_prune
    }

    async fn prune_build_cache(
        &self,
        keep_bytes: u64,
        dry_run: bool,
    ) -> Result<PruneReport, AdapterError> {
        if !self.build_cache_prune {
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
        self.dangling_image_prune
    }

    async fn prune_dangling_images(&self, dry_run: bool) -> Result<PruneReport, AdapterError> {
        if !self.dangling_image_prune {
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
        // The proxy itself performs recovery over FFI, but only when the backend
        // advertised the capability — otherwise the reconciler escalates rather
        // than round-tripping an op the plugin doesn't implement.
        self.wedge_capable.then_some(self as &dyn WedgeRecoverer)
    }
}

#[orca_async]
impl WedgeRecoverer for ContainerRuntimeProxy {
    async fn attempt_unwedge(&self, container: &Container) -> Result<(), AdapterError> {
        self.call("attempt_unwedge", container).await
    }
}

/// Register a plugin-backed runtime adapter from a loaded backend descriptor.
/// Mirrors `storage::register_from_def` — the loader calls this for a
/// `domain = "container_runtime"` backend. `kind` is the [`RuntimeKind`] string
/// (`docker`/`lxc`/…); `capabilities` may include [`CAP_WEDGE_RECOVER`].
pub fn register_from_def(
    _name: String,
    kind: &str,
    capabilities: &[String],
    invoke: InvokeThunk,
) -> Result<(), String> {
    let kind = RuntimeKind::from_str(kind)
        .ok_or_else(|| format!("unknown container runtime kind '{kind}'"))?;
    let wedge_capable = capabilities.iter().any(|c| c == CAP_WEDGE_RECOVER);
    let build_cache_prune = capabilities.iter().any(|c| c == CAP_BUILD_CACHE_PRUNE);
    let dangling_image_prune = capabilities.iter().any(|c| c == CAP_DANGLING_IMAGE_PRUNE);
    register_entry(
        Some(_name),
        Arc::new(ContainerRuntimeProxy {
            kind,
            wedge_capable,
            build_cache_prune,
            dangling_image_prune,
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
            wedge_capable: false,
            build_cache_prune: false,
            dangling_image_prune: false,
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
        for op in ["prune_build_cache", "prune_dangling_images"] {
            assert!(changes_containers(op), "{op}");
        }
        for op in ["list", "inspect", "logs", "observe", "probe_liveness"] {
            assert!(!changes_containers(op), "{op}");
        }
    }
}
