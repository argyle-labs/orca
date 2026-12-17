//! `dispatch` — runtime for OrcaTool. Paired with the `derive` proc-macro
//! crate (which emits inventory entries at compile time) — they form the
//! macro+runtime split (like `serde-derive`+`serde`) forced by Rust's
//! proc-macro crate restrictions.
//!
//! **NOT mesh-dispatch.** Sending a command to another peer over the mesh
//! lives in `system::mesh` (caller_token, remote_exec, `RemoteExec` trait). This crate
//! only routes tool calls within a single process.
//!
//! The contract (metadata traits, error, JsonAny, protocol types,
//! ToolCtx/OrcaTool/RemoteExec trait anchors) lives in `contract`. The
//! proc-macro that emits per-tool scaffolding is `derive`. This crate
//! provides:
//!
//! - The `ErasedTool` object-safe wrapper (`erased`)
//! - The `inventory` slice (`ToolRegistration`) that every `#[orca_tool]`
//!   submits into at linker time (`inventory_slice`)
//! - Free-function dispatchers that walk that slice — `mcp_definitions`,
//!   `dispatch`, `axum_router`, `clap_command`, `cli_dispatch` (`registry`)
//! - The OpenAPI spec injector (`openapi`)
//! - The unified clap-driven CLI surface — `register_op!` macro + `CliOp`
//!   inventory + dispatcher (`cli`)
//!
//! There is no `ToolRegistry` struct: all dispatch walks `inventory::iter`
//! directly, with results cached behind a `OnceLock`.

/// Crate-wide serialization lock for tests that mutate the process-global
/// `ORCA_DAEMON_URL` / `ORCA_HTTP_PORT` / `ORCA_HOME`. Those vars feed
/// `cli::local_daemon_reachable()`, which is a LIVE, uncached TCP probe — so a
/// test that momentarily drops `ORCA_DAEMON_URL` lets a concurrent test's probe
/// fall through to the compile-time default port, where a real dev daemon is
/// usually listening. Reachability then flips true, `run_unit` posts to the
/// process-global `OnceLock` MockDaemon (which answers `Ok` for any unknown
/// name), and the expected "unknown op" error never happens. Module-private
/// locks do NOT serialize across modules, so every test in this crate touching
/// those three vars must hold THIS single lock, for the whole async body (drive
/// it with `block_on` from a sync `#[test]`, never across an `.await`).
#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serializes every test that mutates or enumerates the process-global
/// `contract::unit` provider registry; a concurrent register/deregister makes
/// catalog reads (`mcp_definitions`, `unit_ops`) see transient providers.
/// Sync tests take it with `blocking_lock`, async tests with `.lock().await`.
#[cfg(test)]
pub(crate) static UNIT_REGISTRY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub mod action_sink;
pub mod cli;
pub mod diagnostics_surface;
pub mod openapi;
mod registry;
pub mod remote_ok;
pub mod tool_roles;
pub mod tunnel_surface;
pub mod unit_surface;
pub mod ups_surface;
pub mod vpn_surface;

pub use action_sink::{ActionSink, set_action_sink};
pub use tool_registry::{
    ErasedTool, ToolRegistration, ToolWrapper, dry_run_marked, require_dry_run_marked,
    value_to_text, with_id,
};

pub static DISPATCHER: tool_registry::ToolDispatcher = tool_registry::ToolDispatcher {
    init: registry::init_dispatcher,
    dispatch: registry::dispatch_boxed,
    post_local_daemon: cli::post_local_daemon,
    tool_manifest_json,
};

#[cfg(feature = "in-process")]
pub use registry::init;
#[cfg(feature = "core")]
pub use registry::run_on_system;

pub const IN_PROCESS: bool = cfg!(feature = "in-process");
pub use registry::{
    AMBIENT_PEER_KEY, CliArgs, SYSTEM_ID_KEY, clap_command, cli_dispatch, data_mutation_names,
    dispatch, dispatch_text, dispatchable, dry_run_aware_names, dry_run_neutralized_names,
    dynamic_owns, dynamic_tool_defs, execute_gated_names, local_only_names, mcp_definitions, names,
    plugin_idle_timeout, plugin_max_invoke, plugin_permit_wait, remote_ok_names, required_role,
    role_table, second_factor_names, set_dynamic_dispatch, take_ambient, tool_exists,
    tool_manifest_json, validate_tool_ids,
};
#[cfg(feature = "server")]
pub use registry::{PEER_HEADER, UnboundCaller, axum_router};
