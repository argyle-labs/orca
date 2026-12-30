use std::sync::{Arc, LazyLock, PoisonError, RwLock};
#[cfg(feature = "in-process")]
use utils::json::JsonRpcValue;

use anyhow::Result;

#[derive::orca_struct(verbatim)]
pub struct ClusterEntry {
    #[orca(
        description = "Logical endpoint name (e.g. the proxmox endpoint the cluster was fetched from). Multiple endpoints can report the same cluster."
    )]
    pub endpoint: String,
    #[orca(description = "Cluster name. `None` for standalone hosts that report no cluster.")]
    pub name: Option<String>,
    pub quorate: Option<bool>,
    pub nodes: Vec<ClusterNode>,
}

#[derive::orca_struct(verbatim)]
pub struct ClusterNode {
    pub name: String,
    pub ip: Option<String>,
    pub online: Option<bool>,
}

#[async_trait::async_trait]
pub trait ClusterRoster: Send + Sync {
    fn name(&self) -> &str;

    async fn list_clusters(&self) -> Result<Vec<ClusterEntry>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn ClusterRoster>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_backend(backend: Arc<dyn ClusterRoster>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = backend.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|b| b.name() == name) {
        *slot = backend;
    } else {
        g.push(backend);
    }
}

pub fn backends() -> Vec<Arc<dyn ClusterRoster>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_backend(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|b| b.name() != name);
    before != g.len()
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub const ROSTER_OP: &str = "list_clusters";

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_backend(Arc::new(ClusterRosterProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct ClusterRosterProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
#[async_trait::async_trait]
impl ClusterRoster for ClusterRosterProxy {
    fn name(&self) -> &str {
        &self.name
    }

    async fn list_clusters(&self) -> Result<Vec<ClusterEntry>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        let call = crate::invocation_scope::capture("cluster_roster", &name);
        let out =
            tokio::task::spawn_blocking(move || invoke(ROSTER_OP, serde_json::json!({}), call))
                .await
                .map_err(|e| anyhow::anyhow!("cluster_roster '{name}' invoke task panicked: {e}"))?
                .map_err(|e| {
                    anyhow::anyhow!(
                        "cluster_roster '{name}' invoke failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
        let entries: Vec<ClusterEntry> = serde_json::from_value(out)
            .map_err(|e| anyhow::anyhow!("cluster_roster '{name}' returned invalid JSON: {e}"))?;
        Ok(entries)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AggregateClusterRoster;

#[async_trait::async_trait]
impl ClusterRoster for AggregateClusterRoster {
    fn name(&self) -> &'static str {
        "aggregate"
    }

    async fn list_clusters(&self) -> Result<Vec<ClusterEntry>> {
        #[cfg(feature = "in-process")]
        {
            let cached = CLUSTERS.read("all", list_clusters_live).await;
            let clusters = cached
                .value
                .as_deref()
                .ok_or_else(|| cached.missing("cluster roster"))?;
            Ok(clusters.clone())
        }
        #[cfg(not(feature = "in-process"))]
        {
            list_clusters_live().await
        }
    }
}

#[cfg(feature = "in-process")]
static CLUSTERS: LazyLock<crate::swr::Swr<Vec<ClusterEntry>>> =
    LazyLock::new(|| crate::swr::Swr::new(std::time::Duration::from_secs(30)).kept_warm());

#[cfg(feature = "in-process")]
fn warm_clusters(_: &crate::ToolCtx) {
    CLUSTERS.prefill("all", list_clusters_live);
}

#[cfg(feature = "in-process")]
inventory::submit! {
    crate::swr::RosterWarmer(warm_clusters)
}

async fn list_clusters_live() -> Result<Vec<ClusterEntry>> {
    let mut out = Vec::new();
    for backend in backends() {
        match backend.list_clusters().await {
            Ok(mut v) => out.append(&mut v),
            Err(e) => tracing::warn!(
                provider = %backend.name(),
                error = %e,
                "cluster roster provider failed",
            ),
        }
    }
    Ok(out)
}

#[cfg(all(test, feature = "in-process"))]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_startup_warm_pass_fills_the_roster_before_anyone_reads_it() {
        let config = crate::config::Config::under(&std::path::PathBuf::from("/tmp"));
        crate::swr::warm_roster(&crate::ToolCtx::new(Arc::new(config)));
        CLUSTERS.until_settled(1).await;
        let started = tokio::time::Instant::now();
        let clusters = CLUSTERS.read("all", list_clusters_live).await;
        assert_eq!(started.elapsed(), std::time::Duration::ZERO);
        assert!(clusters.value.is_some());
    }
}
