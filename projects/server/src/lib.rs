#![recursion_limit = "256"]

include!(concat!(env!("OUT_DIR"), "/link_all.rs"));

use acquisition as _;
use container_runtime as _;
use db_remote as _;
use deploy_target as _;
use fleet_config as _;
use graphql as _;
use hosts as _;
use media as _;
use openapi as _;
use orca_inventory as _;
use plugin_abi as _;
use plugin_proto as _;
use service as _;
use storage as _;

mod bulk_plans;
pub mod daemon_client;
pub mod mcp;
pub mod serve;
pub mod spec_detail;

#[cfg(test)]
pub(crate) static ORCA_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
