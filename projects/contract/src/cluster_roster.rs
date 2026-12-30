use std::sync::{Arc, LazyLock, RwLock};
#[cfg(feature = "in-process")]
use utils::json::JsonRpcValue;
use utils::sync::RwLockExt;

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
    let mut g = GLOBAL.write_now();
    let name = backend.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|b| b.name() == name) {
        *slot = backend;
    } else {
        g.push(backend);
    }
}

pub fn backends() -> Vec<Arc<dyn ClusterRoster>> {
    GLOBAL.read_now().clone()
}

pub fn deregister_backend(name: &str) -> bool {
    let mut g = GLOBAL.write_now();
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
        let out = utils::task::blocking(
            || format!("cluster_roster '{name}' invoke"),
            move || invoke(ROSTER_OP, serde_json::json!({}), call),
        )
        .await?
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
    LazyLock::new(|| crate::swr::Swr::new(std::time::Duration::from_secs(30)));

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
