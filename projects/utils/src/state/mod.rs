use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::time::Timestamp;
use std::path::{Path, PathBuf};

#[derive(Copy, Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DaemonMode {
    Daemon,
    Parked,
    Dev,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonState {
    pub daemon_pid: u32,
    pub active_pid: u32,
    pub port: u16,
    pub mode: DaemonMode,
    pub binary: String,
    pub version: String,
    pub started_at: Timestamp,
}

#[must_use]
pub fn state_path_in(home: &Path) -> PathBuf {
    home.join("state.json")
}

#[must_use]
pub fn state_path() -> PathBuf {
    state_path_in(
        &crate::home::HomeEnv::from_process()
            .orca_home()
            .unwrap_or_else(|| PathBuf::from("/tmp").join(crate::home::APP_STATE_DIR)),
    )
}

pub fn read_from(path: &Path) -> Result<Option<DaemonState>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(path)?;
    let state: DaemonState = serde_json::from_str(&raw)?;
    Ok(Some(state))
}

pub fn write_to(path: &Path, state: &DaemonState) -> Result<()> {
    let body = serde_json::to_string_pretty(state)?;
    crate::atomic::write_mkdir(path, body.as_bytes())?;
    Ok(())
}

pub(crate) fn clear_at(path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

pub(crate) fn set_mode_at(path: &Path, mode: DaemonMode) -> Result<()> {
    if let Some(mut s) = read_from(path)? {
        s.mode = mode;
        write_to(path, &s)?;
    }
    Ok(())
}

pub fn read() -> Result<Option<DaemonState>> {
    read_from(&state_path())
}

pub fn write(state: &DaemonState) -> Result<()> {
    write_to(&state_path(), state)
}

pub fn set_mode(mode: DaemonMode) -> Result<()> {
    set_mode_at(&state_path(), mode)
}

pub fn set_active_pid(pid: u32) -> Result<()> {
    if let Some(mut s) = read()? {
        s.active_pid = pid;
        write(&s)?;
    }
    Ok(())
}

pub fn clear() -> Result<()> {
    clear_at(&state_path())
}

#[cfg(feature = "reactor")]
pub async fn wait_for_mode(target: DaemonMode, timeout_secs: u64) -> Result<()> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Ok(Some(s)) = read()
            && s.mode == target
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for daemon mode {target:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn sample_state() -> DaemonState {
        DaemonState {
            daemon_pid: 1234,
            active_pid: 1234,
            port: 12000,
            mode: DaemonMode::Daemon,
            binary: "/usr/local/bin/orca".to_owned(),
            version: "0.1.0".to_owned(),
            started_at: crate::time::now(),
        }
    }

    #[test]
    fn daemon_mode_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&DaemonMode::Daemon).unwrap(),
            r#""daemon""#
        );
        assert_eq!(
            serde_json::to_string(&DaemonMode::Parked).unwrap(),
            r#""parked""#
        );
        assert_eq!(serde_json::to_string(&DaemonMode::Dev).unwrap(), r#""dev""#);
    }

    #[test]
    fn daemon_mode_deserializes_lowercase() {
        let mode: DaemonMode = serde_json::from_str(r#""daemon""#).unwrap();
        assert_eq!(mode, DaemonMode::Daemon);

        let mode: DaemonMode = serde_json::from_str(r#""parked""#).unwrap();
        assert_eq!(mode, DaemonMode::Parked);

        let mode: DaemonMode = serde_json::from_str(r#""dev""#).unwrap();
        assert_eq!(mode, DaemonMode::Dev);
    }

    #[test]
    fn read_from_missing_file_returns_none() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");
        let result = read_from(&path);
        assert!(result.is_ok(), "expected Ok, got: {result:?}");
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn read_from_valid_json_deserializes_correctly() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");

        let original = sample_state();
        std::fs::write(&path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        let result = read_from(&path).unwrap().expect("expected Some(state)");
        assert_eq!(result.daemon_pid, 1234);
        assert_eq!(result.port, 12000);
        assert_eq!(result.mode, DaemonMode::Daemon);
        assert_eq!(result.version, "0.1.0");
    }

    #[test]
    fn read_from_malformed_json_returns_err() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, "{ this is not valid json }").unwrap();

        let result = read_from(&path);
        assert!(result.is_err(), "expected Err on malformed JSON, got Ok");
    }

    #[test]
    fn write_and_read_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");

        let original = sample_state();
        write_to(&path, &original).unwrap();

        let restored = read_from(&path)
            .unwrap()
            .expect("expected Some after write");
        assert_eq!(restored.daemon_pid, original.daemon_pid);
        assert_eq!(restored.active_pid, original.active_pid);
        assert_eq!(restored.port, original.port);
        assert_eq!(restored.mode, original.mode);
        assert_eq!(restored.binary, original.binary);
        assert_eq!(restored.version, original.version);
    }

    #[test]
    fn write_to_creates_parent_directories() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("deep").join("state.json");

        let state = sample_state();
        let result = write_to(&path, &state);
        assert!(
            result.is_ok(),
            "write_to should create parent dirs: {result:?}"
        );
        assert!(path.exists(), "state file should exist after write_to");
    }

    #[test]
    fn set_mode_at_updates_only_mode_field() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");

        let original = sample_state();
        write_to(&path, &original).unwrap();

        set_mode_at(&path, DaemonMode::Parked).unwrap();

        let updated = read_from(&path)
            .unwrap()
            .expect("expected Some after set_mode_at");
        assert_eq!(updated.mode, DaemonMode::Parked, "mode should be updated");
        assert_eq!(updated.daemon_pid, original.daemon_pid);
        assert_eq!(updated.active_pid, original.active_pid);
        assert_eq!(updated.port, original.port);
        assert_eq!(updated.binary, original.binary);
        assert_eq!(updated.version, original.version);
    }

    #[test]
    fn set_mode_at_on_missing_file_is_noop() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");
        let result = set_mode_at(&path, DaemonMode::Dev);
        assert!(result.is_ok());
        assert!(
            !path.exists(),
            "no file should be created when state is absent"
        );
    }

    #[test]
    fn clear_at_removes_existing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");

        let state = sample_state();
        write_to(&path, &state).unwrap();
        assert!(path.exists());

        clear_at(&path).unwrap();
        assert!(
            !path.exists(),
            "state file should be removed after clear_at"
        );
    }

    #[test]
    fn clear_at_on_missing_file_is_ok() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");
        let result = clear_at(&path);
        assert!(result.is_ok());
    }

    #[test]
    fn full_lifecycle_write_update_clear() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");

        let state = sample_state();
        write_to(&path, &state).unwrap();
        assert_eq!(read_from(&path).unwrap().unwrap().mode, DaemonMode::Daemon);

        set_mode_at(&path, DaemonMode::Parked).unwrap();
        assert_eq!(read_from(&path).unwrap().unwrap().mode, DaemonMode::Parked);

        set_mode_at(&path, DaemonMode::Dev).unwrap();
        assert_eq!(read_from(&path).unwrap().unwrap().mode, DaemonMode::Dev);

        clear_at(&path).unwrap();
        assert!(read_from(&path).unwrap().is_none());
    }
}
