//! Orca state-dir resolution — the single resolver every crate shares
//! (`contract::config::paths` delegates here), living in the leaf crate so a
//! thin plugin reaches it without linking `contract`.
//!
//! `$ORCA_HOME` if set, else a per-process sandbox under `cargo test`, else
//! `$HOME/.orca`. A test binary never resolves a real home because opening the
//! state dir migrates the database.

use std::path::{Path, PathBuf};

/// Environment variable naming the orca state directory root.
pub const ENV_ORCA_HOME: &str = "ORCA_HOME";
/// State dir name under `$HOME`.
pub const APP_STATE_DIR: &str = ".orca";

#[derive(Debug, Clone, Default)]
pub struct HomeEnv {
    pub orca_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

impl HomeEnv {
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            orca_home: crate::env::var_os(ENV_ORCA_HOME)
                .filter(|_| !is_cargo_test_binary())
                .map(PathBuf::from),
            home: crate::env::var_os("HOME").map(PathBuf::from),
        }
    }

    #[must_use]
    pub fn orca_home(&self) -> Option<PathBuf> {
        if let Some(explicit) = &self.orca_home {
            if self.diverts_to_sandbox(explicit) {
                return Some(test_sandbox_home());
            }
            return Some(explicit.clone());
        }
        if is_cargo_test_binary() && self.home_state_dir().is_some() {
            return Some(test_sandbox_home());
        }
        self.home_state_dir()
    }

    #[must_use]
    pub fn diverts_to_sandbox(&self, requested: &Path) -> bool {
        is_cargo_test_binary()
            && !requested.starts_with(std::env::temp_dir())
            && self.home_state_dir().is_some()
    }

    #[must_use]
    pub fn home_state_dir(&self) -> Option<PathBuf> {
        self.home.as_ref().map(|h| h.join(APP_STATE_DIR))
    }
}

#[must_use]
pub fn orca_home() -> Option<PathBuf> {
    HomeEnv::from_process().orca_home()
}

#[doc(hidden)]
#[must_use]
pub fn home_state_dir() -> Option<PathBuf> {
    HomeEnv::from_process().home_state_dir()
}

#[must_use]
pub fn orca_config_path() -> PathBuf {
    crate::env::var_os("ORCA_CONFIG").map_or_else(
        || {
            home_state_dir()
                .unwrap_or_else(|| Path::new("/").join(APP_STATE_DIR))
                .join("orca.toml")
        },
        PathBuf::from,
    )
}

#[doc(hidden)]
#[must_use]
pub fn is_cargo_test_binary() -> bool {
    if crate::env::var_os("CARGO_MANIFEST_DIR").is_none() {
        return false;
    }
    crate::env::var_os("NEXTEST").is_some()
        || std::env::current_exe().is_ok_and(|exe| is_test_binary_path(&exe))
}

#[doc(hidden)]
#[must_use]
pub fn is_test_binary_path(exe: &Path) -> bool {
    let mut dirs = exe.ancestors().skip(1).map(Path::file_name);
    match dirs.next().flatten() {
        Some(dir) if dir == "deps" => true,
        Some(dir) if dir == "out" => {
            let mut rest = dirs.skip(2);
            rest.next().flatten().is_some_and(|build| build == "build")
        }
        _ => false,
    }
}

/// One state dir per test process, shared by every resolved path. Keeps the
/// `.orca` leaf so shape assertions (`…/.orca/pki`) hold.
#[doc(hidden)]
pub fn test_sandbox_home() -> PathBuf {
    static SANDBOX: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    SANDBOX
        .get_or_init(|| {
            let dir = std::env::temp_dir()
                .join(format!("orca-test-home-{}", std::process::id()))
                .join(APP_STATE_DIR);
            // A failure here surfaces at the first real read, which reports the path.
            if let Err(e) = std::fs::create_dir_all(&dir) {
                tracing::warn!("could not create test state dir {}: {e}", dir.display());
            }
            dir
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_binaries_are_recognized_in_both_cargo_layouts() {
        assert!(is_test_binary_path(Path::new(
            "/w/target/debug/deps/orca_utils-0123abcd"
        )));
        assert!(is_test_binary_path(Path::new(
            "/w/target/debug/build/orca-utils/0123abcd/out/orca_utils-0123abcd"
        )));
        assert!(!is_test_binary_path(Path::new("/w/target/debug/orca")));
        assert!(!is_test_binary_path(Path::new(
            "/w/target/debug/build/orca-utils/out/orca_utils-0123abcd"
        )));
        assert!(!is_test_binary_path(Path::new("/usr/local/bin/orca")));
    }
}
