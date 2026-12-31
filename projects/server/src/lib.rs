#![recursion_limit = "256"]

include!(concat!(env!("OUT_DIR"), "/link_all.rs"));

mod bulk_plans;
pub mod daemon_client;
pub mod mcp;
pub mod serve;
pub mod spec_detail;

#[cfg(test)]
pub(crate) static ORCA_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
