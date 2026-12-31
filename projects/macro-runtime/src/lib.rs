pub use ::utils::id::new as mint_uuidv7;
pub use ::utils::time::now_millis_since_epoch;
pub use contract;
pub use derive;
pub use derive_resource;
pub use derive_tool;
pub use tool_registry;

pub use ::utils;
pub use ::utils::json;
pub use anyhow;
pub use async_trait;
pub use clap;
pub use inventory;
#[cfg(feature = "replication")]
pub use rusqlite;
pub use schemars;
pub use serde;
pub use serde_json;
pub use tokio;
#[cfg(feature = "replication")]
pub use tracing;

#[derive(Debug, Clone, Copy)]
pub struct SchemaFragment {
    pub name: &'static str,
    pub sql: &'static str,
}

::inventory::collect!(SchemaFragment);

#[derive(Debug, Clone, Copy)]
pub struct SharedEndpointProvider {
    pub plugin: &'static str,
}

::inventory::collect!(SharedEndpointProvider);

#[cfg(feature = "replication")]
pub use ::replicate::{ReplicatedRegistration, allow_peer_delete, replicate_table};
