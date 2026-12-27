use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;
#[cfg(feature = "in-process")]
use anyhow::anyhow;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One release on a forge, named by its repo URL and tag.")]
pub struct ForgeRelease {
    #[schemars(description = "Web URL of the repository, e.g. `https://gitea.example/org/repo`.")]
    pub repo_url: String,
    #[schemars(description = "Release tag, e.g. `v0.3.1`.")]
    pub tag: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetPrerelease {
    #[serde(flatten)]
    pub release: ForgeRelease,
    #[schemars(
        description = "`true` puts the release on beta only; `false` promotes it to stable."
    )]
    pub prerelease: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseState {
    #[serde(flatten)]
    pub release: ForgeRelease,
    pub prerelease: bool,
    pub draft: bool,
    #[schemars(description = "Number of assets attached to the release.")]
    pub assets: u32,
}

pub trait ReleaseHost: Send + Sync {
    fn name(&self) -> &str;

    fn release(&self, release: ForgeRelease) -> BoxFuture<'_, Result<ReleaseState>>;

    fn set_prerelease(&self, request: SetPrerelease) -> BoxFuture<'_, Result<ReleaseState>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn ReleaseHost>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_host(host: Arc<dyn ReleaseHost>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    g.retain(|h| h.name() != host.name());
    g.push(host);
}

pub fn hosts() -> Vec<Arc<dyn ReleaseHost>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_host(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|h| h.name() != name);
    before != g.len()
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn ReleaseHost>> {
    let all = hosts();
    match name {
        Some(n) => all.into_iter().find(|h| h.name() == n).ok_or_else(|| {
            crate::OrcaError::not_found(format!("no release host named '{n}'")).into()
        }),
        None => match all.as_slice() {
            [only] => Ok(Arc::clone(only)),
            [] => Err(crate::OrcaError::not_found(
                "no release host registered; install a forge plugin that provides one",
            )
            .into()),
            _ => Err(crate::OrcaError::invalid(format!(
                "several release hosts are registered ({}); pick one with `host`",
                all.iter().map(|h| h.name()).collect::<Vec<_>>().join(", ")
            ))
            .into()),
        },
    }
}

pub const RELEASE_OP: &str = "release";
pub const SET_PRERELEASE_OP: &str = "set_prerelease";

pub async fn dispatch_op(
    host: &dyn ReleaseHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        RELEASE_OP => {
            let req: ForgeRelease = serde_json::from_value(args)
                .map_err(|e| op_error(format!("decode {op} args: {e}")))?;
            encode_reply(&host.release(req).await.map_err(op_failed)?)
        }
        SET_PRERELEASE_OP => {
            let req: SetPrerelease = serde_json::from_value(args)
                .map_err(|e| op_error(format!("decode {op} args: {e}")))?;
            encode_reply(&host.set_prerelease(req).await.map_err(op_failed)?)
        }
        other => Err(op_error(format!("unknown release_host op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_host(Arc::new(ReleaseHostProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct ReleaseHostProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl ReleaseHostProxy {
    fn call<A: Serialize, R: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'_, Result<R>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        let args = serde_json::to_value(args);
        Box::pin(async move {
            let args = args?;
            let call = crate::invocation_scope::capture("release_host", &name);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow!("release host '{name}' {op} task panicked: {e}"))?
                .map_err(|e| {
                    anyhow!(
                        "release host '{name}' {op} failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow!("release host '{name}' {op} returned invalid JSON: {e}"))
        })
    }
}

#[cfg(feature = "in-process")]
impl ReleaseHost for ReleaseHostProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn release(&self, release: ForgeRelease) -> BoxFuture<'_, Result<ReleaseState>> {
        self.call(RELEASE_OP, &release)
    }

    fn set_prerelease(&self, request: SetPrerelease) -> BoxFuture<'_, Result<ReleaseState>> {
        self.call(SET_PRERELEASE_OP, &request)
    }
}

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
            SET_PRERELEASE_OP,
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
