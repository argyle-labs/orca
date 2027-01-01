pub use ::utils::id::new as mint_uuidv7;
pub use ::utils::time::now_millis_since_epoch;
pub use contract;
pub use orca_macros::{SqlRow, object, route, seam, tool};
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

#[doc(hidden)]
pub use ::utils::clap_in_scope;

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
pub use ::replicate::{
    ConsistentTable, DeletePolicy, LocalColumns, ReplicatedApplyHook, ReplicatedRegistration, SignedEntity,
    allow_peer_delete, replicate_table, run_apply_hooks,
};

pub mod prelude {
    pub use crate::{object, route, seam, tool};
    pub use ::anyhow::{self, Result};
    pub use ::contract::OrcaError;
    pub use ::contract::ToolCtx;
    pub use ::contract::api::Mutation;
    pub use ::contract::resource::{
        Listed, Resource, ResourceDecl, ResourceStore, SubResource, SubResourceDecl, Watchable,
    };
    pub use ::utils::BoxFuture;
    pub use ::utils::id::Id;
    pub use ::utils::time::Timestamp;
}
