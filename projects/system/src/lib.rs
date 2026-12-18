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

pub mod capability;
pub mod capability_tools;
pub mod fleet;
pub mod host;
pub mod host_identity;
pub mod mesh;
pub mod owner;
pub mod periodic;
pub mod policy_scope;
pub mod power;
pub mod remediation;
pub mod root_owned;
pub mod supervisor;
pub mod system_detail_view;
pub mod system_id;
pub mod system_info;
pub mod system_info_tool;
pub mod system_info_types;
#[cfg(any(test, feature = "test-util"))]
pub mod test_caller;
#[cfg(any(test, feature = "test-util"))]
pub mod test_env;
pub mod topology;
pub mod unit_identity;
pub mod update;
pub mod update_state;
pub use periodic::init;
pub mod journal_tools;
pub mod power_inspect_tools;
