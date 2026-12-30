use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;

#[derive::orca_struct(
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
}

impl HostFacts {
    pub fn merge(&mut self, other: Self) {
        if self.cluster.is_none() {
            self.cluster = other.cluster;
        }
    }
}

#[derive::orca_seam(domain = "host_facts", register = register_provider, deregister = deregister_provider)]
#[async_trait::async_trait]
pub trait HostFactsProvider: Send + Sync {
    #[orca_seam(name)]
    fn name(&self) -> &str;

    async fn get_facts(&self) -> Result<HostFacts>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn HostFactsProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn HostFactsProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn HostFactsProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn collect() -> HostFacts {
    let mut out = HostFacts::default();
    for provider in providers() {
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
        HostFactsProviderOp::GET_FACTS => {
            let facts = provider.get_facts().await.map_err(op_failed)?;
            encode_reply(&facts)
        }
        other => Err(op_error(format!("unknown host_facts op: {other}"))),
    }
}
