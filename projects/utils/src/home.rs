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
    pub cargo_test: bool,
}

impl HomeEnv {
    #[must_use]
    pub fn resolve(orca_home: Option<PathBuf>, home: Option<PathBuf>, under_cargo: bool) -> Self {
        let cargo_test = under_cargo_test(under_cargo);
        Self {
            orca_home: orca_home.filter(|_| !cargo_test),
            home,
            cargo_test,
        }
    }

    #[must_use]
    pub fn from_process() -> Self {
        Self::resolve(
            crate::env::var_os(ENV_ORCA_HOME).map(PathBuf::from),
            crate::env::var_os("HOME").map(PathBuf::from),
            crate::env::var_os("CARGO_MANIFEST_DIR").is_some(),
        )
    }

    #[must_use]
    pub fn orca_home(&self) -> Option<PathBuf> {
        if let Some(explicit) = &self.orca_home {
            if self.diverts_to_sandbox(explicit) {
                return Some(test_sandbox_home());
            }
            return Some(explicit.clone());
        }
        if self.cargo_test && self.home_state_dir().is_some() {
            return Some(test_sandbox_home());
        }
        self.home_state_dir()
    }

    #[must_use]
    pub fn diverts_to_sandbox(&self, requested: &Path) -> bool {
        self.cargo_test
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

#[must_use]
pub fn under_cargo_test(under_cargo: bool) -> bool {
    under_cargo && std::env::current_exe().is_ok_and(|exe| is_test_binary_path(&exe))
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

const SANDBOX_PREFIX: &str = "orca-test-home-";

/// One state dir per test process, shared by every resolved path. Keeps the
/// `.orca` leaf so shape assertions (`…/.orca/pki`) hold.
#[doc(hidden)]
pub fn test_sandbox_home() -> PathBuf {
    static SANDBOX: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    SANDBOX
        .get_or_init(|| fresh_sandbox(&std::env::temp_dir(), std::process::id(), &crate::id::new()))
        .clone()
}

fn fresh_sandbox(tmp: &Path, pid: u32, instance: &str) -> PathBuf {
    remove_sandboxes_of_pid(tmp, pid);
    let dir = tmp
        .join(format!("{SANDBOX_PREFIX}{pid}-{instance}"))
        .join(APP_STATE_DIR);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("could not create test state dir {}: {e}", dir.display());
    }
    dir
}

fn remove_sandboxes_of_pid(tmp: &Path, pid: u32) {
    let legacy = format!("{SANDBOX_PREFIX}{pid}");
    let instances = format!("{legacy}-");
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if (name == legacy || name.starts_with(&instances))
            && let Err(e) = std::fs::remove_dir_all(entry.path())
        {
            tracing::warn!("could not remove stale test state dir {name}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_sandbox_clears_every_earlier_sandbox_of_its_pid_and_no_other() -> std::io::Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let stale = [
            tmp.path().join("orca-test-home-42"),
            tmp.path().join("orca-test-home-42-old-instance"),
        ];
        let kept = [
            tmp.path().join("orca-test-home-421"),
            tmp.path().join("orca-test-home-7-other"),
        ];
        for dir in stale.iter().chain(&kept) {
            std::fs::create_dir_all(dir.join(APP_STATE_DIR))?;
            std::fs::write(dir.join(APP_STATE_DIR).join(".db_key"), "poisoned")?;
        }
        let home = fresh_sandbox(tmp.path(), 42, "new-instance");
        assert_eq!(
            home,
            tmp.path()
                .join("orca-test-home-42-new-instance")
                .join(APP_STATE_DIR)
        );
        assert!(home.is_dir());
        assert!(!home.join(".db_key").exists());
        assert!(stale.iter().all(|d| !d.exists()));
        assert!(kept.iter().all(|d| d.exists()));
        Ok(())
    }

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
