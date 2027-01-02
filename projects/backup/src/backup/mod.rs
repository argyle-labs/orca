pub mod collision;
pub mod host;
pub mod local;
pub mod provider;
pub mod proxy;
pub mod resource;
pub mod safety;
pub mod service_kind;
pub mod store;
pub mod target;
pub mod tools;

pub use local::LocalTarget;
pub use provider::{BackupOutcome, BackupProvider, register_provider};
pub use store::{BackupSlot, BackupStore};
pub use target::{BackupTargetProvider, register_target};
pub use tools::register_builtin_providers;
