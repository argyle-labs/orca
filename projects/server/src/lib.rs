#![recursion_limit = "256"]

use agents as _;
use auth as _;
use backup as _;
use config_source as _;
use files as _;
use mesh as _;
use namespace as _;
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

mod bulk_plans;
pub mod daemon_client;
pub mod mcp;
pub mod serve;
pub mod spec_detail;

#[cfg(test)]
pub(crate) static ORCA_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
