//! The crate's one rule for tests that mutate process env: mark the test
//! `#[serial_test::serial(env)]` and hold [`snapshot`] for its whole body, so
//! every var it sets or removes (including an ambient `ORCA_HOME`) is put back
//! before the next test runs.

use std::ffi::OsString;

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

pub fn pin_home(dir: &std::path::Path) -> HomeEnvGuard {
    let prev_home = std::env::var("HOME").ok();
    let prev_orca = std::env::var(contract::config::paths::ENV_ORCA_HOME).ok();
    unsafe {
        std::env::set_var("HOME", dir);
        std::env::set_var(contract::config::paths::ENV_ORCA_HOME, dir.join(".orca"));
    }
    HomeEnvGuard {
        prev_home,
        prev_orca,
    }
}

#[derive(Debug)]
pub struct HomeEnvGuard {
    prev_home: Option<String>,
    prev_orca: Option<String>,
}

impl Drop for HomeEnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
            match &self.prev_orca {
                Some(v) => std::env::set_var(contract::config::paths::ENV_ORCA_HOME, v),
                None => std::env::remove_var(contract::config::paths::ENV_ORCA_HOME),
            }
        }
    }
}
