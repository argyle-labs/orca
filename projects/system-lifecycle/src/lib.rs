pub mod capability_index;
pub mod commands;
pub mod config_tools;
mod console;
pub mod cron;
pub mod csp;
pub mod daemon;
pub mod daemon_latency;
pub mod dev;
pub mod diagnostic;
pub mod fleet_update;
pub mod guest_exec_provider;
pub mod hook;
pub mod install;
pub mod install_status;
pub mod lxc_dev;
pub mod lxc_exec;
pub mod maintenance;
pub mod mcp_client_config;
pub mod package;
pub mod privilege_tools;
pub mod schedule_owners;
pub mod schedule_tools;
pub mod scheduler;
pub mod sysadmin;
pub mod system;
pub mod target_roll;
pub mod timezone_converge;

static MIGRATIONS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/migrations");

inventory::submit! {
    db::MigrationSet { owner: "system-lifecycle", dir: &MIGRATIONS }
}
