use std::sync::{Arc, LazyLock, PoisonError, RwLock};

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

#[derive::orca_seam(domain = "cluster_roster", register = register_backend, deregister = deregister_backend)]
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
pub use crate::backend_thunk::InvokeThunk;

pub const ROSTER_OP: &str = "list_clusters";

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
