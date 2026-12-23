//! Canonical orca state-dir + path resolution.
//!
//! One source of truth for "where does this orca instance keep its state".
//! Every crate that needs the state dir, DB path, PKI dir, memory root, etc.
//! MUST resolve through here so a single `$ORCA_HOME` (or `$ORCA_DB_PATH`)
//! moves the whole instance, and two instances under different `$ORCA_HOME`
//! are fully independent.
//!
//! Historically this was split-brained: `files::ops::orca_home()` honored
//! `$ORCA_HOME` while `Config::load()` / PKI / db / state all hard-coded
//! `dirs::home_dir().join(".orca")` and silently ignored it — so `$ORCA_HOME`
//! isolated the loopback token but not the DB. This module unifies them;
//! `files::ops::orca_home()` now delegates here.
//!
//! Precedence:
//!   - state dir: `$ORCA_HOME` if set, else a per-process sandbox under
//!     `cargo test`, else `$HOME/.orca`.
//!   - db path:   `$ORCA_DB_PATH` if set (absolute override), else
//!     `<state_dir>/orca.db`.
//!
//! The test sandbox exists because opening the state dir MIGRATES the database.
//! On 2026-09-26 a suite run with no `$ORCA_HOME` applied an in-development
//! migration to a live `~/.orca/orca.db`; that host's daemon predated the
//! migration and then failed every write to an existing config row. A test
//! binary therefore never resolves a real home.
//!
//! A test that SPAWNS the orca binary must still set `$ORCA_HOME` on the child —
//! the child is a real binary, so the sandbox does not cover it.

use anyhow::{Context, Result};
use std::path::PathBuf;

use super::consts;

/// When set, overrides `$HOME/.orca` for EVERY path this module resolves.
pub use utils::home::ENV_ORCA_HOME;

/// Environment variable naming an explicit DB file path, overriding the
/// `<state_dir>/orca.db` default. Used for test isolation and unusual layouts.
pub const ENV_ORCA_DB_PATH: &str = "ORCA_DB_PATH";

#[cfg(test)]
use utils::home::test_sandbox_home;
pub use utils::home::{HomeEnv, home_state_dir, orca_home};

/// Like [`orca_home`] but errors (with context) when no home can be resolved.
pub fn state_dir() -> Result<PathBuf> {
    state_dir_for(&HomeEnv::from_process())
}

#[must_use]
pub fn home_env(env: &environment::OrcaEnv) -> HomeEnv {
    HomeEnv::resolve(
        env.orca_home.clone(),
        env.home.clone(),
        env.cargo_manifest_dir.is_some(),
    )
}

pub fn state_dir_for(home: &HomeEnv) -> Result<PathBuf> {
    home.orca_home()
        .context("no $ORCA_HOME and no $HOME to resolve orca state dir")
}

/// The orca DB file path: `$ORCA_DB_PATH` if set, else `<state_dir>/orca.db`.
pub fn db_path() -> Result<PathBuf> {
    db_path_from(
        utils::env::var_os(ENV_ORCA_DB_PATH).map(PathBuf::from),
        &HomeEnv::from_process(),
    )
}

pub fn db_path_from(explicit: Option<PathBuf>, home: &HomeEnv) -> Result<PathBuf> {
    if let Some(p) = explicit
        && !p.as_os_str().is_empty()
        && !home.diverts_to_sandbox(&p)
    {
        return Ok(p);
    }
    Ok(state_dir_for(home)?.join(consts::APP_DB_FILE))
}

/// PKI material dir: `<state_dir>/pki`.
pub fn pki_dir() -> Result<PathBuf> {
    pki_dir_for(&HomeEnv::from_process())
}

pub fn pki_dir_for(home: &HomeEnv) -> Result<PathBuf> {
    Ok(state_dir_for(home)?.join(consts::APP_PKI_DIR))
}

/// Memory root: `<state_dir>/memory`.
pub fn memory_root() -> Result<PathBuf> {
    Ok(state_dir()?.join("memory"))
}

/// Per-profile content root: `<state_dir>/profiles`.
pub fn profiles_dir() -> Result<PathBuf> {
    Ok(state_dir()?.join(consts::APP_PROFILES_DIR))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(orca_home: Option<&std::path::Path>, home: &std::path::Path) -> HomeEnv {
        HomeEnv {
            orca_home: orca_home.map(std::path::Path::to_path_buf),
            home: Some(home.to_path_buf()),
            cargo_test: true,
        }
    }

    #[test]
    fn resolution_precedence() {
        let base = std::env::temp_dir().join(format!("orca-paths-{}", std::process::id()));
        let orca = base.join("state");
        let home = base.join("home");

        let env = env_of(Some(&orca), &home);
        assert_eq!(env.orca_home().unwrap(), orca);
        assert_eq!(
            db_path_from(None, &env).unwrap(),
            orca.join(consts::APP_DB_FILE)
        );
        assert_eq!(pki_dir_for(&env).unwrap(), orca.join(consts::APP_PKI_DIR));

        let dbp = orca.join("custom").join("x.db");
        assert_eq!(db_path_from(Some(dbp.clone()), &env).unwrap(), dbp);

        let env = env_of(None, &home);
        assert_eq!(
            env.home_state_dir().unwrap(),
            home.join(consts::APP_STATE_DIR)
        );

        let resolved = env.orca_home().unwrap();
        assert_ne!(resolved, home.join(consts::APP_STATE_DIR));
        assert!(
            resolved.starts_with(std::env::temp_dir()),
            "sandbox lives under the temp dir: {resolved:?}"
        );
        assert!(resolved.is_dir(), "sandbox is created eagerly");
    }

    #[test]
    fn the_sandbox_is_stable_within_a_process() {
        assert_eq!(test_sandbox_home(), test_sandbox_home());
    }

    #[test]
    fn a_test_binary_never_resolves_the_real_home() {
        let process = HomeEnv::from_process();
        let env = HomeEnv {
            orca_home: None,
            ..process.clone()
        };
        let real = process.home_state_dir().expect("HOME set");
        assert_ne!(env.orca_home().unwrap(), real);
        assert!(
            process.orca_home.is_none(),
            "an ambient $ORCA_HOME is ignored"
        );
    }

    #[test]
    fn an_ambient_orca_home_cannot_aim_a_test_run_at_live_state() {
        let live = PathBuf::from("/Users/someone").join(consts::APP_STATE_DIR);
        let live_db = live.join(consts::APP_DB_FILE);
        let home = PathBuf::from("/Users/someone");

        let env = env_of(Some(&live), &home);
        let resolved = env.orca_home().unwrap();
        assert_ne!(resolved, live, "a test run must not resolve live state");
        assert!(resolved.starts_with(std::env::temp_dir()));

        assert_ne!(db_path_from(Some(live_db.clone()), &env).unwrap(), live_db);

        let owned = std::env::temp_dir().join(format!("orca-owned-{}", std::process::id()));
        let env = env_of(Some(&owned), &home);
        assert_eq!(env.orca_home().unwrap(), owned);
    }
}
