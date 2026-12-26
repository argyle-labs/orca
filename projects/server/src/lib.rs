#![recursion_limit = "256"]
//! Orca server binary — the interactive AI agent orchestrator.
//!
//! Remaining modules pending dissolution: `mcp` (stdio server) and `serve`
//! (Axum HTTP). The rest of the original server crate has been distributed
//! into domain crates.

// Plugin link force-include. Every plugin crate listed in Cargo.toml must
// be referenced somewhere in source or Rust's linker drops it as unused —
// which means its `#[orca_tool]` registrations never reach the inventory
// table that `dispatch::cli::build_root` walks. Without these `use _`
// statements, no plugin tools appear in CLI / MCP / REST surfaces, even
// though they compile fine on their own.
//
// Long-term, the orca-plugin-toolkit registration macro should emit a
// linker anchor automatically, so plugin authors never have to remember
// this. Until then, every new plugin gets a line here.
use agents as _;
use auth as _;
use files as _;
// dockge, homeassistant, and the *arr stack (sonarr/radarr/prowlarr/lidarr)
// extracted to external cdylib repos (~/code/{dockge,homeassistant,arr}); no
// longer static-linked into the daemon. They load via the cdylib plugin-loader
// path, like jellyfin/plex.
// `mcp` crate is already linked via `server/src/mcp/mod.rs::use ::mcp::*`,
// so no explicit force-include needed.
use namespace as _;
// ntfy extracted to ~/code/ntfy (argyle-labs/ntfy) — loads via the cdylib
// plugin-loader, like jellyfin/plex/nfs; no static force-link needed.
use backup as _;
use config_source as _;
use mesh as _;
use orca_inventory as _;
use plugins as _;
use rollout as _;
use spec as _;
use system as _;
use system_lifecycle as _;
use system_ops as _;
use system_plugins as _;
use system_services as _;
use system_storage as _;
use views as _;

pub mod daemon_client;
pub mod mcp;
pub mod serve;
pub mod spec_detail;

/// Serializes tests that repoint the process-global `ORCA_HOME`/`ORCA_DB_PATH`;
/// threaded `cargo test` otherwise races them.
#[cfg(test)]
pub(crate) static ORCA_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
