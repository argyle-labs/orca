#![expect(
    clippy::disallowed_types,
    reason = "MCP JSON-RPC envelopes and tool args/results are free-form JSON"
)]
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct Launch {
    pub home: Option<String>,
    pub path: Option<std::ffi::OsString>,
}

impl Launch {
    #[must_use]
    pub fn from_env(env: &contract::config::OrcaEnv) -> Self {
        Self {
            home: env
                .home
                .as_deref()
                .and_then(std::path::Path::to_str)
                .map(str::to_owned),
            path: env.path.clone(),
        }
    }
}

fn augmented_path(launch: &Launch) -> String {
    let current = launch
        .path
        .as_deref()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    let home = launch.home.as_deref().unwrap_or_default();

    let mut extra: Vec<String> = vec![
        format!("{home}/.local/bin"),
        format!("{home}/.volta/bin"),
        format!("{home}/.fnm/current/bin"),
        "/opt/homebrew/bin".to_owned(),
        "/opt/homebrew/sbin".to_owned(),
        "/usr/local/bin".to_owned(),
    ];

    let nvm_versions = format!("{home}/.nvm/versions/node");
    if let Ok(entries) = std::fs::read_dir(&nvm_versions) {
        for entry in entries.flatten() {
            let bin = entry.path().join("bin");
            if bin.is_dir() {
                extra.push(bin.to_string_lossy().into_owned());
            }
        }
    }

    let mut parts: Vec<&str> = current.split(':').filter(|s| !s.is_empty()).collect();
    for dir in extra.iter().rev() {
        if !parts.contains(&dir.as_str()) {
            parts.insert(0, dir);
        }
    }
    parts.join(":")
}

fn resolve_command(command: &str, launch: &Launch) -> String {
    if command.starts_with('/') {
        return command.to_owned();
    }
    if let Some(resolved) = utils::path::which_in(command, launch.path.as_deref())
        && std::path::Path::new(&resolved).exists()
    {
        return resolved;
    }
    let mut candidates: Vec<String> = vec![
        format!("/opt/homebrew/bin/{command}"),
        format!("/usr/local/bin/{command}"),
        format!("/usr/bin/{command}"),
        format!("/bin/{command}"),
    ];
    if let Some(home) = &launch.home {
        let nvm_default = format!("{home}/.nvm/alias/default");
        if let Ok(ver) = std::fs::read_to_string(&nvm_default) {
            let ver = ver.trim().to_owned();
            candidates.push(format!("{home}/.nvm/versions/node/{ver}/bin/{command}"));
            if !ver.starts_with('v') {
                candidates.push(format!("{home}/.nvm/versions/node/v{ver}/bin/{command}"));
            }
        }
        candidates.push(format!("{home}/.local/bin/{command}"));
        candidates.push(format!("{home}/.volta/bin/{command}"));
        candidates.push(format!("{home}/.fnm/current/bin/{command}"));
    }
    for path in &candidates {
        if std::path::Path::new(path).exists() {
            return path.clone();
        }
    }
    tracing::warn!(
        "could not resolve '{command}' to an absolute path; using as-is (may fail in daemon mode)"
    );
    command.to_owned()
}

use anyhow::{Context, Result};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_debug)]
pub struct McpServerConfig {
    pub command: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    pub token: Option<String>,
    #[serde(default)]
    pub fallback_urls: Vec<String>,
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerConfig")
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("fallback_urls", &self.fallback_urls)
            .finish()
    }
}

#[derive(Debug)]
enum Transport {
    Stdio {
        stdin: Mutex<ChildStdin>,
        stdout: Mutex<BufReader<ChildStdout>>,
        _child: Box<Child>,
    },
    Sse {
        base_url: String,
        http: SseHttp,
    },
}

const SSE_HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(1);

#[derive(Debug)]
struct SseHttp {
    client: net::http::Client,
    token: Option<String>,
    open_timeout: std::time::Duration,
}

impl SseHttp {
    fn prepare(&self, req: net::http::RequestBuilder) -> net::http::RequestBuilder {
        let req = req.follow_redirects(false).timeout(SSE_HTTP_TIMEOUT);
        match &self.token {
            Some(t) => req.bearer(t),
            None => req,
        }
    }

    fn get(&self, url: impl Into<String>) -> net::http::RequestBuilder {
        self.prepare(self.client.get(url))
    }

    fn post(&self, url: impl Into<String>) -> net::http::RequestBuilder {
        self.prepare(self.client.post(url))
    }

    async fn open_sse(&self, base_url: &str) -> Result<net::http::StreamResponse> {
        let req = self
            .get(utils::url::join(base_url, "sse"))
            .header("Accept", "text/event-stream");
        match tokio::time::timeout(self.open_timeout, req.send_stream()).await {
            Ok(r) => Ok(r?),
            Err(_) => anyhow::bail!("SSE open timed out"),
        }
    }
}

#[derive(Debug)]
pub struct McpClient {
    transport: Transport,
    request_lock: Mutex<()>,
    next_id: Mutex<u64>,
    pub tools: Vec<McpTool>,
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: wire::json_schema::JsonSchemaNode,
}

impl McpClient {
    pub async fn connect(cfg: &McpServerConfig, launch: &Launch) -> Result<Self> {
        if cfg.command.starts_with("http://") || cfg.command.starts_with("https://") {
            let all_urls = std::iter::once(cfg.command.as_str())
                .chain(cfg.fallback_urls.iter().map(String::as_str));
            let mut last_err = anyhow::anyhow!("no URLs configured");
            for url in all_urls {
                let mut candidate = cfg.clone();
                candidate.command = url.to_owned();
                candidate.fallback_urls = vec![];
                match Self::connect_sse(&candidate).await {
                    Ok(client) => return Ok(client),
                    Err(e) => {
                        tracing::debug!("MCP SSE failed for {url}: {e}");
                        last_err = e;
                    }
                }
            }
            Err(last_err)
        } else {
            Self::connect_stdio(cfg, launch).await
        }
    }

    async fn connect_stdio(cfg: &McpServerConfig, launch: &Launch) -> Result<Self> {
        let resolved = resolve_command(&cfg.command, launch);
        let mut cmd = tokio::process::Command::from(utils::command::new(&resolved));
        cmd.args(&cfg.args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);

        cmd.env("PATH", augmented_path(launch));

        for (k, v) in contract::subprocess_env::collect() {
            cmd.env(k, v);
        }
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .context("MCP child process missing stdin pipe")?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .context("MCP child process missing stdout pipe")?,
        );

        let mut client = Self {
            transport: Transport::Stdio {
                stdin: Mutex::new(stdin),
                stdout: Mutex::new(stdout),
                _child: Box::new(child),
            },
            request_lock: Mutex::new(()),
            next_id: Mutex::new(0),
            tools: vec![],
        };

        client.handshake().await?;
        Ok(client)
    }

    async fn connect_sse(cfg: &McpServerConfig) -> Result<Self> {
        let base_url = cfg.command.trim_end_matches('/').to_owned();

        let http = SseHttp {
            client: net::http::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(2))
                .build(),
            token: cfg.token.clone().filter(|t| !t.is_empty()),
            open_timeout: SSE_HTTP_TIMEOUT,
        };

        let health = http
            .get(utils::url::join(&base_url, "health"))
            .send_raw()
            .await?;
        if !(200..300).contains(&health.status) {
            anyhow::bail!("SSE server health check failed: HTTP {}", health.status);
        }

        let mut client = Self {
            transport: Transport::Sse { base_url, http },
            request_lock: Mutex::new(()),
            next_id: Mutex::new(0),
            tools: vec![],
        };

        client.handshake().await?;
        Ok(client)
    }

    async fn handshake(&mut self) -> Result<()> {
        let init_resp = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "orca", "version": "1.0" }
                }),
            )
            .await?;
        drop(init_resp);

        self.notify("notifications/initialized", json!({})).await?;

        let tools_resp = self.request("tools/list", json!({})).await?;
        let tools: Vec<McpTool> = tools_resp
            .get("result")
            .and_then(|r| r.get("tools"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|t| {
                let text = |key: &str| t.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
                McpTool {
                    name: text("name"),
                    description: text("description"),
                    input_schema: t
                        .get("inputSchema")
                        .cloned()
                        .and_then(|s| serde_json::from_value(s).ok())
                        .unwrap_or_default(),
                }
            })
            .collect();
        self.tools = tools;
        Ok(())
    }

    async fn next_id(&self) -> u64 {
        let mut id = self.next_id.lock().await;
        let current = *id;
        *id += 1;
        current
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.request_timeout(method, params, 30).await
    }

    async fn request_timeout(
        &self,
        method: &str,
        params: Value,
        timeout_secs: u64,
    ) -> Result<Value> {
        let id = self.next_id().await;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });

        let _guard = self.request_lock.lock().await;
        let timeout = std::time::Duration::from_secs(timeout_secs);

        match &self.transport {
            Transport::Stdio { stdin, stdout, .. } => {
                let line = serde_json::to_string(&msg)? + "\n";
                wire::framing::write_flush_locked(stdin, line.as_bytes()).await?;
                tokio::time::timeout(timeout, read_stdio_response(stdout, id))
                    .await
                    .map_err(|_| anyhow::anyhow!("MCP server timed out"))?
            }
            Transport::Sse { base_url, http } => {
                let sse_resp = http.open_sse(base_url).await?;
                if !sse_resp.is_success() {
                    anyhow::bail!("SSE open failed: HTTP {}", sse_resp.status());
                }
                let mut stream = Box::pin(sse_resp.bytes_stream());
                let session_post = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    read_sse_endpoint(&mut stream),
                )
                .await
                .map_err(|_| anyhow::anyhow!("SSE endpoint event timed out"))??;
                http.post(session_url(base_url, session_post))
                    .json(&msg)
                    .send_raw()
                    .await?;
                tokio::time::timeout(timeout, read_sse_response(&mut stream, id))
                    .await
                    .map_err(|_| anyhow::anyhow!("MCP SSE request timed out"))?
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });

        match &self.transport {
            Transport::Stdio { stdin, .. } => {
                let line = serde_json::to_string(&msg)? + "\n";
                wire::framing::write_flush_locked(stdin, line.as_bytes()).await?;
            }
            Transport::Sse { base_url, http } => {
                if let Ok(sse_resp) = http.open_sse(base_url).await
                    && sse_resp.is_success()
                {
                    let mut stream = Box::pin(sse_resp.bytes_stream());
                    let endpoint = tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        read_sse_endpoint(&mut stream),
                    )
                    .await;
                    if let Ok(Ok(session_post)) = endpoint
                        && !session_post.is_empty()
                    {
                        let sent = http
                            .post(session_url(base_url, session_post))
                            .json(&msg)
                            .send_raw()
                            .await;
                        drop(sent);
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        correlation_id: &str,
    ) -> Result<Value> {
        tracing::trace!(
            correlation_id = %correlation_id,
            tool = %name,
            arguments = %arguments,
            "→ mcp call"
        );

        let resp = self
            .request_timeout(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
                300,
            )
            .await?;

        if let Some(err) = resp.get("error") {
            tracing::trace!(
                correlation_id = %correlation_id,
                tool = %name,
                error = %err,
                "← mcp error"
            );
            anyhow::bail!("MCP error: {err}");
        }

        let result = resp.get("result").cloned().unwrap_or(Value::Null);
        tracing::trace!(
            correlation_id = %correlation_id,
            tool = %name,
            result = %result,
            "← mcp result"
        );

        Ok(result)
    }
}

fn session_url(base_url: &str, session_post: String) -> String {
    if session_post.starts_with("http") {
        session_post
    } else {
        format!("{base_url}{session_post}")
    }
}

fn is_response_to(resp: &Value, id: u64) -> bool {
    resp.get("id").and_then(Value::as_u64) == Some(id)
}

async fn read_stdio_response(stdout: &Mutex<BufReader<ChildStdout>>, id: u64) -> Result<Value> {
    loop {
        let mut buf = String::new();
        let n = stdout.lock().await.read_line(&mut buf).await?;
        if n == 0 {
            anyhow::bail!("MCP server closed");
        }
        let line = buf.trim();
        if line.is_empty() {
            continue;
        }
        let resp: Value = serde_json::from_str(line)?;
        if is_response_to(&resp, id) {
            return Ok(resp);
        }
    }
}

fn sse_data_lines(buf: &str) -> impl Iterator<Item = &str> {
    buf.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(str::trim)
}

async fn read_sse_endpoint<S, B, E>(stream: &mut S) -> Result<String>
where
    S: futures_util::Stream<Item = std::result::Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
{
    let mut buf = String::new();
    while let Some(Ok(chunk)) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(chunk.as_ref()));
        if let Some(data) = sse_data_lines(&buf).next() {
            return Ok(data.to_owned());
        }
    }
    anyhow::bail!("SSE closed before endpoint event")
}

async fn read_sse_response<S, B, E>(stream: &mut S, id: u64) -> Result<Value>
where
    S: futures_util::Stream<Item = std::result::Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
{
    let mut buf = String::new();
    while let Some(Ok(chunk)) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(chunk.as_ref()));
        for data in sse_data_lines(&buf).filter(|d| !d.is_empty()) {
            let resp: Value = serde_json::from_str(data)?;
            if is_response_to(&resp, id) {
                return Ok(resp);
            }
        }
    }
    anyhow::bail!("SSE stream closed before response")
}

fn universal_tool_name(name: &str, prefix: &str, inverse: &HashMap<String, String>) -> String {
    inverse.get(name).map_or_else(
        || name.strip_prefix(prefix).unwrap_or(name).to_owned(),
        Clone::clone,
    )
}

#[derive(Debug, Clone)]
pub struct PluginMcp {
    pub id: String,
    pub command_map: HashMap<String, String>,
    pub server: Option<McpServerConfig>,
}

pub trait McpRegistry: Send + Sync + std::fmt::Debug {
    fn servers(&self) -> Vec<(String, McpServerConfig)>;
    fn enabled_plugins(&self) -> Vec<PluginMcp>;
}

#[derive(Debug, Clone, Default)]
pub struct PluginMcpManifest {
    pub urls: Vec<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub token_env: Option<String>,
}

impl McpServerConfig {
    #[must_use]
    pub fn from_plugin_manifest(
        manifest: PluginMcpManifest,
        creds: impl IntoIterator<Item = (String, String)>,
    ) -> Option<Self> {
        let PluginMcpManifest {
            urls,
            command,
            args,
            mut env,
            token_env,
        } = manifest;
        let mut urls = urls.into_iter();
        let (command, fallback_urls) = match urls.next() {
            Some(primary) => (primary, urls.collect()),
            None => (command?, vec![]),
        };
        let mut token = None;
        for (key, value) in creds {
            if token_env.as_deref() == Some(key.as_str()) {
                token = Some(value.clone());
            }
            env.insert(key, value);
        }
        Some(Self {
            command,
            args,
            env,
            token,
            fallback_urls,
        })
    }
}

#[cfg(feature = "db")]
#[derive(Debug)]
struct DbRegistry {
    db_path: std::path::PathBuf,
}

#[cfg(feature = "db")]
impl McpRegistry for DbRegistry {
    fn servers(&self) -> Vec<(String, McpServerConfig)> {
        db::open(&self.db_path)
            .ok()
            .and_then(|conn| crate::servers::list(&conn).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|row| {
                (
                    row.name,
                    McpServerConfig {
                        command: row.command,
                        args: row.args,
                        env: row.env,
                        token: None,
                        fallback_urls: vec![],
                    },
                )
            })
            .collect()
    }

    fn enabled_plugins(&self) -> Vec<PluginMcp> {
        let Ok(conn) = db::open(&self.db_path) else {
            return vec![];
        };
        db::plugins::list(&conn)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.enabled)
            .map(|p| {
                let server = db::plugin_manifest::parse_path(&p.manifest_path)
                    .ok()
                    .and_then(|(manifest, _)| manifest.plugin.mcp)
                    .and_then(|mcp| {
                        let manifest = PluginMcpManifest {
                            urls: mcp.urls(),
                            command: mcp.command_nonempty().map(str::to_owned),
                            args: mcp.args,
                            env: mcp.env,
                            token_env: mcp.token_env,
                        };
                        let creds = secrets::plugin_credentials::values(&conn, &p.id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|c| (c.key, c.value.expose_secret().clone()));
                        McpServerConfig::from_plugin_manifest(manifest, creds)
                    });
                PluginMcp {
                    id: p.id,
                    command_map: p.command_map,
                    server,
                }
            })
            .collect()
    }
}

const DEFAULT_FEDERATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug)]
pub struct McpPool {
    clients: Mutex<HashMap<String, Arc<McpClient>>>,
    registry: Option<Arc<dyn McpRegistry>>,
    launch: Launch,
    fed_timeout: std::time::Duration,
}

impl McpPool {
    #[must_use]
    pub fn new(env: &contract::config::OrcaEnv) -> Self {
        Self {
            clients: Mutex::new(HashMap::new()),
            registry: None,
            launch: Launch::from_env(env),
            fed_timeout: DEFAULT_FEDERATION_TIMEOUT,
        }
    }

    #[cfg(feature = "db")]
    #[must_use]
    pub fn new_with_db(db_path: std::path::PathBuf, env: &contract::config::OrcaEnv) -> Self {
        Self::new(env).with_registry(Arc::new(DbRegistry { db_path }))
    }

    #[must_use]
    pub fn with_registry(mut self, registry: Arc<dyn McpRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    #[must_use]
    pub fn with_home(mut self, home: &std::path::Path) -> Self {
        self.launch.home = Some(home.to_string_lossy().into_owned());
        self
    }

    #[must_use]
    pub const fn with_fed_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.fed_timeout = timeout;
        self
    }

    pub fn read_configs(&self) -> HashMap<String, McpServerConfig> {
        self.configs_from(&self.enabled_plugins())
    }

    fn enabled_plugins(&self) -> Vec<PluginMcp> {
        self.registry
            .as_ref()
            .map(|registry| registry.enabled_plugins())
            .unwrap_or_default()
    }

    fn configs_from(&self, plugins: &[PluginMcp]) -> HashMap<String, McpServerConfig> {
        let mut configs = Self::claude_configs_in(self.launch.home.as_deref().unwrap_or_default());
        if let Some(registry) = &self.registry {
            configs.extend(registry.servers());
        }
        for plugin in plugins {
            if let Some(server) = &plugin.server {
                configs
                    .entry(plugin.id.clone())
                    .or_insert_with(|| server.clone());
            }
        }
        configs
    }

    fn claude_configs_in(home: &str) -> HashMap<String, McpServerConfig> {
        let path = format!("{home}/.claude.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return HashMap::new();
        };
        let Ok(json): Result<Value, _> = serde_json::from_str(&raw) else {
            return HashMap::new();
        };
        let Some(servers) = json.get("mcpServers").and_then(Value::as_object) else {
            return HashMap::new();
        };
        servers
            .iter()
            .filter_map(|(k, v)| {
                let command = v.get("command")?.as_str()?.to_owned();
                let args = v
                    .get("args")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|a| a.as_str().map(ToOwned::to_owned))
                    .collect();
                let env = v
                    .get("env")
                    .and_then(Value::as_object)
                    .map(|m| {
                        m.iter()
                            .filter_map(|(ek, ev)| ev.as_str().map(|s| (ek.clone(), s.to_owned())))
                            .collect()
                    })
                    .unwrap_or_default();
                Some((
                    k.clone(),
                    McpServerConfig {
                        command,
                        args,
                        env,
                        token: None,
                        fallback_urls: vec![],
                    },
                ))
            })
            .collect()
    }

    pub async fn get_or_connect(&self, server_name: &str) -> Result<Arc<McpClient>> {
        let mut clients = self.clients.lock().await;
        if let Some(c) = clients.get(server_name) {
            return Ok(Arc::clone(c));
        }
        let configs = self.read_configs();
        let cfg = configs
            .get(server_name)
            .ok_or_else(|| anyhow::anyhow!("unknown MCP server: {server_name}"))?;
        let client = Arc::new(McpClient::connect(cfg, &self.launch).await?);
        clients.insert(server_name.to_owned(), Arc::clone(&client));
        drop(clients);
        Ok(client)
    }

    pub async fn evict(&self, server_name: &str) {
        self.clients.lock().await.remove(server_name);
    }

    pub async fn all_tools(&self) -> Vec<Value> {
        let configs = self.read_configs();
        let mut result = Vec::new();
        for server_name in configs.keys() {
            if let Ok(client) = self.get_or_connect(server_name).await {
                for tool in &client.tools {
                    result.push(json!({
                        "server": server_name,
                        "name": tool.name,
                        "description": tool.description,
                        "inputSchema": tool.input_schema,
                    }));
                }
            }
        }
        result
    }

    pub async fn all_tools_filtered(&self, skip: &[&str]) -> Vec<Value> {
        struct PluginMeta {
            prefix: String,
            inverse: HashMap<String, String>,
        }

        let plugins = self.enabled_plugins();
        let configs = self.configs_from(&plugins);
        let plugin_meta: HashMap<String, PluginMeta> = plugins
            .into_iter()
            .map(|p| {
                let prefix = format!("{}_", p.id);
                let inverse = p.command_map.into_iter().map(|(u, t)| (t, u)).collect();
                (p.id, PluginMeta { prefix, inverse })
            })
            .collect();

        let attempts = configs
            .keys()
            .filter(|n| !skip.contains(&n.as_str()))
            .cloned()
            .map(|name| async move {
                match tokio::time::timeout(self.fed_timeout, self.get_or_connect(&name)).await {
                    Ok(Ok(client)) => Some((name, client)),
                    _ => None,
                }
            });
        let connected: Vec<(String, Arc<McpClient>)> = futures_util::future::join_all(attempts)
            .await
            .into_iter()
            .flatten()
            .collect();

        let mut result = Vec::new();
        for (server_name, client) in &connected {
            let meta = plugin_meta.get(server_name.as_str());
            for tool in &client.tools {
                let universal = meta.map_or_else(
                    || tool.name.clone(),
                    |m| universal_tool_name(&tool.name, &m.prefix, &m.inverse),
                );
                let mut entry = json!({
                    "server": server_name,
                    "name": universal,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                });
                if universal != tool.name
                    && let Some(obj) = entry.as_object_mut()
                {
                    obj.insert("alias".to_owned(), Value::String(tool.name.clone()));
                }
                result.push(entry);
            }
        }
        result
    }

    pub async fn find_ctx7_server(&self) -> Option<String> {
        let configs = self.read_configs();
        for server_name in configs.keys() {
            if let Ok(client) = self.get_or_connect(server_name).await
                && client.tools.iter().any(|t| t.name == "resolve-library-id")
            {
                return Some(server_name.clone());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_command_absolute_path_returned_unchanged() {
        assert_eq!(
            resolve_command("/usr/bin/env", &Launch::default()),
            "/usr/bin/env"
        );
        assert_eq!(
            resolve_command("/bin/bash", &Launch::default()),
            "/bin/bash"
        );
    }

    #[test]
    fn resolve_command_known_binary_returns_nonempty() {
        let resolved = resolve_command("bash", &Launch::default());
        assert!(
            !resolved.is_empty(),
            "resolve_command('bash') should return non-empty"
        );
        assert!(
            resolved == "bash" || resolved.starts_with('/'),
            "got: {resolved}"
        );
    }

    #[test]
    fn resolve_command_unknown_returns_input_unchanged() {
        let result = resolve_command("zzz_no_such_binary_xyz_999", &Launch::default());
        assert_eq!(result, "zzz_no_such_binary_xyz_999");
    }

    #[test]
    fn augmented_path_contains_homebrew_bin() {
        let path = augmented_path(&Launch::default());
        assert!(
            path.contains("/opt/homebrew/bin")
                || path.contains("/usr/local/bin")
                || path.contains("/usr/bin"),
            "augmented_path missing expected dirs: {path}",
        );
    }

    #[test]
    fn augmented_path_has_no_empty_segments() {
        let path = augmented_path(&Launch::default());
        for segment in path.split(':') {
            assert!(!segment.is_empty(), "empty segment in PATH: {path}");
        }
    }

    #[test]
    fn augmented_path_does_not_add_duplicate_extra_dirs() {
        let path = augmented_path(&Launch::default());
        let mut seen = std::collections::HashSet::new();
        for candidate in ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"] {
            if path.contains(candidate) {
                assert!(
                    seen.insert(candidate),
                    "extra dir appears more than once: {candidate}"
                );
            }
        }
    }

    #[cfg(unix)]
    fn pid_is_gone(pid: u32) -> bool {
        !utils::command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_stdio_client_kills_child() {
        let mut cmd = tokio::process::Command::from(utils::command::new("cat"));
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn().expect("spawn cat");
        let pid = child.id().expect("child pid");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));

        let client = McpClient {
            transport: Transport::Stdio {
                stdin: Mutex::new(stdin),
                stdout: Mutex::new(stdout),
                _child: Box::new(child),
            },
            request_lock: Mutex::new(()),
            next_id: Mutex::new(0),
            tools: vec![],
        };

        assert!(!pid_is_gone(pid), "precondition: child live before drop");
        drop(client);

        for _ in 0..100 {
            if pid_is_gone(pid) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("child pid {pid} still alive after client drop");
    }

    #[test]
    fn server_config_deserializes_with_defaults() {
        let cfg: McpServerConfig = serde_json::from_value(json!({
            "command": "node",
            "args": ["server.js", "--flag"],
        }))
        .expect("deserialize minimal config");

        assert_eq!(cfg.command, "node");
        assert_eq!(cfg.args, vec!["server.js", "--flag"]);
        assert!(cfg.env.is_empty(), "env should default empty");
        assert!(cfg.token.is_none(), "token should default None");
        assert!(
            cfg.fallback_urls.is_empty(),
            "fallback_urls should default empty"
        );
    }

    #[test]
    fn server_config_deserializes_full() {
        let cfg: McpServerConfig = serde_json::from_value(json!({
            "command": "https://mcp.example.com",
            "args": [],
            "env": { "API_KEY": "abc" },
            "token": "secret-token",
            "fallback_urls": ["https://backup.example.com"],
        }))
        .expect("deserialize full config");

        assert_eq!(cfg.command, "https://mcp.example.com");
        assert_eq!(cfg.env.get("API_KEY").map(String::as_str), Some("abc"));
        assert_eq!(cfg.token.as_deref(), Some("secret-token"));
        assert_eq!(cfg.fallback_urls, vec!["https://backup.example.com"]);
    }

    #[test]
    fn mcp_tool_round_trips_with_input_schema_rename() {
        let tool = McpTool {
            name: "echo".to_owned(),
            description: "echoes input".to_owned(),
            input_schema: serde_json::from_value(json!({
                "type": "object",
                "properties": { "msg": { "type": "string" } }
            }))
            .expect("schema node"),
        };

        let v = serde_json::to_value(&tool).expect("serialize tool");
        assert!(
            v.get("inputSchema").is_some(),
            "expected camelCase `inputSchema` key, got: {v}"
        );
        assert!(
            v.get("input_schema").is_none(),
            "snake_case key must not leak"
        );
        assert_eq!(v["name"], "echo");

        let back: McpTool = serde_json::from_value(v).expect("deserialize tool");
        assert_eq!(back.name, "echo");
        assert_eq!(back.description, "echoes input");
    }

    #[tokio::test]
    async fn pool_new_is_empty_and_evict_is_noop() {
        let pool = McpPool::new(&contract::config::OrcaEnv::default());
        pool.evict("does-not-exist").await;
    }

    #[tokio::test]
    async fn pool_get_or_connect_unknown_server_errors() {
        let pool = McpPool::new_with_db(
            std::path::PathBuf::from("/nonexistent/orca-test-db-xyz/orca.db"),
            &contract::config::OrcaEnv::default(),
        );
        let Err(err) = pool
            .get_or_connect("zzz-server-that-cannot-exist-999")
            .await
        else {
            panic!("unknown server should error")
        };
        assert!(
            err.to_string().contains("unknown MCP server"),
            "unexpected error: {err}"
        );
    }

    #[cfg(unix)]
    fn write_fake_server() -> std::path::PathBuf {
        let script = r#"
import sys, json
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if mid is None:
        # notification — no response expected
        continue
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": "2024-11-05", "capabilities": {},
            "serverInfo": {"name": "fake", "version": "1.0"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [
            {"name": "echo", "description": "echo tool",
             "inputSchema": {"type": "object",
                             "properties": {"msg": {"type": "string"}}}},
            {"name": "resolve-library-id", "description": "ctx7 probe",
             "inputSchema": {"type": "object"}}
        ]}})
    elif method == "tools/call":
        params = msg.get("params", {})
        name = params.get("name")
        args = params.get("arguments", {})
        if name == "boom":
            send({"jsonrpc": "2.0", "id": mid,
                  "error": {"code": -32000, "message": "boom failed"}})
        else:
            send({"jsonrpc": "2.0", "id": mid,
                  "result": {"content": [{"type": "text",
                                          "text": json.dumps(args)}]}})
    else:
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
"#;
        let mut path = std::env::temp_dir();
        let unique = format!(
            "orca-fake-mcp-{}-{}.py",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        path.push(unique);
        std::fs::write(&path, script).expect("write fake server script");
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_connect_handshake_and_call_tool() {
        let script = write_fake_server();
        let cfg = McpServerConfig {
            command: "python3".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
            env: HashMap::new(),
            token: None,
            fallback_urls: vec![],
        };

        let client = McpClient::connect(&cfg, &Launch::default())
            .await
            .expect("connect to fake MCP");

        assert_eq!(client.tools.len(), 2, "expected two tools");
        assert!(client.tools.iter().any(|t| t.name == "echo"));
        assert!(
            client.tools.iter().any(|t| t.name == "resolve-library-id"),
            "ctx7 probe tool missing"
        );
        let echo = client
            .tools
            .iter()
            .find(|t| t.name == "echo")
            .expect("echo tool");
        assert_eq!(echo.description, "echo tool");

        let result = client
            .call_tool("echo", json!({ "msg": "hi there" }), "corr-1")
            .await
            .expect("echo call should succeed");
        let text = result["content"][0]["text"].as_str().expect("text content");
        let echoed: Value = serde_json::from_str(text).expect("parse echoed args");
        assert_eq!(echoed["msg"], "hi there");

        let result2 = client
            .call_tool("echo", json!({ "msg": "again" }), "corr-2")
            .await
            .expect("second echo call");
        let text2 = result2["content"][0]["text"].as_str().expect("text");
        let echoed2: Value = serde_json::from_str(text2).expect("parse");
        assert_eq!(echoed2["msg"], "again");

        let err = client
            .call_tool("boom", json!({}), "corr-3")
            .await
            .expect_err("boom must error");
        assert!(
            err.to_string().contains("MCP error"),
            "unexpected error text: {err}"
        );

        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn next_id_is_monotonic() {
        let script = write_fake_server();
        let cfg = McpServerConfig {
            command: "python3".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
            env: HashMap::new(),
            token: None,
            fallback_urls: vec![],
        };
        let client = McpClient::connect(&cfg, &Launch::default())
            .await
            .expect("connect");

        let a = client.next_id().await;
        let b = client.next_id().await;
        let c = client.next_id().await;
        assert_eq!(b, a + 1);
        assert_eq!(c, b + 1);

        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn connect_falls_through_stdio_for_non_url_command() {
        let script = write_fake_server();
        let cfg = McpServerConfig {
            command: "python3".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
            env: std::iter::once(("ORCA_TEST_ENV".to_owned(), "1".to_owned())).collect(),
            token: None,
            fallback_urls: vec![],
        };
        let client = McpClient::connect(&cfg, &Launch::default())
            .await
            .expect("connect stdio");
        assert!(!client.tools.is_empty());
        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    fn write_script(body: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut path = std::env::temp_dir();
        let unique = format!(
            "orca-fake-mcp-{}-{}-{}.py",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            SEQ.fetch_add(1, Ordering::Relaxed),
        );
        path.push(unique);
        std::fs::write(&path, body).expect("write script");
        path
    }

    #[cfg(unix)]
    fn write_tools_server(tools_list_result: &str) -> std::path::PathBuf {
        let head = r#"
import sys, json
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if mid is None:
        continue
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":"2024-11-05","capabilities":{}}})
    elif method == "tools/list":
        send({"jsonrpc":"2.0","id":mid,"result":"#;
        let tail = r#"})
    else:
        send({"jsonrpc":"2.0","id":mid,"result":{}})
"#;
        write_script(&[head, tools_list_result, tail].concat())
    }

    #[cfg(unix)]
    fn cfg_for(script: &std::path::Path) -> McpServerConfig {
        McpServerConfig {
            command: "python3".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
            env: HashMap::new(),
            token: None,
            fallback_urls: vec![],
        }
    }

    #[cfg(unix)]
    const HANDSHAKE_PREAMBLE: &str = r#"
import sys, json
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
def handshake(msg, mid, method):
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":"2024-11-05","capabilities":{}}})
        return True
    if method == "tools/list":
        send({"jsonrpc":"2.0","id":mid,"result":{"tools":[]}})
        return True
    return False
"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_request_times_out_when_server_silent() {
        let body = HANDSHAKE_PREAMBLE.to_owned()
            + r#"
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if mid is None:
        continue
    if handshake(msg, mid, method):
        continue
    # Any other request: read but never respond.
"#;
        let script = write_script(&body);
        let client = McpClient::connect(&cfg_for(&script), &Launch::default())
            .await
            .expect("connect");
        let err = client
            .request_timeout("tools/call", json!({ "name": "x", "arguments": {} }), 1)
            .await
            .expect_err("silent server must time out");
        assert!(
            err.to_string().contains("timed out"),
            "unexpected error: {err}"
        );
        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_request_errors_when_server_closes_stdout() {
        let body = HANDSHAKE_PREAMBLE.to_owned()
            + r#"
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if mid is None:
        continue
    if handshake(msg, mid, method):
        continue
    # Any other request: the server has already consumed the request line, so
    # exiting now closes stdout cleanly and the client's read sees EOF (n == 0)
    # rather than a partial response.
    break
"#;
        let script = write_script(&body);
        let client = McpClient::connect(&cfg_for(&script), &Launch::default())
            .await
            .expect("connect");
        let err = client
            .request_timeout("tools/call", json!({ "name": "x", "arguments": {} }), 5)
            .await
            .expect_err("closed stdout must error");
        assert!(
            err.to_string().contains("closed"),
            "unexpected error: {err}"
        );
        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_request_skips_noise_and_mismatched_ids() {
        let body = HANDSHAKE_PREAMBLE.to_owned()
            + r#"
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if mid is None:
        continue
    if handshake(msg, mid, method):
        continue
    if method == "tools/call":
        # Emit a blank line, then a response with a non-matching id, then the
        # real response. The client must ignore the first two.
        sys.stdout.write("\n"); sys.stdout.flush()
        send({"jsonrpc":"2.0","id":999999,"result":{"stale":True}})
        send({"jsonrpc":"2.0","id":mid,"result":{"ok":True}})
    else:
        send({"jsonrpc":"2.0","id":mid,"result":{}})
"#;
        let script = write_script(&body);
        let client = McpClient::connect(&cfg_for(&script), &Launch::default())
            .await
            .expect("connect");
        let result = client
            .call_tool("echo", json!({}), "corr-noise")
            .await
            .expect("call should skip noise and succeed");
        assert_eq!(
            serde_json::to_string(&result).expect("serialize result"),
            r#"{"ok":true}"#
        );
        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handshake_defaults_missing_tool_fields() {
        let script = write_tools_server(
            r#"{"tools":[
            {"name":"only-name"},
            {"description":"no name here","inputSchema":{"type":"object"}}
        ]}"#,
        );
        let client = McpClient::connect(&cfg_for(&script), &Launch::default())
            .await
            .expect("connect");
        assert_eq!(client.tools.len(), 2, "both entries should map");
        let only = client
            .tools
            .iter()
            .find(|t| t.name == "only-name")
            .expect("only-name tool");
        assert_eq!(only.description, "", "missing description defaults empty");
        let schema = serde_json::to_string(&only.input_schema).expect("serialize schema");
        assert!(
            !schema.contains("properties"),
            "default schema should have no properties: {schema}"
        );
        assert!(
            client.tools.iter().any(|t| t.name.is_empty()),
            "tool missing name should map to empty string"
        );
        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handshake_missing_tools_key_yields_no_tools() {
        let script = write_tools_server("{}");
        let client = McpClient::connect(&cfg_for(&script), &Launch::default())
            .await
            .expect("connect");
        assert!(client.tools.is_empty(), "no tools key → empty tool set");
        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pool_get_or_connect_returns_cached_then_evicts() {
        let script = write_tools_server(r#"{"tools":[]}"#);
        let client = Arc::new(
            McpClient::connect(&cfg_for(&script), &Launch::default())
                .await
                .expect("connect"),
        );

        let pool = McpPool::new(&contract::config::OrcaEnv::default());
        pool.clients
            .lock()
            .await
            .insert("cached".to_owned(), Arc::clone(&client));

        let got = pool.get_or_connect("cached").await.expect("cached client");
        assert!(
            Arc::ptr_eq(&got, &client),
            "get_or_connect must return the cached instance"
        );

        drop(got);
        pool.evict("cached").await;
        assert!(
            pool.clients.lock().await.is_empty(),
            "evict must remove the cached entry"
        );

        drop(client);
        drop(std::fs::remove_file(&script));
    }

    fn unique_tmpdir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "orca-mcp-home-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            SEQ.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(&dir).expect("create temp home");
        dir
    }

    fn configs_with_home(dir: &std::path::Path) -> HashMap<String, McpServerConfig> {
        McpPool::claude_configs_in(&dir.to_string_lossy())
    }

    #[test]
    fn read_claude_configs_parses_servers_with_args_and_env() {
        let dir = unique_tmpdir();
        std::fs::write(
            dir.join(".claude.json"),
            r#"{"mcpServers":{"srv":{"command":"node","args":["s.js","--x"],
                "env":{"K":"V","NUM":1}}}}"#,
        )
        .unwrap();
        let configs = configs_with_home(&dir);
        drop(std::fs::remove_dir_all(&dir));

        let srv = configs.get("srv").expect("srv parsed");
        assert_eq!(srv.command, "node");
        assert_eq!(srv.args, vec!["s.js", "--x"]);
        assert_eq!(srv.env.get("K").map(String::as_str), Some("V"));
        assert!(!srv.env.contains_key("NUM"), "non-string env dropped");
        assert!(srv.token.is_none());
        assert!(srv.fallback_urls.is_empty());
    }

    #[test]
    fn read_claude_configs_missing_file_yields_empty() {
        let dir = unique_tmpdir();
        let configs = configs_with_home(&dir);
        drop(std::fs::remove_dir_all(&dir));
        assert!(configs.is_empty(), "absent config file → empty map");
    }

    #[test]
    fn read_claude_configs_malformed_json_yields_empty() {
        let dir = unique_tmpdir();
        std::fs::write(dir.join(".claude.json"), "not json at all").unwrap();
        let configs = configs_with_home(&dir);
        drop(std::fs::remove_dir_all(&dir));
        assert!(configs.is_empty(), "unparseable JSON → empty map");
    }

    #[test]
    fn read_claude_configs_missing_mcpservers_key_yields_empty() {
        let dir = unique_tmpdir();
        std::fs::write(dir.join(".claude.json"), r#"{"other":1}"#).unwrap();
        let configs = configs_with_home(&dir);
        drop(std::fs::remove_dir_all(&dir));
        assert!(configs.is_empty(), "no mcpServers key → empty map");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn find_ctx7_and_all_tools_over_seeded_pool() {
        let script = write_fake_server();
        let client = Arc::new(
            McpClient::connect(&cfg_for(&script), &Launch::default())
                .await
                .expect("connect"),
        );
        let pool = McpPool::new_with_db(
            std::path::PathBuf::from("/nonexistent/orca-ctx7-test/orca.db"),
            &contract::config::OrcaEnv::default(),
        );
        pool.clients
            .lock()
            .await
            .insert("fake".to_owned(), Arc::clone(&client));

        let found = pool.find_ctx7_server().await;
        assert!(
            found.is_none(),
            "no configured server advertises ctx7 in isolation"
        );

        assert!(
            client.tools.iter().any(|t| t.name == "resolve-library-id"),
            "fake server should advertise the ctx7 probe tool"
        );

        drop(client);
        drop(std::fs::remove_file(&script));
    }

    #[test]
    fn read_configs_merges_db_servers_over_claude_json() {
        let home = unique_tmpdir();
        std::fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{
                "shared":{"command":"claude-cmd","args":[]},
                "claudeonly":{"command":"c-only","args":["--x"]}
            }}"#,
        )
        .unwrap();

        let db_dir = unique_tmpdir();
        let db_path = db_dir.join("orca.db");
        {
            let conn = db::open(&db_path).expect("open db file");
            crate::servers::upsert(
                &conn,
                &crate::servers::ServerRow {
                    name: "shared".into(),
                    command: "db-cmd".into(),
                    args: vec!["srv.js".into()],
                    env: std::iter::once(("K".to_owned(), "V".to_owned())).collect(),
                    enabled: true,
                },
            )
            .unwrap();
            crate::servers::upsert(
                &conn,
                &crate::servers::ServerRow {
                    name: "dbonly".into(),
                    command: "db-only".into(),
                    args: vec![],
                    env: HashMap::new(),
                    enabled: true,
                },
            )
            .unwrap();
        }
        let configs = McpPool::new_with_db(db_path, &contract::config::OrcaEnv::default())
            .with_home(&home)
            .read_configs();

        drop(std::fs::remove_dir_all(&home));
        drop(std::fs::remove_dir_all(&db_dir));

        let shared = configs.get("shared").expect("shared present");
        assert_eq!(shared.command, "db-cmd");
        assert_eq!(shared.args, vec!["srv.js"]);
        assert_eq!(shared.env.get("K").map(String::as_str), Some("V"));
        assert_eq!(
            configs.get("dbonly").map(|c| c.command.as_str()),
            Some("db-only")
        );
        assert_eq!(
            configs.get("claudeonly").map(|c| c.command.as_str()),
            Some("c-only")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn all_tools_and_find_ctx7_over_db_configured_server() {
        let script = write_fake_server();

        let home = unique_tmpdir();
        let db_dir = unique_tmpdir();
        let db_path = db_dir.join("orca.db");

        register_fake_server(&db_path, "fakedb", &script);
        let pool = McpPool::new_with_db(db_path.clone(), &contract::config::OrcaEnv::default())
            .with_home(&home)
            .with_fed_timeout(std::time::Duration::from_secs(30));
        let tools = pool.all_tools().await;
        let ctx7 = pool.find_ctx7_server().await;

        assert!(
            tools
                .iter()
                .any(|t| t["server"] == "fakedb" && t["name"] == "echo"),
            "echo tool missing from federation: {tools:?}"
        );
        assert!(
            tools
                .iter()
                .any(|t| t["server"] == "fakedb" && t["name"] == "resolve-library-id"),
            "ctx7 probe tool missing from federation: {tools:?}"
        );
        assert_eq!(ctx7.as_deref(), Some("fakedb"));

        drop(std::fs::remove_dir_all(&home));
        drop(std::fs::remove_dir_all(&db_dir));
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    fn register_fake_server(db_path: &std::path::Path, name: &str, script: &std::path::Path) {
        let conn = db::open(db_path).expect("open db file");
        crate::servers::upsert(
            &conn,
            &crate::servers::ServerRow {
                name: name.into(),
                command: "python3".into(),
                args: vec![script.to_string_lossy().into_owned()],
                env: HashMap::new(),
                enabled: true,
            },
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn all_tools_filtered_federates_and_passes_names_through() {
        let script = write_fake_server();
        let home = unique_tmpdir();
        let db_dir = unique_tmpdir();
        let db_path = db_dir.join("orca.db");
        register_fake_server(&db_path, "fedsrv", &script);
        let pool = McpPool::new_with_db(db_path.clone(), &contract::config::OrcaEnv::default())
            .with_home(&home)
            .with_fed_timeout(std::time::Duration::from_secs(30));
        let all = pool.all_tools_filtered(&[]).await;
        let echo = all
            .iter()
            .find(|t| t["server"] == "fedsrv" && t["name"] == "echo")
            .expect("echo tool federated");
        assert!(
            echo.get("alias").is_none(),
            "pass-through tool must not carry an alias: {echo}"
        );
        assert_eq!(echo["description"], "echo tool");
        assert!(
            all.iter()
                .any(|t| t["server"] == "fedsrv" && t["name"] == "resolve-library-id"),
            "ctx7 probe tool missing: {all:?}"
        );
        drop(std::fs::remove_dir_all(&home));
        drop(std::fs::remove_dir_all(&db_dir));
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    fn write_prefixed_tools_server() -> std::path::PathBuf {
        write_tools_server(
            r#"{"tools":[
            {"name":"echo","description":"echo tool","inputSchema":{"type":"object"}},
            {"name":"fedp_run","description":"prefixed tool","inputSchema":{"type":"object"}},
            {"name":"plain","description":"plain tool","inputSchema":{"type":"object"}}
        ]}"#,
        )
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn all_tools_filtered_applies_plugin_command_map_and_prefix_strip() {
        let script = write_prefixed_tools_server();
        let home = unique_tmpdir();
        let db_dir = unique_tmpdir();
        let db_path = db_dir.join("orca.db");
        {
            let conn = db::open(&db_path).expect("open db file");
            crate::servers::upsert(
                &conn,
                &crate::servers::ServerRow {
                    name: "fedp".into(),
                    command: "python3".into(),
                    args: vec![script.to_string_lossy().into_owned()],
                    env: HashMap::new(),
                    enabled: true,
                },
            )
            .unwrap();
            db::plugins::upsert(
                &conn,
                &db::plugins::PluginRow {
                    id: "fedp".into(),
                    manifest_path: "/nonexistent/no-manifest.toml".into(),
                    tier: "official".into(),
                    context_injection: "never".into(),
                    enabled: true,
                    command_map: std::iter::once(("aliased_echo".to_owned(), "echo".to_owned()))
                        .collect(),
                    nav_links: vec![],
                    search_tools: vec![],
                    specs_dir: None,
                },
            )
            .unwrap();
        }
        let pool = McpPool::new_with_db(db_path.clone(), &contract::config::OrcaEnv::default())
            .with_home(&home)
            .with_fed_timeout(std::time::Duration::from_secs(30));
        let all = pool.all_tools_filtered(&[]).await;

        let aliased = all
            .iter()
            .find(|t| t["server"] == "fedp" && t["name"] == "aliased_echo")
            .expect("explicit command_map rename missing");
        assert_eq!(aliased["alias"], "echo");
        assert_eq!(aliased["description"], "echo tool");

        let stripped = all
            .iter()
            .find(|t| t["server"] == "fedp" && t["name"] == "run")
            .expect("prefix-stripped tool missing");
        assert_eq!(stripped["alias"], "fedp_run");

        let plain = all
            .iter()
            .find(|t| t["server"] == "fedp" && t["name"] == "plain")
            .expect("pass-through tool missing");
        assert!(
            plain.get("alias").is_none(),
            "unmatched tool must not carry an alias: {plain}"
        );

        drop(std::fs::remove_dir_all(&home));
        drop(std::fs::remove_dir_all(&db_dir));
        drop(std::fs::remove_file(&script));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn all_tools_filtered_honors_skip_list() {
        let script = write_fake_server();
        let home = unique_tmpdir();
        let db_dir = unique_tmpdir();
        let db_path = db_dir.join("orca.db");
        register_fake_server(&db_path, "skipme", &script);
        let pool = McpPool::new_with_db(db_path.clone(), &contract::config::OrcaEnv::default())
            .with_home(&home);
        let all = pool.all_tools_filtered(&["skipme"]).await;
        assert!(
            !all.iter().any(|t| t["server"] == "skipme"),
            "skipped server must contribute no tools: {all:?}"
        );
        drop(std::fs::remove_dir_all(&home));
        drop(std::fs::remove_dir_all(&db_dir));
        drop(std::fs::remove_file(&script));
    }

    #[tokio::test]
    async fn sse_open_times_out_when_peer_never_answers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let held = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            drop(sock);
        });
        let http = SseHttp {
            client: net::http::Client::new(),
            token: None,
            open_timeout: std::time::Duration::from_millis(200),
        };
        let Err(err) = http.open_sse(&format!("http://{addr}")).await else {
            panic!("open_sse should time out")
        };
        assert!(err.to_string().contains("timed out"), "{err}");
        held.abort();
    }

    #[cfg(unix)]
    type Sessions = Arc<Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>>>;

    #[cfg(unix)]
    async fn spawn_sse_server(healthy: bool) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
        let seq = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let handle = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                tokio::spawn(serve_sse_conn(
                    sock,
                    Arc::clone(&sessions),
                    Arc::clone(&seq),
                    healthy,
                ));
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[cfg(unix)]
    async fn read_request_head<R: tokio::io::AsyncBufRead + Unpin>(
        reader: &mut R,
    ) -> Option<(String, usize)> {
        use tokio::io::AsyncBufReadExt as _;
        let mut req_line = String::new();
        if reader.read_line(&mut req_line).await.unwrap_or(0) == 0 {
            return None;
        }
        let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
        let mut content_length = 0usize;
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).await.unwrap_or(0) == 0 {
                break;
            }
            let t = h.trim_end();
            if t.is_empty() {
                break;
            }
            if let Some((k, v)) = t.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
        Some((path, content_length))
    }

    #[cfg(unix)]
    async fn write_all_flush<W: tokio::io::AsyncWrite + Unpin>(wr: &mut W, bytes: &[u8]) -> bool {
        use tokio::io::AsyncWriteExt as _;
        let written = wr.write_all(bytes).await.is_ok();
        drop(wr.flush().await);
        written
    }

    #[cfg(unix)]
    async fn serve_sse_conn(
        sock: tokio::net::TcpStream,
        sessions: Sessions,
        seq: Arc<std::sync::atomic::AtomicU64>,
        healthy: bool,
    ) {
        let (rd, mut wr) = sock.into_split();
        let mut reader = BufReader::new(rd);
        let Some((path, content_length)) = read_request_head(&mut reader).await else {
            return;
        };
        if path.starts_with("/health") {
            let resp = if healthy {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            } else {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            };
            write_all_flush(&mut wr, resp.as_bytes()).await;
        } else if path.starts_with("/sse") {
            let sid = format!(
                "sess-{}",
                seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            stream_session(&mut wr, &sessions, sid).await;
        } else if path.starts_with("/message") {
            let mut body = vec![0u8; content_length];
            if content_length > 0 {
                use tokio::io::AsyncReadExt as _;
                drop(reader.read_exact(&mut body).await);
            }
            let sid = path
                .split_once("sessionId=")
                .map(|(_, s)| s.to_owned())
                .unwrap_or_default();
            if let Some(line) = sse_reply(&body)
                && let Some(tx) = sessions.lock().await.get(&sid)
            {
                drop(tx.send(line));
            }
            let ack = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            write_all_flush(&mut wr, ack.as_bytes()).await;
        } else {
            let nf = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            write_all_flush(&mut wr, nf.as_bytes()).await;
        }
    }

    #[cfg(unix)]
    async fn stream_session<W: tokio::io::AsyncWrite + Unpin>(
        wr: &mut W,
        sessions: &Sessions,
        sid: String,
    ) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        sessions.lock().await.insert(sid.clone(), tx);
        let head =
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n";
        let endpoint = format!("data: /message?sessionId={sid}\n\n");
        if !write_all_flush(wr, head.as_bytes()).await
            || !write_all_flush(wr, endpoint.as_bytes()).await
        {
            return;
        }
        while let Some(m) = rx.recv().await {
            if !write_all_flush(wr, format!("data: {m}\n\n").as_bytes()).await {
                break;
            }
        }
    }

    #[cfg(unix)]
    fn sse_reply(body: &[u8]) -> Option<String> {
        let msg = serde_json::from_slice::<Value>(body).ok()?;
        let id = msg.get("id").cloned()?;
        let reply = match msg["method"].as_str().unwrap_or("") {
            "initialize" => json!({"jsonrpc":"2.0","id":id,
                "result":{"protocolVersion":"2024-11-05","capabilities":{}}}),
            "tools/list" => json!({"jsonrpc":"2.0","id":id,"result":{"tools":[
                {"name":"echo","description":"echo tool",
                 "inputSchema":{"type":"object"}},
                {"name":"resolve-library-id","description":"ctx7",
                 "inputSchema":{"type":"object"}}]}}),
            "tools/call" if msg["params"]["name"] == "boom" => json!({"jsonrpc":"2.0","id":id,
                "error":{"code":-32000,"message":"boom failed"}}),
            "tools/call" => json!({"jsonrpc":"2.0","id":id,
                "result":{"args":msg["params"]["arguments"].clone()}}),
            _ => json!({"jsonrpc":"2.0","id":id,"result":{}}),
        };
        Some(serde_json::to_string(&reply).unwrap_or_default())
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sse_connect_handshake_and_call_tool() {
        tls::ensure_crypto_provider();
        let (base, handle) = spawn_sse_server(true).await;
        let cfg = McpServerConfig {
            command: base.clone(),
            args: vec![],
            env: HashMap::new(),
            token: Some("tok-123".to_owned()),
            fallback_urls: vec![],
        };

        let client = McpClient::connect(&cfg, &Launch::default())
            .await
            .expect("connect over SSE");

        assert_eq!(client.tools.len(), 2, "expected two tools");
        assert!(client.tools.iter().any(|t| t.name == "echo"));
        assert!(client.tools.iter().any(|t| t.name == "resolve-library-id"));

        let result = client
            .call_tool("echo", json!({ "msg": "hello sse" }), "corr-sse")
            .await
            .expect("echo over SSE");
        assert_eq!(result["args"]["msg"], "hello sse");

        let result2 = client
            .call_tool("echo", json!({ "msg": "again" }), "corr-sse-2")
            .await
            .expect("second echo over SSE");
        assert_eq!(result2["args"]["msg"], "again");

        let err = client
            .call_tool("boom", json!({}), "corr-sse-3")
            .await
            .expect_err("boom must error");
        assert!(err.to_string().contains("MCP error"), "got: {err}");

        drop(client);
        handle.abort();
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sse_connect_fails_on_unhealthy_server() {
        tls::ensure_crypto_provider();
        let (base, handle) = spawn_sse_server(false).await;
        let cfg = McpServerConfig {
            command: base,
            args: vec![],
            env: HashMap::new(),
            token: None,
            fallback_urls: vec![],
        };
        let Err(err) = McpClient::connect(&cfg, &Launch::default()).await else {
            panic!("unhealthy server must fail connect")
        };
        assert!(
            err.to_string().contains("health check failed"),
            "unexpected error: {err}"
        );
        handle.abort();
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_uses_fallback_url_when_primary_unreachable() {
        tls::ensure_crypto_provider();
        let (good, handle) = spawn_sse_server(true).await;
        let cfg = McpServerConfig {
            command: "http://127.0.0.1:1".to_owned(),
            args: vec![],
            env: HashMap::new(),
            token: None,
            fallback_urls: vec![good.clone()],
        };
        let client = McpClient::connect(&cfg, &Launch::default())
            .await
            .expect("fallback URL should connect");
        assert_eq!(client.tools.len(), 2, "handshake ran against the fallback");
        drop(client);
        handle.abort();
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_returns_last_error_when_all_urls_fail() {
        tls::ensure_crypto_provider();
        let cfg = McpServerConfig {
            command: "http://127.0.0.1:1".to_owned(),
            args: vec![],
            env: HashMap::new(),
            token: None,
            fallback_urls: vec!["http://127.0.0.1:2".to_owned()],
        };
        let Err(err) = McpClient::connect(&cfg, &Launch::default()).await else {
            panic!("all URLs unreachable must error")
        };
        assert!(!err.to_string().is_empty(), "error should be non-empty");
    }

    fn stdio_config(command: &str) -> McpServerConfig {
        McpServerConfig {
            command: command.to_owned(),
            args: vec![],
            env: HashMap::new(),
            token: None,
            fallback_urls: vec![],
        }
    }

    #[derive(Debug)]
    struct FixedRegistry;

    impl McpRegistry for FixedRegistry {
        fn servers(&self) -> Vec<(String, McpServerConfig)> {
            vec![("shared".to_owned(), stdio_config("registered"))]
        }

        fn enabled_plugins(&self) -> Vec<PluginMcp> {
            vec![
                PluginMcp {
                    id: "shared".to_owned(),
                    command_map: HashMap::new(),
                    server: Some(stdio_config("from-plugin")),
                },
                PluginMcp {
                    id: "plug".to_owned(),
                    command_map: HashMap::new(),
                    server: Some(stdio_config("plugin-only")),
                },
                PluginMcp {
                    id: "bare".to_owned(),
                    command_map: HashMap::new(),
                    server: None,
                },
            ]
        }
    }

    #[test]
    fn registry_servers_take_precedence_over_plugins() {
        let dir = unique_tmpdir();
        let configs = McpPool::new(&contract::config::OrcaEnv::default())
            .with_home(&dir)
            .with_registry(Arc::new(FixedRegistry))
            .read_configs();
        assert_eq!(configs.len(), 2);
        assert_eq!(configs["shared"].command, "registered");
        assert_eq!(configs["plug"].command, "plugin-only");
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn plugin_manifest_prefers_urls_and_lifts_token_cred() {
        let cfg = McpServerConfig::from_plugin_manifest(
            PluginMcpManifest {
                urls: vec!["https://a".to_owned(), "https://b".to_owned()],
                command: Some("ignored".to_owned()),
                token_env: Some("TOKEN".to_owned()),
                ..PluginMcpManifest::default()
            },
            [
                ("TOKEN".to_owned(), "secret".to_owned()),
                ("OTHER".to_owned(), "v".to_owned()),
            ],
        )
        .expect("urls yield a config");
        assert_eq!(cfg.command, "https://a");
        assert_eq!(cfg.fallback_urls, vec!["https://b".to_owned()]);
        assert_eq!(cfg.token.as_deref(), Some("secret"));
        assert_eq!(cfg.env.len(), 2);
    }

    #[test]
    fn plugin_manifest_without_urls_or_command_is_none() {
        assert!(McpServerConfig::from_plugin_manifest(PluginMcpManifest::default(), []).is_none());
    }
}
