//! System domain — installation lifecycle, runtime/system snapshot, and
//! profile management. Leaf crate: tools call `db::*` / `utils::*`
//! directly inside the fn body. No service traits.
//!
//! Module migration plan:
//! - `system`    — install/uninstall lifecycle + system-detail snapshot
//!   (formerly fleet::system + server::services::system).
//! - `lifecycle` — orca runtime, update, agents/profile detail
//!   (formerly fleet::lifecycle + server::services::lifecycle).
//! - `profile`   — orca profile CRUD
//!   (formerly platform::profile + server::services::profile).
//!
//! Modules will be filled in by subsequent slices.

pub mod action_items;
pub mod autofs;
pub mod backup;
pub mod capability;
pub mod capability_tools;
pub mod ci_runner;
pub mod container_reconcile;
pub mod cron;
pub mod fleet;
pub mod guest_exec_provider;
pub mod host;
pub mod host_identity;
pub mod lxc_dev;
pub mod lxc_exec;
pub mod managed_mounts;
pub mod mcp_client_config;
pub mod media_tools;
/// The MESH: other systems, reached over mTLS — discovery, pairing, trust,
/// cert rotation, exec, roster/status replication, and the fleet fan-out.
/// Folded in from the former `mesh` crate: a peer is not a different kind of
/// thing from a system, and a second name for it was a second mental model.
pub mod mesh;
pub mod mount_converge;
pub mod mount_exec;
pub mod mounts;
pub mod owner;
pub mod power;
pub mod remediation;
pub mod replication;
pub mod security;
pub mod service_endpoint;
pub mod service_instance;
pub mod service_tools;
pub mod share_permissions;
#[cfg(test)]
mod shared_endpoint_tests;
pub mod shares;
pub mod source_election;
pub mod storage_lease;
pub mod storage_permissions;
pub mod storage_quota;
pub mod storage_tools;
pub mod supervisor;
pub mod system_id;
pub mod system_info_types;
#[cfg(test)]
pub(crate) mod test_caller;
#[cfg(test)]
pub(crate) mod test_env;
#[cfg(test)]
pub(crate) mod test_storage;
pub mod topology;
pub mod unit_identity;
pub mod update_state;
pub mod userspace_mounts;

pub mod update;

pub mod dev;

pub mod install;

pub mod commands;

pub mod install_status;

pub mod system_info;

pub mod system;
pub mod system_detail_view;
pub mod system_info_tool;

pub mod periodic;
pub mod policy_scope;
pub use periodic::init;

pub mod maintenance;

pub mod scheduler;

pub mod diagnostic;

pub mod notify_bridge;
pub mod notify_ingest;
pub mod notify_tools;

pub mod daemon;
pub mod hook;
pub mod package;
pub mod sysadmin;

// Tool surfaces relocated from `db` (db is a primitive, not a tool host —
// see [[feedback-plugin-toolkit-is-the-gateway]]).
pub mod config_tools;
pub mod csp;

/// Core diagnostics provider reporting config-parse failures found in orca's
/// own logs — the read side of the `config_format` write guard.
pub mod config_parse_diagnostics;

/// Core diagnostics provider reporting filesystems trending toward full, judged
/// by growth rate over the history ring rather than a current-level threshold.
pub mod capacity_diagnostics;
pub mod mount_diagnostics;

/// Core diagnostics provider reporting hosts whose `/etc/resolv.conf` has
/// drifted from the internal nameserver/search-domain convention.
pub mod dns_diagnostics;

/// Plans guest timezone convergence (orca#570's durable half). Guest TZ does not
/// inherit from the host and nothing owned it, so thor ran 3h off while healthy.
pub mod timezone_converge;

pub mod certs_tools;
pub mod db_admin;
pub mod disk_usage_tools;
pub mod history_tools;
pub mod journal_tools;
pub mod logs_tools;
/// Interactive viewer for the daemon log (`orca logs`). Sits on the same file
/// `logs_tools` reads; the toggles and copy are the parts `tail -f | jq` has no
/// answer for.
pub mod logs_tui;
/// Root side of `orca admin plugin-apply`, the plugin privileged seam (orca#762).
#[cfg(unix)]
pub mod plugin_apply;
pub mod plugin_discovery;
pub mod plugin_fetch;
pub mod plugin_manager;
/// Minisign verification of plugin release binaries (orca#872).
pub mod plugin_sig;
pub mod power_inspect_tools;
/// `identity.privilege.audit` — who can escalate on this host and how (orca#681).
/// Read-only sudoers/doas parsing; flags dangling grants and lockout-inducing
/// sole grants.
pub mod privilege_tools;
pub mod profile_tool;
pub mod refusal_tools;
pub mod release_targets;
pub mod retention_tools;
pub mod schedule_tools;
pub mod telemetry_tools;

// Relocated 2026-06-01:
// - `engine` (LLM backend registry) → `projects/model/src/engine.rs`.
// - `sweep` (workspace cargo-machete/deny) → `projects/dev/src/sweep.rs`.
// - `dev_serve` (HTTP server for dev-source binaries) → `projects/dev/src/dev_serve.rs`.
// - The `cmd_dev_*` supervisor functions from `dev.rs` → `projects/dev/src/mode.rs`.
//   The remaining `dev.rs` holds the URL-fetch path used by `system.update`.
