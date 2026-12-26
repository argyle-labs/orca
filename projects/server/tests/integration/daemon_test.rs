#[cfg(unix)]
#[cfg(test)]
mod daemon_signal_tests {
    fn orca_bin() -> std::ffi::OsString {
        contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool)
            .expect("test environment")
            .nextest_bin_exe_orca
            .map_or_else(
                || env!("CARGO_BIN_EXE_orca").into(),
                std::ffi::OsString::from,
            )
    }

    use std::path::Path;
    use std::time::{Duration, Instant};
    use tempfile::tempdir;
    use utils::state::DaemonMode;

    const TEST_HTTP_PORT: u16 = 19998;
    const TEST_HTTPS_PORT: u16 = 19999;
    const TIMEOUT: Duration = Duration::from_mins(1);
    const POLL: Duration = Duration::from_millis(20);

    struct DaemonGuard(std::process::Child);

    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }

    fn send_signal(pid: u32, sig: &str) {
        let status = utils::command::new("kill")
            .args([&format!("-{sig}"), &pid.to_string()])
            .status()
            .expect("kill command failed");
        assert!(status.success(), "kill -{sig} {pid} failed");
    }

    struct StateDirWatch {
        _watcher: notify::RecommendedWatcher,
        changes: std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    }

    impl StateDirWatch {
        fn on(state_path: &Path) -> Self {
            let root = state_path
                .ancestors()
                .nth(2)
                .expect("state path sits two levels under the temp home");
            let (tx, changes) = std::sync::mpsc::channel();
            let mut watcher = notify::recommended_watcher(tx).expect("create watcher");
            notify::Watcher::watch(&mut watcher, root, notify::RecursiveMode::Recursive)
                .expect("watch temp home");
            Self {
                _watcher: watcher,
                changes,
            }
        }

        fn next_change(&self) {
            drop(self.changes.recv_timeout(POLL));
        }
    }

    fn wait_for_mode(
        child: &mut std::process::Child,
        state_path: &Path,
        target: DaemonMode,
    ) -> u32 {
        let watch = StateDirWatch::on(state_path);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Ok(Some(s)) = utils::state::read_from(state_path)
                && s.mode == target
            {
                return s.daemon_pid;
            }
            if let Ok(Some(status)) = child.try_wait() {
                panic!("daemon exited ({status}) before reaching mode={target:?}");
            }
            assert!(
                Instant::now() <= deadline,
                "timed out waiting for mode={target:?}"
            );
            watch.next_change();
        }
    }

    fn wait_for_file_gone(path: &Path) {
        let watch = StateDirWatch::on(path);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if !path.exists() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for state file removal"
            );
            watch.next_change();
        }
    }

    #[test]
    fn daemon_sigusr1_parks_sigusr2_reclaims_sigterm_exits() {
        let tmpdir = tempdir().expect("tempdir");
        let home = tmpdir.path().to_str().unwrap();
        let state_path = tmpdir.path().join(".orca/state.json");

        let child = utils::command::new(orca_bin())
            .env("HOME", home)
            .env("CARGO_TARGET_TMPDIR", env!("CARGO_TARGET_TMPDIR"))
            .env("ORCA_HOME", tmpdir.path().join(".orca"))
            .env_remove("ORCA_DB_PATH")
            .env("ORCA_HTTPS_PORT", TEST_HTTPS_PORT.to_string())
            .args(["daemon", "--port", &TEST_HTTP_PORT.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("failed to spawn orca daemon");
        let mut guard = DaemonGuard(child);

        let pid = wait_for_mode(&mut guard.0, &state_path, DaemonMode::Daemon);

        send_signal(pid, "USR1");
        wait_for_mode(&mut guard.0, &state_path, DaemonMode::Parked);

        send_signal(pid, "USR2");
        wait_for_mode(&mut guard.0, &state_path, DaemonMode::Daemon);

        send_signal(pid, "TERM");
        wait_for_file_gone(&state_path);
    }
}
