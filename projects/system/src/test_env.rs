pub use utils::env::testing::Snapshot as EnvSnapshot;

#[must_use]
pub fn snapshot() -> EnvSnapshot {
    utils::env::testing::snapshot()
}

#[must_use]
pub fn pin_home(dir: &std::path::Path) -> EnvSnapshot {
    let restore = snapshot();
    utils::env::testing::set("HOME", dir);
    utils::env::testing::set(contract::config::paths::ENV_ORCA_HOME, dir.join(".orca"));
    restore
}
