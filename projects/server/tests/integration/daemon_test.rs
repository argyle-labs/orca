/// Integration test for the `orca daemon start` signal loop.
///
/// Spawns the real binary with a temporary HOME so state.json is isolated,
/// then drives SIGUSR1 (park) → SIGUSR2 (reclaim) → SIGTERM (shutdown) and
/// verifies each state transition via the state file.
///
/// Requires the binary to be built before running: `cargo build`.
#[cfg(unix)]
#[cfg(test)]
mod daemon_signal_tests {
    /// nextest remaps this var when running from an archive extracted elsewhere;
    /// the compile-time path is only valid where the binary was built.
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

    /// HTTP port for the test daemon. Picked well above the orca default
    /// (`APP_REST_HTTP_PORT=12000`) so dev daemons on the workstation don't
    /// collide with the test process.
    const TEST_HTTP_PORT: u16 = 19998;
    /// HTTPS port for the test daemon. Must be distinct from any other
    /// process on the box (including a running real orca daemon on 12443).
    const TEST_HTTPS_PORT: u16 = 19999;
    // Generous: this test spawns a REAL daemon process and drives it via signals.
    // Under `make release` / CI the box runs the whole nextest suite (1400+ tests)
    // in parallel, saturating every core, so the spawned daemon's tokio runtime can
    // be starved and its signal future polled seconds late. A normal park/reclaim is
    // sub-second; the only failure mode this large window allows through is a genuine
    // hang (handler never fires), not load jitter. 15s was too tight and flaked at
    // exactly the deadline under a saturated box.
    const TIMEOUT: Duration = Duration::from_mins(1);
    const POLL: Duration = Duration::from_millis(20);

    /// RAII guard: kills + reaps the spawned daemon on drop, including on a
    /// test panic. Without this, a panic (e.g. a timeout) leaves the daemon
    /// orphaned, still holding the fixed test ports (19998/19999); the NEXT
    /// run's daemon then can't bind and exits within ~1s — turning one flaky
    /// failure into a cascade of port-conflict failures across runs.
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
            // Fail fast on a genuine regression: if the daemon process has
            // exited, no amount of waiting will reach `target` — surface its
            // exit status now instead of blocking until the timeout. Read state
            // first, so a daemon that transitioned and exited is still seen.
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
            // Pin the canonical state resolver to the tempdir. Setting HOME
            // alone is NOT enough: `$ORCA_HOME` takes precedence over `$HOME`
            // in `contract::config::paths`, so an inherited `$ORCA_HOME` (from
            // the parent shell / CI) would make the spawned daemon boot against
            // the real `~/.orca` and rotate the live mesh certs. Set it
            // explicitly to the isolated dir, and drop any inherited DB path.
            .env("ORCA_HOME", tmpdir.path().join(".orca"))
            .env_remove("ORCA_DB_PATH")
            // Override HTTPS port — the daemon now dual-binds, and the
            // default 12443 collides with any running real daemon on the
            // workstation. ORCA_HTTPS_PORT is the only knob (the test
            // doesn't expose a `--https-port` flag).
            .env("ORCA_HTTPS_PORT", TEST_HTTPS_PORT.to_string())
            .args(["daemon", "--port", &TEST_HTTP_PORT.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("failed to spawn orca daemon");
        // Own the child in a kill-on-drop guard so any panic below (timeout,
        // failed transition) still reaps the daemon instead of orphaning it on
        // the fixed test ports.
        let mut guard = DaemonGuard(child);

        // Wait for mode=Daemon (server bound and state written)
        let pid = wait_for_mode(&mut guard.0, &state_path, DaemonMode::Daemon);

        // SIGUSR1 → park
        send_signal(pid, "USR1");
        wait_for_mode(&mut guard.0, &state_path, DaemonMode::Parked);

        // SIGUSR2 → reclaim
        send_signal(pid, "USR2");
        wait_for_mode(&mut guard.0, &state_path, DaemonMode::Daemon);

        // SIGTERM → clean shutdown (state file removed)
        send_signal(pid, "TERM");
        wait_for_file_gone(&state_path);

        // `guard` drops here, reaping the (now-exited) daemon process.
    }
}
