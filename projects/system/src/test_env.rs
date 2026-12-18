//! The crate's one rule for tests that mutate process env: mark the test
//! `#[serial_test::serial(env)]` and hold [`snapshot`] for its whole body, so
//! every var it sets or removes (including an ambient `ORCA_HOME`) is put back
//! before the next test runs.

use std::ffi::OsString;

#[derive(Debug)]
pub struct EnvSnapshot(Vec<(OsString, OsString)>);

#[must_use]
pub fn snapshot() -> EnvSnapshot {
    EnvSnapshot(std::env::vars_os().collect())
}

impl Drop for EnvSnapshot {
    fn drop(&mut self) {
        // SAFETY: sound under nextest's process-per-test; under threaded cargo test, env readers outside serial(env) can still race.
        unsafe {
            for (k, _) in std::env::vars_os() {
                if !self.0.iter().any(|(sk, _)| *sk == k) {
                    std::env::remove_var(k);
                }
            }
            for (k, v) in &self.0 {
                std::env::set_var(k, v);
            }
        }
    }
}

#[must_use]
pub fn pin_home(dir: &std::path::Path) -> EnvSnapshot {
    let restore = snapshot();
    let pinned = [
        (OsString::from("HOME"), dir.as_os_str().to_owned()),
        (
            OsString::from(contract::config::paths::ENV_ORCA_HOME),
            dir.join(".orca").into_os_string(),
        ),
    ];
    let mut target: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(k, _)| !pinned.iter().any(|(p, _)| p == k))
        .collect();
    target.extend(pinned);
    drop(EnvSnapshot(target));
    restore
}
