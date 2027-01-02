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

    type Json = utils::json::JsonRpcValue;

    const ID_IN_PATH: &str = concat!('{', "id", '}');

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum DryRun {
        Refused(String),
        PlanWithoutId,
        Plan,
        Wrong(String),
    }

    impl DryRun {
        fn of(reply: Option<(u16, Json)>) -> Self {
            let Some((status, answer)) = reply else {
                return Self::Wrong("no answer".to_owned());
            };
            match status {
                200 if answer["kind"] != "plan" => Self::Wrong(answer.to_string()),
                200 if answer["plan"]["planId"].is_string() => Self::Plan,
                200 => Self::PlanWithoutId,
                _ if answer["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("answered a dry run")) =>
                {
                    Self::Wrong(format!("{status} {answer}"))
                }
                _ => Self::Refused(format!("{status} {}", answer["message"])),
            }
        }
    }

    struct PlannableOp {
        method: String,
        path: String,
        bodies: Vec<Json>,
    }

    fn resolved<'s>(spec: &'s Json, schema: &'s Json) -> &'s Json {
        let mut schema = schema;
        loop {
            let next = schema["$ref"]
                .as_str()
                .and_then(|reference| spec.pointer(reference.trim_start_matches('#')))
                .or_else(|| {
                    ["anyOf", "allOf", "oneOf"]
                        .iter()
                        .find_map(|key| schema[*key].as_array())
                        .and_then(|options| options.iter().find(|o| o["type"] != "null"))
                });
            match next {
                Some(next) => schema = next,
                None => return schema,
            }
        }
    }

    fn options(spec: &Json, schema: &Json) -> Vec<Json> {
        let mut holder = schema;
        while let Some(next) = holder["$ref"]
            .as_str()
            .and_then(|reference| spec.pointer(reference.trim_start_matches('#')))
        {
            holder = next;
        }
        if let Some(values) = holder["enum"].as_array() {
            return values.clone();
        }
        holder["oneOf"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| option.get("const").cloned())
            .collect()
    }

    fn sample(spec: &Json, name: &str, schema: &Json) -> Json {
        if let Some(first) = options(spec, schema).into_iter().next() {
            return first;
        }
        let schema = resolved(spec, schema);
        if let Some(only) = schema.get("const") {
            return only.clone();
        }
        let is = |kind: &str| {
            schema["type"] == kind
                || schema["type"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|k| k == kind))
        };
        if schema["properties"].is_object() {
            return required_fields(spec, schema).into();
        }
        if is("object") {
            return serde_json::json!({});
        }
        if is("array") {
            return serde_json::json!([]);
        }
        if is("boolean") {
            return false.into();
        }
        if is("integer") || is("number") {
            return 1.into();
        }
        if name == "id" || name.ends_with("Id") || name.ends_with("_id") {
            return utils::id::new().into();
        }
        if name.to_lowercase().contains("password") {
            return PASSWORD.into();
        }
        "sample-text".into()
    }

    fn required_fields(spec: &Json, schema: &Json) -> utils::json::JsonRpcObject {
        schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .map(|name| {
                let value = sample(spec, name, &schema["properties"][name]);
                (name.to_owned(), value)
            })
            .collect()
    }

    fn bodies(spec: &Json, schema: &Json) -> Vec<Json> {
        let schema = resolved(spec, schema);
        let base = required_fields(spec, schema);
        let mut bodies = vec![base.clone()];
        for (name, field) in schema["properties"].as_object().into_iter().flatten() {
            bodies.extend(options(spec, field).into_iter().map(|option| {
                let mut body = base.clone();
                body.insert(name.clone(), option);
                body
            }));
        }
        if let Some(changes) = schema.pointer("/properties/changes") {
            let all = serde_json::json!({ "all": true });
            let changes: Json = required_fields(spec, resolved(spec, changes)).into();
            bodies.extend([utils::json::JsonRpcObject::from_iter([
                ("filter".to_owned(), all),
                ("changes".to_owned(), changes),
            ])]);
        }
        let mut full = base;
        for (name, field) in schema["properties"].as_object().into_iter().flatten() {
            full.entry(name.clone())
                .or_insert_with(|| sample(spec, name, field));
        }
        bodies.push(full);
        bodies.into_iter().map(Into::into).collect()
    }

    fn plannable_ops(spec: &Json) -> Vec<PlannableOp> {
        let is_plannable = |op: &Json| {
            op["parameters"]
                .as_array()
                .is_some_and(|all| all.iter().any(|p| p["name"] == "dryRun"))
        };
        spec["paths"]
            .as_object()
            .into_iter()
            .flatten()
            .flat_map(|(path, methods)| {
                methods
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(move |(method, op)| (path, method, op))
            })
            .filter(|(_, _, op)| is_plannable(op))
            .map(|(path, method, op)| PlannableOp {
                method: method.to_uppercase(),
                path: path.clone(),
                bodies: op
                    .pointer("/requestBody/content/application~1json/schema")
                    .map_or_else(
                        || vec![serde_json::json!({})],
                        |schema| bodies(spec, schema),
                    ),
            })
            .collect()
    }

    impl FreshSystem {
        async fn prove_every_factor(&self, bearer: &str) {
            let post = async |path: &str, body: Json| {
                let (status, answer) = self
                    .call("POST", path, Some(bearer), Some(body))
                    .await
                    .expect("the daemon answers");
                assert_eq!(status, 200, "{path}: {answer}");
                answer["value"].clone()
            };
            let step_up = "/v1/sessions/current/step_up";
            post(step_up, serde_json::json!({ "password": PASSWORD })).await;
            let user = self.listed("/v1/users", bearer).await[0]["id"]
                .as_str()
                .expect("a user has an id")
                .to_owned();
            let factor = format!("/v1/users/{user}/second_factor");
            let started = post(&factor, serde_json::json!({ "action": "enroll" })).await;
            let uri = started["otpauthUri"].as_str().expect("an otpauth uri");
            let code = auth::testing::current_totp_code(uri).expect("a code");
            let confirm = serde_json::json!({ "action": "confirm", "code": code });
            let enrolled = post(&factor, confirm).await;
            let recovery = enrolled["recoveryCodes"][0]
                .as_str()
                .expect("a recovery code");
            post(
                "/v1/sessions/current/second_factor",
                serde_json::json!({ "method": "recovery_code", "code": recovery }),
            )
            .await;
            post(step_up, serde_json::json!({ "password": PASSWORD })).await;
        }

        async fn dry_run(&self, op: &PlannableOp, bearer: &str) -> DryRun {
            let resource = op.path.split('/').nth(2).unwrap_or_default();
            let id = self.an_id_of(resource, bearer).await;
            let path = format!("{}?dryRun=true", op.path.replace(ID_IN_PATH, &id));
            let mut outcome = DryRun::Refused(String::new());
            for body in &op.bodies {
                let sent = (op.method != "DELETE").then(|| body.clone());
                let reply = self.call(&op.method, &path, Some(bearer), sent).await;
                outcome = outcome.max(DryRun::of(reply));
            }
            outcome
        }

        async fn an_id_of(&self, resource: &str, bearer: &str) -> String {
            if resource == "sessions" {
                return "current".to_owned();
            }
            let listed = self
                .call("GET", &format!("/v1/{resource}"), Some(bearer), None)
                .await;
            listed
                .and_then(|(_, page)| {
                    let rows = page["items"].as_array()?;
                    let own = rows.iter().find(|row| row["username"] == "root");
                    own.or_else(|| rows.first())?["id"]
                        .as_str()
                        .map(str::to_owned)
                })
                .unwrap_or_else(utils::id::new)
        }
    }

    #[tokio::test]
    async fn no_dry_run_ever_answers_applied() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let bearer = system.sign_in("root").await;
        system.prove_every_factor(&bearer).await;
        let (_, spec) = system
            .call("GET", "/v1/openapi.json", Some(&bearer), None)
            .await
            .expect("the daemon answers");
        let own = system.listed("/v1/systems", &bearer).await[0]["id"]
            .as_str()
            .expect("a system has an id")
            .to_owned();
        for (_, method, path, body) in watched_writes(&own) {
            system.wrote(method, &path, &bearer, body).await;
        }
        let ops = plannable_ops(&spec);
        assert!(ops.len() > 100, "only {} plannable operations", ops.len());
        let mut wrong = Vec::new();
        let mut outcomes = Vec::new();
        for op in ops {
            let outcome = system.dry_run(&op, &bearer).await;
            if let DryRun::Wrong(why) = &outcome {
                wrong.push(format!("{} {}: {why}", op.method, op.path));
            }
            outcomes.push(format!("{} {}: {outcome:?}", op.method, op.path));
        }
        println!("{}", outcomes.join("\n"));
        let once_applied = [
            "second_factor",
            "recovery_codes",
            "passkeys",
            "step_up",
            "password",
            "roll",
            "update",
        ];
        for name in once_applied {
            let planned = outcomes
                .iter()
                .any(|o| o.contains(&format!("/{name}: Plan")));
            assert!(planned, "{name} was never planned");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[tokio::test]
    async fn a_plan_lists_the_fields_it_changes_and_refuses_once_they_changed() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let bearer = system.sign_in("root").await;
        let call = async |method: &str, path: &str, body: Json| {
            system
                .call(method, path, Some(&bearer), Some(body))
                .await
                .expect("the daemon answers")
        };
        let (status, unnamed) = call("POST", "/v1/areas", serde_json::json!({})).await;
        assert_eq!(
            (status, &unnamed["field"]),
            (400, &"name".into()),
            "{unnamed}"
        );
        let (status, gated) = call(
            "DELETE",
            &format!("/v1/users/{}", utils::id::new()),
            serde_json::json!({}),
        )
        .await;
        assert_eq!(status, 403, "{gated}");
        assert!(
            gated["remediation"][0]["steps"][0]["title"].is_string(),
            "{gated}"
        );

        let home = serde_json::json!({ "name": "Home", "kind": "home" });
        let (status, created) = call("POST", "/v1/areas", home).await;
        assert_eq!(status, 200, "{created}");
        let id = created["value"]["id"].as_str().expect("an id").to_owned();
        let floor = serde_json::json!({ "name": "Ground", "kind": "floor", "parent": id });
        let (status, created) = call("POST", "/v1/areas", floor).await;
        assert_eq!(status, 200, "{created}");
        assert_eq!(created["value"]["parentId"], id.as_str());

        let area = format!("/v1/areas/{id}");
        let rename = |name: &str| serde_json::json!({ "name": name });
        let planned = async |name: &str| {
            let (status, answer) =
                call("PATCH", &format!("{area}?dryRun=true"), rename(name)).await;
            assert_eq!((status, &answer["kind"]), (200, &"plan".into()), "{answer}");
            answer["plan"].clone()
        };
        let apply = async |plan: &Json| {
            let path = format!(
                "/v1/activities/{}",
                plan["planId"].as_str().expect("a plan id")
            );
            call("PATCH", &path, serde_json::json!({ "state": "completed" })).await
        };
        let named = async || {
            let answer = system.call("GET", &area, Some(&bearer), None).await;
            answer.expect("the daemon answers").1["name"].clone()
        };
        let plan = planned("House").await;
        assert_eq!(
            plan["changes"][0]["fields"],
            serde_json::json!([{ "field": "name", "before": "Home", "after": "House" }])
        );
        let (status, applied) = apply(&plan).await;
        assert_eq!(status, 200, "{applied}");
        assert_eq!(named().await, "House");

        let outdated = planned("Cabin").await;
        assert_eq!(call("PATCH", &area, rename("Flat")).await.0, 200);
        let (status, refused) = apply(&outdated).await;
        assert_eq!(status, 409, "{refused}");
        assert_eq!(named().await, "Flat");
    }

    type Socket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    #[derive(Debug)]
    enum Heard {
        Frame(Json),
        Closed(Option<u16>),
    }

    async fn hear(socket: &mut Socket) -> Heard {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            let message = tokio::time::timeout(TIMEOUT, socket.next())
                .await
                .expect("the watch is not silent");
            match message {
                Some(Ok(Message::Text(text))) => {
                    return Heard::Frame(serde_json::from_str(&text).expect("a JSON frame"));
                }
                Some(Ok(Message::Close(frame))) => {
                    return Heard::Closed(frame.map(|f| f.code.into()));
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Heard::Closed(None),
            }
        }
    }

    async fn hear_op(socket: &mut Socket, op: &str) -> Json {
        loop {
            match hear(socket).await {
                Heard::Frame(frame) if frame["op"] == op => return frame,
                Heard::Frame(_) => {}
                Heard::Closed(code) => panic!("closed with {code:?} before `{op}`"),
            }
        }
    }

    impl FreshSystem {
        async fn watch(&self, path: &str, bearer: &str) -> Socket {
            use tokio_tungstenite::tungstenite::client::IntoClientRequest;
            let url = format!("{}{path}?watch=true", self.url.replacen("http", "ws", 1));
            let mut request = url.into_client_request().expect("a watch url");
            let credential = format!("Bearer {bearer}").parse().expect("a header");
            request.headers_mut().insert("authorization", credential);
            let (socket, _) = tokio_tungstenite::connect_async(request)
                .await
                .expect("the watch opens");
            socket
        }

        async fn wrote(&self, method: &str, path: &str, bearer: &str, body: Json) -> Json {
            let sent = (!body.is_null()).then_some(body);
            let (status, answer) = self
                .call(method, path, Some(bearer), sent)
                .await
                .expect("the daemon answers");
            assert_eq!(status, 200, "{method} {path}: {answer}");
            answer["value"].clone()
        }

        async fn cookie_of_web_sign_in(&self) -> String {
            let body = serde_json::json!({
                "kind": "web", "username": "root", "password": PASSWORD,
            });
            let reply = net::http::shared()
                .request_str("POST", format!("{}/v1/sessions", self.url))
                .expect("http method")
                .json(body)
                .send_raw()
                .await
                .expect("the daemon answers");
            assert_eq!(reply.status, 200);
            let cookie = reply.headers.get("set-cookie").expect("a session cookie");
            cookie.split(';').next().unwrap_or_default().to_owned()
        }

        async fn accepts_cookie(&self, cookie: &str) -> bool {
            net::http::shared()
                .request_str("GET", format!("{}/v1/sessions/current", self.url))
                .expect("http method")
                .header("cookie", cookie)
                .send_raw()
                .await
                .is_ok_and(|reply| reply.status == 200)
        }
    }

    const UNWRITTEN_HERE: &[&str] = &[
        "accounts",
        "activities",
        "approvals",
        "certs",
        "ci-runners",
        "devices",
        "instances",
        "meshes",
        "mounts",
        "plugins",
        "releases",
        "routes",
        "secret-holders",
        "titles",
    ];

    fn watched_writes(own_id: &str) -> Vec<(&'static str, &'static str, String, Json)> {
        let create = |resource: &'static str, body: Json| {
            (resource, "POST", format!("/v1/{resource}"), body)
        };
        vec![
            create(
                "alerts",
                serde_json::json!({
                    "key": "test", "source": "test", "severity": "warning", "title": "Test",
                }),
            ),
            create(
                "areas",
                serde_json::json!({ "name": "Home", "kind": "home" }),
            ),
            create("automations", serde_json::json!({ "name": "lights" })),
            (
                "hardening-policies",
                "PUT",
                "/v1/hardening-policies".to_owned(),
                serde_json::json!({ "level": "fleet", "policy": {} }),
            ),
            create(
                "models",
                serde_json::json!({
                    "name": "local", "provider": "ollama", "endpoint": "http://127.0.0.1:1",
                }),
            ),
            create("networks", serde_json::json!({ "name": "lan" })),
            create("profiles", serde_json::json!({ "name": "work" })),
            create(
                "rules",
                serde_json::json!({
                    "name": "web",
                    "kind": "allow",
                    "from": { "kind": "internet" },
                    "to": { "kind": "internet" },
                }),
            ),
            create(
                "secrets",
                serde_json::json!({ "name": "test.key", "value": "s" }),
            ),
            create(
                "shares",
                serde_json::json!({ "name": "media", "backend": "nas:/media", "fstype": "cifs" }),
            ),
            (
                "systems",
                "PATCH",
                format!("/v1/systems/{own_id}"),
                serde_json::json!({ "mdns": true }),
            ),
            create("users", serde_json::json!({ "role": "admin" })),
        ]
    }

    fn watched_and_written(spec: &Json) -> std::collections::BTreeSet<String> {
        let paths = spec["paths"].as_object().expect("paths");
        let writes = |path: &str| {
            paths
                .get(path)
                .and_then(Json::as_object)
                .is_some_and(|ops| {
                    ops.iter()
                        .any(|(method, op)| method != "get" && op["operationId"] != Json::Null)
                })
        };
        paths
            .iter()
            .filter(|(path, ops)| {
                !path.contains(ID_IN_PATH) && ops["get"]["x-orca-watch"] == true && writes(path)
            })
            .filter_map(|(path, _)| path.strip_prefix("/v1/").map(str::to_owned))
            .collect()
    }

    #[tokio::test]
    async fn every_write_is_announced_to_a_watcher() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let bearer = system.sign_in("root").await;
        system.prove_every_factor(&bearer).await;
        let own = system.listed("/v1/systems", &bearer).await[0]["id"]
            .as_str()
            .expect("a system has an id")
            .to_owned();
        let (_, spec) = system
            .call("GET", "/v1/openapi.json", Some(&bearer), None)
            .await
            .expect("the daemon answers");
        let writes = watched_writes(&own);
        let covered: std::collections::BTreeSet<String> = writes
            .iter()
            .map(|(resource, ..)| *resource)
            .chain(UNWRITTEN_HERE.iter().copied())
            .map(str::to_owned)
            .collect();
        let unknown: Vec<_> = watched_and_written(&spec)
            .difference(&covered)
            .cloned()
            .collect();
        assert!(unknown.is_empty(), "no watched write for {unknown:?}");

        for (resource, method, path, body) in writes {
            let mut socket = system.watch(&format!("/v1/{resource}"), &bearer).await;
            hear_op(&mut socket, "ready").await;
            let written = system.wrote(method, &path, &bearer, body).await;
            let frame = hear_op(&mut socket, "upsert").await;
            assert_eq!(frame["id"], frame["value"]["id"], "{resource}: {frame}");
            assert_eq!(frame["id"], written["id"], "{resource}: {frame}");
        }
    }

    #[tokio::test]
    async fn one_item_is_watched_until_it_is_deleted() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let bearer = system.sign_in("root").await;
        let raise = serde_json::json!({
            "key": "a", "source": "test", "severity": "warning", "title": "A",
        });
        let alert = system.wrote("POST", "/v1/alerts", &bearer, raise).await;
        let alert = format!("/v1/alerts/{}", alert["id"].as_str().expect("an id"));
        let mut socket = system.watch(&alert, &bearer).await;
        assert_eq!(hear_op(&mut socket, "ready").await["cursor"], 2);
        let dismiss = serde_json::json!({ "state": "dismissed" });
        system.wrote("PATCH", &alert, &bearer, dismiss).await;
        let frame = hear_op(&mut socket, "upsert").await;
        assert_eq!(frame["value"]["state"], "dismissed");

        let draft = serde_json::json!({ "name": "work" });
        let profile = system.wrote("POST", "/v1/profiles", &bearer, draft).await;
        let id = profile["id"].as_str().expect("an id").to_owned();
        let profile = format!("/v1/profiles/{id}");
        let mut socket = system.watch(&profile, &bearer).await;
        hear_op(&mut socket, "ready").await;
        system.wrote("DELETE", &profile, &bearer, Json::Null).await;
        let frame = hear_op(&mut socket, "delete").await;
        assert_eq!(frame["id"], id.as_str());
        assert!(frame["value"].is_null(), "{frame}");
    }

    #[tokio::test]
    async fn a_watch_without_a_valid_session_closes_as_signed_out() {
        let signed_out = Some(tool_registry::resource::SESSION_ENDED);
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let mut refused = system.watch("/v1/alerts", "not-a-session").await;
        let heard = hear(&mut refused).await;
        assert!(
            matches!(heard, Heard::Closed(code) if code == signed_out),
            "{heard:?}"
        );

        let bearer = system.sign_in("root").await;
        let mut ended = system.watch("/v1/alerts", &bearer).await;
        hear_op(&mut ended, "ready").await;
        let (status, body) = system
            .call("DELETE", "/v1/sessions/current", Some(&bearer), None)
            .await
            .expect("the daemon answers");
        assert_eq!(status, 200, "{body}");
        let heard = hear(&mut ended).await;
        assert!(
            matches!(heard, Heard::Closed(code) if code == signed_out),
            "{heard:?}"
        );
    }

    #[tokio::test]
    async fn web_sign_ins_leave_each_other_and_the_cli_signed_in() {
        let system = FreshSystem::start().await;
        let (status, body) = system.bootstrap(&system.token(), "root").await;
        assert_eq!(status, 200, "{body}");
        let file = system.state().join("session");
        assert!(!file.exists(), "a web session was written for the CLI");
        let host = serde_json::json!({ "kind": "host", "username": "root", "password": PASSWORD });
        let (status, body) = system
            .call("POST", "/v1/sessions", None, Some(host))
            .await
            .expect("the daemon answers");
        assert_eq!(status, 200, "{body}");
        let cli = std::fs::read_to_string(&file).expect("the CLI session");
        let first = system.cookie_of_web_sign_in().await;
        let second = system.cookie_of_web_sign_in().await;
        assert!(system.accepts_cookie(&first).await);
        assert!(system.accepts_cookie(&second).await);
        assert_eq!(
            std::fs::read_to_string(&file).expect("the CLI session"),
            cli
        );
        assert!(
            system
                .accepts_cookie(&format!("orca_session={}", cli.trim()))
                .await
        );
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
