use std::sync::{Arc, LazyLock, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};
use utils::sync::RwLockExt;

use anyhow::Result;

#[orca_macros::object(
    eq,
    verbatim,
    description = "Usage of one mounted filesystem, in bytes."
)]
pub struct MountUsage {
    pub mount: String,
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

#[orca_macros::object(
    default,
    verbatim,
    description = "Facts a plugin reports about its own host. Extensible: fields are additive and optional so a provider fills only what it knows and the merge in the `system` crate takes the first non-empty value per field."
)]
pub struct HostFacts {
    #[orca(
        optional,
        description = "Cluster this host belongs to, when the provider can determine it (e.g. the proxmox corosync cluster name, via the PVE API). `None` when the host is standalone or the provider can't tell."
    )]
    pub cluster: Option<String>,
    #[orca(default, description = "Usage of each measured local mount.")]
    pub disks: Vec<MountUsage>,
}

impl HostFacts {
    pub fn merge(&mut self, other: Self) {
        if self.cluster.is_none() {
            self.cluster = other.cluster;
        }
        if self.disks.is_empty() {
            self.disks = other.disks;
        }
    }
}

#[orca_macros::seam(
    description = "Reports facts about this host, such as the cluster it belongs to.",
    feeds = "systems",
    domain = "host_facts",
    register = register_provider,
    deregister = deregister_provider,
)]
#[async_trait::async_trait]
pub trait HostFactsProvider: Send + Sync {
    fn name(&self) -> &str;

    async fn get_facts(&self) -> Result<HostFacts>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn HostFactsProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn HostFactsProvider>) {
    let mut g = GLOBAL.write_now();
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn HostFactsProvider>> {
    GLOBAL.read_now().clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write_now();
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn collect() -> HostFacts {
    collect_from(&providers()).await
}

pub async fn collect_from(providers: &[Arc<dyn HostFactsProvider>]) -> HostFacts {
    let mut out = HostFacts::default();
    for provider in providers {
        match provider.get_facts().await {
            Ok(f) => out.merge(f),
            Err(e) => tracing::warn!(
                provider = %provider.name(),
                error = %e,
                "host_facts provider failed",
            ),
        }
    }
    out
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

pub async fn dispatch_op(
    provider: &dyn HostFactsProvider,
    op: &str,
    _args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        HostFactsProviderSeam::GET_FACTS => {
            let facts = provider.get_facts().await.map_err(op_failed)?;
            encode_reply(&facts)
        }
        other => Err(op_error(format!("unknown host_facts op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedDisks(Vec<MountUsage>);

    #[async_trait::async_trait]
    impl HostFactsProvider for FixedDisks {
        fn name(&self) -> &'static str {
            "host-facts-test-fixed-disks"
        }

        async fn get_facts(&self) -> Result<HostFacts> {
            Ok(HostFacts {
                disks: self.0.clone(),
                ..HostFacts::default()
            })
        }
    }

    #[tokio::test]
    async fn collected_facts_carry_the_injected_disks() {
        let root = MountUsage {
            mount: "/".to_owned(),
            total: 100,
            used: 40,
            free: 60,
        };
        let local: Vec<Arc<dyn HostFactsProvider>> = vec![Arc::new(FixedDisks(vec![root.clone()]))];
        let facts = collect_from(&local).await;
        assert_eq!(facts.disks, vec![root]);
    }
}
