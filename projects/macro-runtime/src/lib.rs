// Workspace re-exports.
/// Mint a fresh time-ordered uuidv7 (as a String) for generated shared-endpoint
/// inserts — single-sourced from `utils::id` so the id scheme matches fleet-wide.
pub use ::utils::id::new as mint_uuidv7;
/// Canonical unix-millis wall clock for generated replication code (lww stamp +
/// tombstone) — single-sourced from `utils::time` so the unit matches fleet-wide.
pub use ::utils::time::now_millis_since_epoch;
pub use contract;
pub use derive;
pub use derive_resource;
pub use derive_tool;
pub use tool_registry;

// Ecosystem re-exports.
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

// ── Macro-target registration types ────────────────────────────────────
// Heterogeneous row types per replicated entity → free-form JSON at the
// bundle boundary is intentional.

/// A standalone `CREATE TABLE IF NOT EXISTS …` fragment registered by
/// `endpoint_resource!` and applied by `db::apply_fragments`. Dependency-light
/// (name + SQL only) so a plugin that declares tables via `endpoint_resource!`
/// links no rusqlite — the daemon applies the fragment against its connection.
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
