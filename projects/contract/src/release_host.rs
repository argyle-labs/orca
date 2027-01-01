use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;

#[orca_macros::object(
    eq,
    description = "One release on a forge, named by its repo URL and tag."
)]
pub struct ForgeRelease {
    #[orca(description = "Web URL of the repository, e.g. `https://gitea.example/org/repo`.")]
    pub repo_url: String,
    #[orca(description = "Release tag, e.g. `v0.3.1`.")]
    pub tag: String,
}

#[orca_macros::object(eq)]
pub struct SetPrerelease {
    #[orca(flatten)]
    pub release: ForgeRelease,
    #[orca(description = "`true` puts the release on beta only; `false` promotes it to stable.")]
    pub prerelease: bool,
}

#[orca_macros::object(eq)]
pub struct ReleaseState {
    #[orca(flatten)]
    pub release: ForgeRelease,
    pub prerelease: bool,
    pub draft: bool,
    #[orca(description = "Number of assets attached to the release.")]
    pub assets: u32,
}

#[orca_macros::seam(
    description = "Lists a repository's releases and marks one a prerelease or not.",
    domain = "release_host",
    register = register_host,
    deregister = deregister_host,
)]
pub trait ReleaseHost: Send + Sync {
    fn name(&self) -> &str;

    fn release(&self, release: ForgeRelease) -> BoxFuture<'_, Result<ReleaseState>>;

    fn set_prerelease(&self, request: SetPrerelease) -> BoxFuture<'_, Result<ReleaseState>>;
}

impl crate::host_registry::Named for dyn ReleaseHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn ReleaseHost> =
    crate::host_registry::HostRegistry::new(
        "release host",
        "no release host registered; install a forge plugin that provides one",
    );

pub fn register_host(host: Arc<dyn ReleaseHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn ReleaseHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn ReleaseHost>> {
    GLOBAL.select(name)
}

pub async fn dispatch_op(
    host: &dyn ReleaseHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        ReleaseHostSeam::RELEASE => {
            let req: ForgeRelease = serde_json::from_value(args)
                .map_err(|e| op_error(format!("decode {op} args: {e}")))?;
            encode_reply(&host.release(req).await.map_err(op_failed)?)
        }
        ReleaseHostSeam::SET_PRERELEASE => {
            let req: SetPrerelease = serde_json::from_value(args)
                .map_err(|e| op_error(format!("decode {op} args: {e}")))?;
            encode_reply(&host.set_prerelease(req).await.map_err(op_failed)?)
        }
        other => Err(op_error(format!("unknown release_host op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str);

    impl ReleaseHost for Fixed {
        fn name(&self) -> &str {
            self.0
        }

        fn release(&self, release: ForgeRelease) -> BoxFuture<'_, Result<ReleaseState>> {
            Box::pin(async move {
                Ok(ReleaseState {
                    release,
                    prerelease: true,
                    draft: false,
                    assets: 2,
                })
            })
        }

        fn set_prerelease(&self, request: SetPrerelease) -> BoxFuture<'_, Result<ReleaseState>> {
            Box::pin(async move {
                Ok(ReleaseState {
                    release: request.release,
                    prerelease: request.prerelease,
                    draft: false,
                    assets: 2,
                })
            })
        }
    }

    #[tokio::test]
    async fn set_prerelease_round_trips_through_the_op_wire() {
        let reply = dispatch_op(
            &Fixed("rh-wire"),
            ReleaseHostSeam::SET_PRERELEASE,
            serde_json::json!({ "repoUrl": "https://g/o/r", "tag": "v1.2.3", "prerelease": false }),
        )
        .await
        .unwrap();
        let state: ReleaseState = serde_json::from_value(reply).unwrap();
        assert_eq!(state.release.tag, "v1.2.3");
        assert!(!state.prerelease);
        assert!(
            dispatch_op(&Fixed("rh-wire"), "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn a_lone_host_is_selected_and_a_named_one_must_exist() {
        register_host(Arc::new(Fixed("rh-select")));
        assert_eq!(select_host(Some("rh-select")).unwrap().name(), "rh-select");
        assert!(select_host(Some("rh-missing")).is_err());
        assert!(deregister_host("rh-select"));
        assert!(!deregister_host("rh-select"));
    }
}
