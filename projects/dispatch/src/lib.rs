#[cfg(test)]
pub(crate) static UNIT_REGISTRY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub mod action_sink;
pub mod catalog_cache;
pub mod cli;
pub mod diagnostics_surface;
pub mod openapi;
pub mod peer_tools;
pub mod plan_store;
mod registry;
pub mod remote_ok;
#[cfg(feature = "server")]
pub mod routes;
pub mod tool_roles;
pub mod tunnel_surface;
pub mod unit_surface;
pub mod ups_surface;
#[cfg(feature = "server")]
pub mod v1;
pub mod verb_meta;
pub mod vpn_surface;

pub use action_sink::{ActionSink, set_action_sink};
pub use tool_registry::{
    ErasedTool, ToolRegistration, ToolWrapper, dry_run_marked, install_dev_mode,
    require_dry_run_marked, value_to_text, with_id,
};

pub static DISPATCHER: tool_registry::ToolDispatcher = tool_registry::ToolDispatcher {
    init: registry::init_dispatcher,
    dispatch: registry::dispatch_boxed,
    post_local_daemon: cli::post_local_daemon,
    tool_manifest_json,
};

pub use registry::init;
#[cfg(feature = "core")]
pub use registry::run_on_system;

pub const IN_PROCESS: bool = cfg!(feature = "in-process");
pub use registry::{
    AMBIENT_PEER_KEY, Ambient, CliArgs, DynamicTools, SYSTEM_ID_KEY, authorize, clap_command,
    cli_dispatch, core_planned_names, data_mutation_names, dispatch, dispatch_text, dispatchable,
    dry_run_aware_names, dry_run_neutralized_names, dynamic_owns, dynamic_tool_defs,
    dynamic_tool_names, local_only_names, mcp_definitions, names, owner_scope, remote_ok_names,
    required_role, role_table, second_factor_names, sensitive, set_dynamic_dispatch, take_ambient,
    tool_exists, tool_manifest_json, validate_tool_ids,
};
#[cfg(feature = "server")]
pub use registry::{PEER_HEADER, UnboundCaller, axum_router};
