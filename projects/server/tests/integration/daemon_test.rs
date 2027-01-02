#[cfg(unix)]
#[cfg(test)]
mod daemon_signal_tests {
    fn orca_bin() -> std::ffi::OsString {
        contract::bin_exe!(nextest_bin_exe_orca, "orca").expect("test environment")
    }

    use db::ports::MeshSidePort;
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

    #[derive(Clone, Copy)]
    struct Ports {
        http: u16,
        https: u16,
        mesh: u16,
    }

    fn free_ports() -> Ports {
        let start = 20_000 + u16::try_from(std::process::id() % 1_200).unwrap_or(0) * 10;
        let free = |port: u16| std::net::TcpListener::bind(("0.0.0.0", port)).is_ok();
        let first = (start..32_000)
            .step_by(10)
            .find(|first| (*first..first + 6).all(free))
            .expect("six free ports in a row");
        Ports {
            http: first,
            https: first + 1,
            mesh: first + 2,
        }
    }

    fn start_daemon(home: &Path, ports: Ports) -> DaemonGuard {
        let log = std::fs::File::create(home.join("daemon.log")).expect("create daemon log");
        let child = utils::command::new(orca_bin())
            .env("HOME", home)
            .env("CARGO_TARGET_TMPDIR", env!("CARGO_TARGET_TMPDIR"))
            .env("ORCA_HOME", home.join(".orca"))
            .env_remove(utils::home::ENV_ORCA_DB_PATH)
            .env("ORCA_HTTPS_PORT", ports.https.to_string())
            .env("ORCA_MESH_PORT", ports.mesh.to_string())
            .args(["daemon", "--port", &ports.http.to_string()])
            .stdout(log.try_clone().expect("share daemon log"))
            .stderr(log)
            .spawn()
            .expect("failed to spawn orca daemon");
        DaemonGuard(child)
    }

    struct FreshSystem {
        daemon: DaemonGuard,
        home: tempfile::TempDir,
        url: String,
        mesh_port: u16,
    }

    impl FreshSystem {
        async fn start() -> Self {
            let home = tempdir().expect("tempdir");
            let ports = free_ports();
            let mut system = Self {
                daemon: start_daemon(home.path(), ports),
                url: format!("http://127.0.0.1:{}", ports.http),
                mesh_port: ports.mesh,
                home,
            };
            system.wait_until_serving().await;
            system
        }

        async fn wait_until_serving(&mut self) {
            let watch = StateDirWatch::on(&self.state().join("state.json"));
            let deadline = Instant::now() + TIMEOUT;
            while self.call("GET", "/api/health", None, None).await.is_none() {
                if let Ok(Some(status)) = self.daemon.0.try_wait() {
                    panic!("daemon exited ({status}): {}", self.log());
                }
                assert!(Instant::now() < deadline, "not serving: {}", self.log());
                watch.next_change();
            }
        }

        fn state(&self) -> std::path::PathBuf {
            self.home.path().join(".orca")
        }

        fn log(&self) -> String {
            [
                self.home.path().join("daemon.log"),
                self.state().join("logs/daemon.jsonl"),
            ]
            .iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect()
        }

        fn token(&self) -> String {
            std::fs::read_to_string(self.state().join("bootstrap-token")).expect("bootstrap token")
        }

        async fn call(
            &self,
            method: &str,
            path: &str,
            bearer: Option<&str>,
            body: Option<utils::json::JsonRpcValue>,
        ) -> Option<(u16, utils::json::JsonRpcValue)> {
            let mut request = net::http::shared()
                .request_str(method, format!("{}{path}", self.url))
                .expect("http method")
                .max_attempts(1);
            if let Some(bearer) = bearer {
                request = request.bearer(bearer);
            }
            if let Some(body) = body {
                request = request.json(body);
            }
            let reply = request.send_raw().await.ok()?;
            let body = serde_json::from_slice(&reply.body).unwrap_or_default();
            Some((reply.status, body))
        }

        async fn bootstrap(&self, token: &str, username: &str) -> (u16, utils::json::JsonRpcValue) {
            let path = format!("/v1/users/{}/bootstrap", utils::id::new());
            let body = serde_json::json!({
                "token": token,
                "username": username,
                "password": PASSWORD,
            });
            self.call("POST", &path, None, Some(body))
                .await
                .expect("the daemon answers")
        }

        async fn sign_in(&self, username: &str) -> String {
            let body = serde_json::json!({
                "kind": "client",
                "client": "test",
                "username": username,
                "password": PASSWORD,
            });
            let (status, session) = self
                .call("POST", "/v1/sessions", None, Some(body))
                .await
                .expect("the daemon answers");
            assert_eq!(status, 200, "{session}");
            session["value"]["token"]
                .as_str()
                .expect("a client session carries its token")
                .to_owned()
        }

        async fn listed(&self, path: &str, bearer: &str) -> Vec<utils::json::JsonRpcValue> {
            let (status, page) = self
                .call("GET", path, Some(bearer), None)
                .await
                .expect("the daemon answers");
            assert_eq!(status, 200, "{page}");
            page["items"].as_array().expect("a page").clone()
        }

        async fn readable_paths(&self, bearer: &str) -> Vec<String> {
            let (status, spec) = self
                .call("GET", "/v1/openapi.json", Some(bearer), None)
                .await
                .expect("the daemon answers");
            assert_eq!(status, 200, "{spec}");
            let systems = self.listed("/v1/systems", bearer).await;
            let own = systems[0]["id"].as_str().expect("a system has an id");
            spec["paths"]
                .as_object()
                .expect("the spec lists its paths")
                .iter()
                .filter(|(path, methods)| path.starts_with("/v1/") && methods.get("get").is_some())
                .map(|(path, _)| path.replace("/v1/systems/{id}", &format!("/v1/systems/{own}")))
                .filter(|path| !path.contains('{'))
                .collect()
        }

        fn is_bound(&self, side: MeshSidePort) -> bool {
            std::net::TcpListener::bind(("127.0.0.1", side.beside(self.mesh_port))).is_err()
        }

        fn has_founded_a_mesh(&self) -> bool {
            let ca = pki::mesh_ca_cert_path(&self.state().join("pki"));
            assert_eq!(ca.exists(), self.state().join("raft/log.db").exists());
            ca.exists()
        }
    }

    const PASSWORD: &str = "correct horse battery";

    #[tokio::test]
    async fn a_fresh_system_answers_every_list_and_every_page_about_itself() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let bearer = system.sign_in("root").await;
        let paths = system.readable_paths(&bearer).await;
        assert!(paths.iter().any(|p| p == "/v1/releases"), "{paths:?}");
        let mut failures = Vec::new();
        for path in paths {
            match system.call("GET", &path, Some(&bearer), None).await {
                Some((200, _)) => {}
                Some((status, body)) => failures.push(format!("{path}: {status} {body}")),
                None => failures.push(format!("{path}: no answer")),
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        let meshes = system.listed("/v1/meshes", &bearer).await;
        assert_eq!(meshes.len(), 1, "{meshes:?}");
    }

    #[tokio::test]
    async fn many_requests_at_once_are_all_answered() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let bearer = system.sign_in("root").await;
        for _ in 0..4 {
            let answers = futures_util::future::join_all(
                (0..32).map(|_| system.call("GET", "/v1/users", Some(&bearer), None)),
            )
            .await;
            let refused: Vec<_> = answers
                .into_iter()
                .filter(|answer| !matches!(answer, Some((200, _))))
                .collect();
            assert!(refused.is_empty(), "{refused:?}");
        }
    }

    #[tokio::test]
    async fn raft_leaves_the_join_port_free() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        assert!(system.is_bound(MeshSidePort::Raft));
        assert!(!system.is_bound(MeshSidePort::Join));
    }

    #[tokio::test]
    async fn a_fresh_system_signs_up_its_first_user_over_http() {
        let system = FreshSystem::start().await;
        assert!(!system.has_founded_a_mesh());
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}\n{}", system.log());
        assert_eq!(body["value"]["role"], "super-admin", "{body}");
        assert!(system.has_founded_a_mesh());
        let bearer = system.sign_in("root").await;
        assert_eq!(system.listed("/v1/systems", &bearer).await.len(), 1);
        assert!(
            !system.log().contains("already installed"),
            "{}",
            system.log()
        );
    }

    #[tokio::test]
    async fn a_wrong_bootstrap_token_founds_nothing() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap("orca_boot_wrong", "root").await;
        assert_eq!(status, 403, "{body}");
        assert!(!system.has_founded_a_mesh());
        assert!(!system.state().join("raft").exists());
        let (_, signup) = system
            .call("GET", "/v1/signup", None, None)
            .await
            .expect("the daemon answers");
        assert_eq!(signup["reason"], "bootstrap", "{signup}");
    }

    #[tokio::test]
    async fn concurrent_first_signups_found_one_mesh_and_one_super_admin() {
        let system = FreshSystem::start().await;
        let token = system.token();
        let names = ["root0", "root1", "root2", "root3"];
        let replies = tokio::join!(
            system.bootstrap(&token, names[0]),
            system.bootstrap(&token, names[1]),
            system.bootstrap(&token, names[2]),
            system.bootstrap(&token, names[3]),
        );
        let replies = <[_; 4]>::from(replies);
        let winners: Vec<&str> = names
            .into_iter()
            .zip(&replies)
            .filter(|(_, (status, _))| *status == 200)
            .map(|(name, _)| name)
            .collect();
        let [winner] = winners.as_slice() else {
            panic!("{replies:?}\n{}", system.log());
        };
        assert!(
            replies
                .iter()
                .all(|(status, _)| [200, 403].contains(status)),
            "{replies:?}"
        );
        let bearer = system.sign_in(winner).await;
        assert_eq!(system.listed("/v1/users", &bearer).await.len(), 1);
        assert_eq!(system.listed("/v1/systems", &bearer).await.len(), 1);
        assert_eq!(system.log().matches("founded a mesh").count(), 1);
    }

    #[test]
    fn daemon_sigusr1_parks_sigusr2_reclaims_sigterm_exits() {
        let tmpdir = tempdir().expect("tempdir");
        let state_path = tmpdir.path().join(".orca/state.json");

        let ports = Ports {
            http: TEST_HTTP_PORT,
            https: TEST_HTTPS_PORT,
            mesh: free_ports().mesh,
        };
        let mut guard = start_daemon(tmpdir.path(), ports);

        let pid = wait_for_mode(&mut guard.0, &state_path, DaemonMode::Daemon);

        send_signal(pid, "USR1");
        wait_for_mode(&mut guard.0, &state_path, DaemonMode::Parked);

        send_signal(pid, "USR2");
        wait_for_mode(&mut guard.0, &state_path, DaemonMode::Daemon);

        send_signal(pid, "TERM");
        wait_for_file_gone(&state_path);
    }
}
