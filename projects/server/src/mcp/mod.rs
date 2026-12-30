mod tools;
use ::mcp::context7;
use utils::json::JsonRpcValue;

use anyhow::Result;
use contract::ToolCtx;
use contract::config::Config;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};

#[must_use]
pub fn build_tool_ctx(config: Arc<Config>) -> ToolCtx {
    let mut ctx = ToolCtx::new(config);
    let host_refresh: Arc<dyn system::host::HostRefreshHook + Send + Sync> =
        Arc::new(system::host_identity::ServerHostRefreshHook);
    ctx.register_service(host_refresh);
    let fleet_update: Arc<dyn system::fleet::FleetUpdateHook + Send + Sync> =
        Arc::new(system_lifecycle::fleet_update::MeshFleetUpdateHook);
    ctx.register_service(fleet_update);
    let plugin_fleet_update: Arc<dyn system::fleet::PluginFleetUpdateHook + Send + Sync> =
        Arc::new(system_lifecycle::fleet_update::MeshPluginFleetUpdateHook);
    ctx.register_service(plugin_fleet_update);
    mesh::register_host_transport(&mut ctx);
    let cluster_roster: Arc<dyn contract::ClusterRoster> =
        Arc::new(contract::cluster_roster::AggregateClusterRoster);
    ctx.register_service(cluster_roster);
    let arg_hint: Arc<dyn contract::ArgRefusalHint> = Arc::new(system::system_id::SystemIdHint);
    ctx.register_service(arg_hint);
    let secret_refs: Arc<dyn contract::SecretRefResolver> = Arc::new(auth::secret_refs::SecretRefs);
    ctx.register_service(secret_refs);
    dispatch::remote_ok::install(dispatch::local_only_names());
    dispatch::tool_roles::install(
        dispatch::role_table()
            .into_iter()
            .chain(dispatch::diagnostics_surface::diagnostics_role_pairs())
            .chain(dispatch::ups_surface::ups_role_pairs())
            .chain(dispatch::tunnel_surface::tunnel_role_pairs())
            .chain(dispatch::vpn_surface::vpn_role_pairs()),
    );
    dispatch::tool_roles::install_mutations(
        dispatch::data_mutation_names()
            .into_iter()
            .chain(dispatch::diagnostics_surface::diagnostics_mutation_names())
            .chain(dispatch::ups_surface::ups_mutation_names())
            .chain(dispatch::tunnel_surface::tunnel_mutation_names())
            .chain(dispatch::vpn_surface::vpn_mutation_names()),
    );
    dispatch::tool_roles::install_second_factor(dispatch::second_factor_names());
    let token_operator = || resolve_token_operator(&ctx.config.env);
    match resolve_host_operator().or_else(token_operator) {
        Some(id) => ctx.with_auth(id),
        None => ctx,
    }
}

fn resolve_token_operator(env: &contract::config::OrcaEnv) -> Option<contract::CallerIdentity> {
    let secret =
        |t: &Option<utils::secret::Secret<String>>| t.as_ref().map(|t| t.expose_secret().clone());
    token_operator_from(secret(&env.token), secret(&env.mcp_token))
}

fn token_operator_from(
    orca_token: Option<String>,
    mcp_token: Option<String>,
) -> Option<contract::CallerIdentity> {
    let token = orca_token.or(mcp_token)?;
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    crate::serve::middleware::caller_from_token(token)
}

fn resolve_host_operator() -> Option<contract::CallerIdentity> {
    host_operator_under(&files::ops::orca_home()?)
}

fn host_operator_under(orca_home: &std::path::Path) -> Option<contract::CallerIdentity> {
    let path = orca_home.join("session");
    let sid = std::fs::read_to_string(&path).ok()?;
    let sid = sid.trim();
    if sid.is_empty() {
        return None;
    }
    let conn = db::open_default().ok()?;
    let row = auth::sessions::find_active(&conn, sid).ok().flatten()?;
    let now = utils::time::now();
    let exp_parsed = utils::time::Timestamp::parse_rfc3339(&row.expires_at).ok()?;
    if exp_parsed <= now {
        return None;
    }
    let new_exp = now.plus(std::time::Duration::from_secs(
        ::auth::auth::CLI_SESSION_TTL_SECS,
    ));
    auth::sessions::touch(&conn, sid, &now.to_rfc3339(), &new_exp.to_rfc3339()).ok();
    Some(contract::CallerIdentity {
        user_id: row.user_id,
        username: row.username,
        role: row.role,
        can_mutate: row.can_mutate,
    })
}

#[must_use]
pub fn build_local_tool_ctx(config: Arc<Config>) -> ToolCtx {
    let mut ctx = build_tool_ctx(config);
    ctx.set_local_transport(true);
    ctx
}

const FEDERATION_SKIP: &[&str] = &["orca-local"];

type SharedStdout = Arc<tokio::sync::Mutex<tokio::io::BufWriter<tokio::io::Stdout>>>;

fn spawn_catalog_watcher(out: SharedStdout, initialized: Arc<std::sync::atomic::AtomicBool>) {
    tokio::spawn(async move {
        use std::sync::atomic::Ordering;
        let mut last_sig = catalog_signature().await;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            if !initialized.load(Ordering::Relaxed) {
                continue;
            }
            let sig = catalog_signature().await;
            if sig.is_some() && sig != last_sig {
                last_sig = sig;
                let mut note =
                    json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
                        .to_string();
                note.push('\n');
                wire::framing::write_flush_locked(&out, note.as_bytes())
                    .await
                    .ok();
            }
        }
    });
}

pub async fn serve(config: &Config) -> Result<()> {
    ::model::ensure_crypto_provider();

    let pool = ::mcp::client::McpPool::new_with_db(config.db_path.clone(), &config.env);

    let config_arc = Arc::new(config.clone());
    let tool_ctx = build_local_tool_ctx(config_arc);

    let mut tool_registry = FederatedTools::default();

    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();
    let out = Arc::new(tokio::sync::Mutex::new(tokio::io::BufWriter::new(stdout)));

    let initialized = Arc::new(std::sync::atomic::AtomicBool::new(false));
    spawn_catalog_watcher(Arc::clone(&out), Arc::clone(&initialized));

    tracing::info!("stdio MCP bridge: read loop started");
    let mut consecutive_errors: u32 = 0;
    loop {
        let line = match classify_read(
            lines.next_line().await,
            &mut consecutive_errors,
            MAX_CONSECUTIVE_ERRORS,
        ) {
            ReadStep::Line(line) => line,
            ReadStep::Eof => {
                tracing::info!("stdio MCP bridge: stdin EOF, clean shutdown");
                break;
            }
            ReadStep::GiveUp(e) => {
                tracing::error!(error = %e, consecutive_errors, "stdio MCP bridge: stdin read-error threshold exceeded, terminating read loop");
                break;
            }
            ReadStep::Retry(e) => {
                tracing::warn!(error = %e, consecutive_errors, "stdio MCP bridge: recoverable stdin read error, retrying");
                tokio::time::sleep(BACKOFF).await;
                continue;
            }
        };
        let line = line.trim().to_owned();
        if line.is_empty() {
            continue;
        }
        let req: JsonRpcValue = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };

        if req.get("method").and_then(JsonRpcValue::as_str) == Some("initialize")
            && req.get("id").is_some()
        {
            initialized.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        let rpc = RpcContext {
            tool_ctx: &tool_ctx,
            pool: &pool,
            config,
        };
        let Some(response) =
            handle_jsonrpc(&req, &rpc, &mut tool_registry, RpcCaller::STDIO_BRIDGE).await
        else {
            continue;
        };

        let mut payload = serde_json::to_string(&response)?;
        payload.push('\n');
        wire::framing::write_flush_locked(&out, payload.as_bytes()).await?;
    }

    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RpcCaller<'a> {
    pub in_daemon: bool,
    pub role: Option<&'a str>,
    pub can_mutate: bool,
}

impl RpcCaller<'_> {
    pub(crate) const STDIO_BRIDGE: Self = Self {
        in_daemon: false,
        role: None,
        can_mutate: false,
    };
}

pub(crate) struct RpcContext<'a> {
    pub tool_ctx: &'a ToolCtx,
    pub pool: &'a ::mcp::client::McpPool,
    pub config: &'a Config,
}

#[derive(Debug, Default)]
pub(crate) struct FederatedTools(HashMap<String, (String, String)>);

fn str_field<'v>(v: &'v JsonRpcValue, key: &str) -> Option<&'v str> {
    v.get(key).and_then(JsonRpcValue::as_str)
}

fn text_result(text: &str, is_error: bool) -> JsonRpcValue {
    json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
}

pub(crate) async fn handle_jsonrpc(
    req: &JsonRpcValue,
    rpc: &RpcContext<'_>,
    federated: &mut FederatedTools,
    caller: RpcCaller<'_>,
) -> Option<JsonRpcValue> {
    let method = str_field(req, "method").unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(JsonRpcValue::Null);
    let id = req.get("id")?.clone();
    Some(match method {
        "initialize" => initialize_reply(id, caller.in_daemon).await,
        "ping" => reply(id, json!({})),
        "tools/list" => reply(id, tools_list(rpc.pool, federated, caller).await),
        "tools/call" => tools_call(id, &params, rpc, federated, caller).await,
        _ => error_reply(id, -32601, &format!("method not found: {method}")),
    })
}

async fn initialize_reply(id: JsonRpcValue, in_daemon: bool) -> JsonRpcValue {
    let version = if in_daemon {
        utils::build_info::version().to_owned()
    } else {
        daemon_version()
            .await
            .unwrap_or_else(|| utils::build_info::version().to_owned())
    };
    reply(
        id,
        json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": { "listChanged": true } },
            "serverInfo": { "name": "orca", "version": version }
        }),
    )
}

async fn tools_list(
    pool: &::mcp::client::McpPool,
    federated: &mut FederatedTools,
    caller: RpcCaller<'_>,
) -> JsonRpcValue {
    let cached;
    let fetched;
    let all_orca: &[JsonRpcValue] = if caller.in_daemon {
        cached = cached_core_tool_catalog();
        &cached
    } else {
        fetched = match fetch_daemon_catalog().await {
            Some((_version, tools)) => tools,
            None => core_tool_catalog(),
        };
        &fetched
    };
    let orca_names: std::collections::HashSet<&str> = all_orca
        .iter()
        .filter_map(|t| str_field(t, "name"))
        .collect();
    let external = pool.all_tools_filtered(FEDERATION_SKIP).await;
    federated.0.clear();
    for tool in &external {
        let name = str_field(tool, "name").unwrap_or("");
        let server = str_field(tool, "server").unwrap_or("");
        let alias = str_field(tool, "alias").unwrap_or(name);
        if !name.is_empty() && !server.is_empty() && !orca_names.contains(name) {
            federated
                .0
                .insert(name.to_owned(), (server.to_owned(), alias.to_owned()));
        }
    }
    let mut kept_external = Vec::new();
    for mut tool in external {
        let name = str_field(&tool, "name").unwrap_or("").to_owned();
        if federated.0.contains_key(&name) {
            if let Some(obj) = tool.as_object_mut() {
                obj.remove("server");
                obj.remove("alias");
            }
            kept_external.push(tool);
        }
    }
    let all_tools: Vec<&JsonRpcValue> = all_orca
        .iter()
        .chain(&kept_external)
        .filter(|t| {
            !caller.in_daemon
                || crate::serve::middleware::mcp_tool_role_allows(
                    str_field(t, "name").unwrap_or(""),
                    caller.role,
                    caller.can_mutate,
                )
        })
        .collect();
    json!({ "tools": all_tools })
}

fn call_refusal(name: &str, federated: &FederatedTools, caller: RpcCaller<'_>) -> Option<String> {
    if !caller.in_daemon {
        return None;
    }
    let unknown =
        dispatch::tool_roles::known_role(name).is_none() && !federated.0.contains_key(name);
    if unknown && crate::serve::middleware::below_admin(caller.role) {
        Some("unknown tool".to_owned())
    } else if !crate::serve::middleware::mcp_tool_role_allows(name, caller.role, caller.can_mutate)
    {
        let required = dispatch::tool_roles::required_role(name);
        Some(format!("requires role '{required}'"))
    } else {
        None
    }
}

async fn tools_call(
    id: JsonRpcValue,
    params: &JsonRpcValue,
    rpc: &RpcContext<'_>,
    federated: &FederatedTools,
    caller: RpcCaller<'_>,
) -> JsonRpcValue {
    let requested = str_field(params, "name").unwrap_or("");
    let name = tool_registry::resource::from_mcp_name(requested).unwrap_or(requested);
    let args = params.get("arguments").unwrap_or(&JsonRpcValue::Null);
    if let Some(detail) = call_refusal(name, federated, caller) {
        return error_reply(id, -32000, &contract::refusal::deny(name, &detail));
    }
    if let Some((server_name, internal_name)) = federated.0.get(name).cloned() {
        let result = call_federated(rpc.pool, &server_name, &internal_name, args, &id).await;
        reply(id, result)
    } else if dispatch::tool_exists(name)
        || (caller.in_daemon && dispatch::dispatchable(name, args))
    {
        reply(id, call_registered(name, args, rpc.tool_ctx).await)
    } else if caller.in_daemon {
        reply(id, call_legacy(name, args, rpc.config).await)
    } else {
        reply(id, call_via_daemon(name, args, rpc.config).await)
    }
}

async fn call_federated(
    pool: &::mcp::client::McpPool,
    server_name: &str,
    internal_name: &str,
    args: &JsonRpcValue,
    id: &JsonRpcValue,
) -> JsonRpcValue {
    let client = match pool.get_or_connect(server_name).await {
        Ok(client) => client,
        Err(e) => {
            return text_result(&format!("Error connecting to {server_name}: {e}"), true);
        }
    };
    match client
        .call_tool(internal_name, args.clone(), &id.to_string())
        .await
    {
        Ok(result) => result,
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("MCP server closed") {
                pool.evict(server_name).await;
            }
            text_result(&format!("Error: {msg}"), true)
        }
    }
}

async fn call_registered(name: &str, args: &JsonRpcValue, tool_ctx: &ToolCtx) -> JsonRpcValue {
    let (clean_args, peer, correlation_id) = match dispatch::take_ambient(args.clone()) {
        Ok(ambient) => ambient,
        Err(e) => return text_result(&format!("Error: {e}"), true),
    };
    let ctx_owned = if peer.is_some() || correlation_id.is_some() {
        let mut ctx = tool_ctx.clone();
        ctx.set_peer(peer);
        ctx.set_correlation_id(correlation_id);
        Some(ctx)
    } else {
        None
    };
    let ctx_ref: &ToolCtx = ctx_owned.as_ref().unwrap_or(tool_ctx);
    match dispatch::dispatch(name, clean_args, ctx_ref).await {
        Ok(value) => tool_ok_result(&value),
        Err(e) => tool_error_result(&e),
    }
}

async fn call_legacy(name: &str, args: &JsonRpcValue, config: &Config) -> JsonRpcValue {
    match dispatch(name, args, config).await {
        Ok(text) => text_result(&text, false),
        Err(e) => text_result(&format!("Error: {e}"), true),
    }
}

async fn call_via_daemon(name: &str, args: &JsonRpcValue, config: &Config) -> JsonRpcValue {
    match call_core_tool_via_daemon(name, args).await {
        Ok(Some(result)) => json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string(&result).unwrap_or_default()
            }],
            "isError": false,
            "structuredContent": result,
        }),
        Ok(None) => call_legacy(name, args, config).await,
        Err(e) => tool_error_result(&e),
    }
}

async fn catalog_signature() -> Option<(String, u64)> {
    let (version, tools) = fetch_daemon_catalog().await?;
    let names: Vec<&str> = tools.iter().filter_map(|t| str_field(t, "name")).collect();
    Some((version, tool_names_hash(&names)))
}

fn tool_names_hash(names: &[&str]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut sorted: Vec<&str> = names.to_vec();
    sorted.sort_unstable();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for n in &sorted {
        n.hash(&mut h);
    }
    h.finish()
}

const PLUGIN_TOOL_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(35);

fn plugin_tool_http_base() -> String {
    let ports = db::ports::current();
    format!("https://127.0.0.1:{}", ports.https)
}

fn load_plugin_tool_rows() -> Vec<db::plugin_tools::PluginToolRow> {
    match db::open_default().and_then(|c| db::plugin_tools::list_all(&c)) {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!("[mcp] could not load plugin tools from db: {e}");
            Vec::new()
        }
    }
}

static CORE_TOOL_CATALOG: contract::catalog_generation::GenerationCache<Vec<JsonRpcValue>> =
    contract::catalog_generation::GenerationCache::new();

#[must_use]
pub fn cached_core_tool_catalog() -> Arc<Vec<JsonRpcValue>> {
    CORE_TOOL_CATALOG.get_or_build(core_tool_catalog)
}

#[must_use]
pub fn core_tool_catalog() -> Vec<JsonRpcValue> {
    let registry_defs = dispatch::mcp_definitions();
    let registry_names: std::collections::HashSet<String> = registry_defs
        .iter()
        .filter_map(|t| str_field(t, "name").map(str::to_owned))
        .collect();

    let mut all_orca: Vec<JsonRpcValue> = registry_defs;
    for def in &mut all_orca {
        let resource_tool = str_field(def, "name")
            .filter(|n| tool_registry::resource::is_resource_tool(n))
            .map(tool_registry::resource::mcp_name);
        if let (Some(mcp), Some(obj)) = (resource_tool, def.as_object_mut()) {
            obj.insert("name".to_owned(), JsonRpcValue::String(mcp));
        }
    }
    if let Some(arr) = tools::tool_defs().as_array() {
        for t in arr {
            if str_field(t, "name").is_none_or(|n| !registry_names.contains(n)) {
                all_orca.push(t.clone());
            }
        }
    }
    for row in load_plugin_tool_rows() {
        let schema: JsonRpcValue =
            serde_json::from_str(&row.input_schema).unwrap_or_else(|_| json!({"type": "object"}));
        all_orca.push(dispatch::with_id(
            json!({
                "name": row.fq_name,
                "description": row.description,
                "inputSchema": schema,
            }),
            row.tool_id,
        ));
    }
    all_orca
}

async fn fetch_daemon_catalog() -> Option<(String, Vec<JsonRpcValue>)> {
    let url = format!("{}/api/mcp/catalog", plugin_tool_http_base());
    let token = auth::loopback_token::get()
        .map(ToOwned::to_owned)
        .or_else(auth::loopback_token::read_from_disk)?;
    let resp = auth::loopback_token::loopback_only_request("GET", &url)
        .ok()?
        .bearer(token)
        .timeout(std::time::Duration::from_secs(5))
        .max_body(usize::MAX)
        .send()
        .await
        .ok()?;
    let payload: JsonRpcValue = resp.json().ok()?;
    let version = payload
        .get("version")
        .and_then(JsonRpcValue::as_str)?
        .to_owned();
    let tools = payload
        .get("tools")
        .and_then(JsonRpcValue::as_array)?
        .clone();
    Some((version, tools))
}

async fn daemon_version() -> Option<String> {
    fetch_daemon_catalog().await.map(|(v, _)| v)
}

async fn call_core_tool_via_daemon(
    name: &str,
    args: &JsonRpcValue,
) -> Result<Option<JsonRpcValue>> {
    use anyhow::Context;
    let url = format!("{}/api/v1/{name}", plugin_tool_http_base());
    let token = auth::loopback_token::get()
        .map(ToOwned::to_owned)
        .or_else(auth::loopback_token::read_from_disk)
        .context("loopback token unavailable — is the daemon running?")?;
    let resp = auth::loopback_token::loopback_only_request("POST", &url)?
        .bearer(token)
        .json(args)
        .timeout(PLUGIN_TOOL_CALL_TIMEOUT)
        .max_body(usize::MAX)
        .send_raw()
        .await
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status;
    let payload: JsonRpcValue =
        serde_json::from_slice(&resp.body).context("tool response was not JSON")?;
    if (200..300).contains(&status) {
        return Ok(Some(payload));
    }
    let code = payload
        .get("code")
        .and_then(JsonRpcValue::as_str)
        .unwrap_or("");
    let kind = payload
        .get("kind")
        .and_then(JsonRpcValue::as_str)
        .unwrap_or("");
    if status == 404 || code == "tool.unknown" || kind == "not_found" {
        return Ok(None);
    }
    if let Some(oe) = structured_daemon_error(&payload) {
        return Err(oe.into());
    }
    let msg = payload
        .get("message")
        .or_else(|| payload.get("error"))
        .and_then(JsonRpcValue::as_str)
        .unwrap_or("unknown error");
    anyhow::bail!("tool '{name}' failed ({status}): {msg}");
}

fn structured_daemon_error(payload: &JsonRpcValue) -> Option<contract::OrcaError> {
    payload.get("remediation")?;
    serde_json::from_value(payload.clone()).ok()
}

fn tool_ok_result(value: &JsonRpcValue) -> JsonRpcValue {
    let text = dispatch::value_to_text(value);
    if value.get(contract::ACTION_REQUIRED_FIELD).is_some() {
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false,
            "structuredContent": value,
        })
    } else {
        json!({ "content": [{ "type": "text", "text": text }], "isError": false })
    }
}

fn tool_error_result(e: &anyhow::Error) -> JsonRpcValue {
    let structured = e
        .chain()
        .find_map(|c| c.downcast_ref::<contract::OrcaError>())
        .filter(|oe| oe.remediation.is_some())
        .and_then(|oe| serde_json::to_value(oe).ok());
    structured.map_or_else(|| json!({ "content": [{ "type": "text", "text": format!("Error: {e}") }], "isError": true }), |sc| json!({
            "content": [{ "type": "text", "text": format!("Error: {e}") }],
            "isError": true,
            "structuredContent": sc,
        }))
}

async fn dispatch(name: &str, args: &JsonRpcValue, config: &Config) -> Result<String> {
    match name {
        "resolve_library" | "get_library_docs" => {
            context7::proxy_context7(name, args, config).await
        }
        _ => anyhow::bail!("unknown tool: {name}"),
    }
}

const MAX_CONSECUTIVE_ERRORS: u32 = 5;
const BACKOFF: std::time::Duration = std::time::Duration::from_millis(50);

enum ReadStep {
    Line(String),
    Eof,
    Retry(String),
    GiveUp(String),
}

fn classify_read<E: std::fmt::Display>(
    outcome: Result<Option<String>, E>,
    consecutive: &mut u32,
    max: u32,
) -> ReadStep {
    match outcome {
        Ok(Some(line)) => {
            *consecutive = 0;
            ReadStep::Line(line)
        }
        Ok(None) => ReadStep::Eof,
        Err(e) => {
            *consecutive += 1;
            if *consecutive >= max {
                ReadStep::GiveUp(e.to_string())
            } else {
                ReadStep::Retry(e.to_string())
            }
        }
    }
}

fn reply(id: JsonRpcValue, result: JsonRpcValue) -> JsonRpcValue {
    let mut frame = serde_json::Map::new();
    frame.insert("jsonrpc".to_owned(), JsonRpcValue::from("2.0"));
    frame.insert("id".to_owned(), id);
    frame.insert("result".to_owned(), result);
    JsonRpcValue::Object(frame)
}

fn error_reply(id: JsonRpcValue, code: i64, message: &str) -> JsonRpcValue {
    let mut frame = serde_json::Map::new();
    frame.insert("jsonrpc".to_owned(), JsonRpcValue::from("2.0"));
    frame.insert("id".to_owned(), id);
    frame.insert(
        "error".to_owned(),
        json!({ "code": code, "message": message }),
    );
    JsonRpcValue::Object(frame)
}

#[cfg(test)]
mod tests {
    #[test]
    fn tool_error_result_carries_remediation_as_structured_content() {
        let oe = contract::OrcaError::blocked(
            "x.off",
            "service off",
            contract::ManualSteps::new("no API").step("Enable", "in the UI"),
        );
        let r = tool_error_result(&anyhow::Error::from(oe));
        assert_eq!(r["isError"], true);
        assert_eq!(r["structuredContent"]["code"], "x.off");
        assert_eq!(
            r["structuredContent"]["remediation"]["steps"][0]["title"],
            "Enable"
        );
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("  1. Enable"), "{text}");

        let plain = tool_error_result(&anyhow::anyhow!("boom"));
        assert!(plain.get("structuredContent").is_none());
    }

    #[test]
    fn structured_daemon_error_needs_a_remediation() {
        let body = serde_json::json!({"kind": "unavailable", "message": "m"});
        assert!(structured_daemon_error(&body).is_none());
        let body = serde_json::json!({
            "kind": "unavailable", "message": "m",
            "remediation": {"type": "manual", "reason": "r", "steps": []}
        });
        assert!(structured_daemon_error(&body).is_some());
    }

    use super::*;

    use crate::ORCA_HOME_LOCK;

    fn err(msg: &str) -> Result<Option<String>, std::io::Error> {
        Err(std::io::Error::other(msg))
    }

    #[test]
    fn classify_read_success_resets_streak() {
        let mut consecutive = 3;
        let ReadStep::Retry(_) = classify_read(err("boom"), &mut consecutive, 5) else {
            panic!("expected Retry");
        };
        assert_eq!(consecutive, 4);
        let ok: Result<Option<String>, std::io::Error> = Ok(Some("hi".into()));
        let ReadStep::Line(l) = classify_read(ok, &mut consecutive, 5) else {
            panic!("expected Line");
        };
        assert_eq!(l, "hi");
        assert_eq!(consecutive, 0);
    }

    #[test]
    fn classify_read_threshold_boundary() {
        let mut consecutive = 3;
        assert!(matches!(
            classify_read(err("e"), &mut consecutive, 5),
            ReadStep::Retry(_)
        ));
        assert_eq!(consecutive, 4);
        assert!(matches!(
            classify_read(err("e"), &mut consecutive, 5),
            ReadStep::GiveUp(_)
        ));
        assert_eq!(consecutive, 5);
    }

    #[test]
    fn classify_read_eof_never_retries() {
        let mut consecutive = 4;
        let eof: Result<Option<String>, std::io::Error> = Ok(None);
        assert!(matches!(
            classify_read(eof, &mut consecutive, 5),
            ReadStep::Eof
        ));
    }

    #[test]
    fn federation_skip_excludes_orca_local() {
        assert!(
            FEDERATION_SKIP.contains(&"orca-local"),
            "orca-local must be in the federation skip list to avoid recursion"
        );
    }

    #[test]
    fn build_tool_ctx_installs_dispatch_surface() {
        let cfg = Arc::new(Config::sandboxed());
        let ctx = build_tool_ctx(Arc::clone(&cfg));
        assert!(!ctx.local_transport());
        assert!(!ctx.second_factor());
        let local = build_local_tool_ctx(cfg);
        assert!(local.local_transport());
        assert!(!local.second_factor());
        assert!(
            !dispatch::names().is_empty(),
            "dispatch inventory must be non-empty after build_tool_ctx"
        );
    }

    #[test]
    fn reply_has_expected_shape() {
        let v = reply(json!(1), json!({"ok": true}));
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], 1);
        assert_eq!(v["result"]["ok"], true);
    }

    #[test]
    fn error_reply_has_expected_shape() {
        let v = error_reply(json!("x"), -32601, "method not found");
        assert_eq!(v["jsonrpc"], "2.0");
        assert_eq!(v["id"], "x");
        assert_eq!(v["error"]["code"], -32601);
        assert_eq!(v["error"]["message"], "method not found");
    }

    #[test]
    fn tool_names_hash_is_order_independent_and_change_sensitive() {
        assert_eq!(
            tool_names_hash(&["a", "b", "c"]),
            tool_names_hash(&["c", "a", "b"])
        );
        assert_ne!(
            tool_names_hash(&["a", "b"]),
            tool_names_hash(&["a", "b", "storage.mount.create"])
        );
    }

    #[test]
    fn core_tool_catalog_entries_are_well_formed() {
        let cat = core_tool_catalog();
        assert!(!cat.is_empty(), "registry should yield at least one tool");
        for t in &cat {
            assert!(
                t.get("name").and_then(JsonRpcValue::as_str).is_some(),
                "tool missing name: {t}"
            );
            assert!(
                t.get("inputSchema").is_some(),
                "tool missing inputSchema: {t}"
            );
        }
    }

    #[test]
    fn plugin_tool_http_is_loopback() {
        let base = plugin_tool_http_base();
        assert!(
            base.contains("127.0.0.1") || base.contains("localhost") || base.contains("[::1]"),
            "plugin_tool_http_base must target loopback: {base}"
        );
    }

    #[test]
    fn reply_serializes_numeric_id_verbatim() {
        let wire = serde_json::to_string(&reply(json!(7), json!({ "ok": true }))).unwrap();
        assert_eq!(
            wire, r#"{"jsonrpc":"2.0","id":7,"result":{"ok":true}}"#,
            "reply wire shape drifted: {wire}"
        );
    }

    #[test]
    fn reply_preserves_string_and_null_ids() {
        let s = serde_json::to_string(&reply(json!("abc"), json!(null))).unwrap();
        assert_eq!(s, r#"{"jsonrpc":"2.0","id":"abc","result":null}"#);
        let n = serde_json::to_string(&reply(json!(null), json!({}))).unwrap();
        assert_eq!(n, r#"{"jsonrpc":"2.0","id":null,"result":{}}"#);
    }

    #[test]
    fn error_reply_serializes_code_and_message() {
        let wire = serde_json::to_string(&error_reply(json!(3), -32601, "method not found: bogus"))
            .unwrap();
        assert_eq!(
            wire,
            r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32601,"message":"method not found: bogus"}}"#,
            "error_reply wire shape drifted: {wire}"
        );
        assert!(
            !wire.contains("\"result\""),
            "error must not contain result: {wire}"
        );
    }

    #[test]
    fn tool_names_hash_empty_differs_from_populated() {
        assert_ne!(tool_names_hash(&[]), tool_names_hash(&["host.detail"]));
        assert_eq!(tool_names_hash(&[]), tool_names_hash(&[]));
    }

    #[test]
    fn tool_names_hash_multiplicity_is_significant() {
        assert_ne!(tool_names_hash(&["a"]), tool_names_hash(&["a", "a"]));
    }

    #[test]
    fn core_tool_catalog_names_are_unique() {
        let cat = core_tool_catalog();
        let mut names: Vec<&str> = cat.iter().filter_map(|t| t["name"].as_str()).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(
            total,
            names.len(),
            "duplicate tool name in core_tool_catalog"
        );
    }

    #[test]
    fn core_tool_catalog_round_trips_as_json() {
        for t in &core_tool_catalog() {
            let s = serde_json::to_string(t).expect("catalog entry must serialize");
            assert!(s.starts_with('{'), "entry must be a JSON object: {s}");
            let round: JsonRpcValue =
                serde_json::from_str(&s).expect("catalog entry must re-parse");
            assert_eq!(&round, t, "catalog entry not round-trip stable");
        }
    }

    #[test]
    fn plugin_tool_http_base_has_https_scheme_and_port() {
        let base = plugin_tool_http_base();
        assert!(
            base.starts_with("https://"),
            "must be HTTPS loopback: {base}"
        );
        let port = base.rsplit(':').next().unwrap_or("");
        assert!(
            port.parse::<u16>().is_ok(),
            "loopback base must end in a numeric port: {base}"
        );
    }

    #[test]
    fn load_plugin_tool_rows_never_panics() {
        let _rows = load_plugin_tool_rows();
    }

    #[tokio::test]
    async fn dispatch_rejects_unknown_tool() {
        let cfg = Config::sandboxed();
        let err = dispatch("nope_not_a_tool", &json!({}), &cfg)
            .await
            .expect_err("unknown tool must error");
        let msg = err.to_string();
        assert!(
            msg.contains("unknown tool") && msg.contains("nope_not_a_tool"),
            "error must name the offending tool: {msg}"
        );
    }

    #[cfg(test)]
    async fn stable_catalog_and_version_versions() -> (Option<String>, Option<String>) {
        let mut prev_present = None;
        for _ in 0..8 {
            let cat = fetch_daemon_catalog().await.map(|(v, _)| v);
            let ver = daemon_version().await;
            let present = (cat.is_some(), ver.is_some());
            if prev_present == Some(present) {
                return (cat, ver);
            }
            prev_present = Some(present);
        }
        (
            fetch_daemon_catalog().await.map(|(v, _)| v),
            daemon_version().await,
        )
    }

    #[cfg(test)]
    async fn stable_signature_and_catalog_versions() -> (Option<String>, Option<String>) {
        let mut prev_present = None;
        for _ in 0..8 {
            let sig = catalog_signature().await.map(|(v, _)| v);
            let cat = fetch_daemon_catalog().await.map(|(v, _)| v);
            let present = (sig.is_some(), cat.is_some());
            if prev_present == Some(present) {
                return (sig, cat);
            }
            prev_present = Some(present);
        }
        (
            catalog_signature().await.map(|(v, _)| v),
            fetch_daemon_catalog().await.map(|(v, _)| v),
        )
    }

    #[tokio::test]
    async fn fetch_daemon_catalog_is_consistent_with_daemon_version() {
        ::model::ensure_crypto_provider();
        let (cat_ver, daemon_ver) = stable_catalog_and_version_versions().await;
        if let Some(version) = cat_ver {
            assert!(
                !version.is_empty(),
                "daemon catalog version must be non-empty"
            );
            assert_eq!(
                daemon_ver.as_deref(),
                Some(version.as_str()),
                "daemon_version must mirror fetch_daemon_catalog's version"
            );
        }
    }

    #[tokio::test]
    async fn catalog_signature_tracks_catalog_presence() {
        ::model::ensure_crypto_provider();
        let (sig_ver, cat_ver) = stable_signature_and_catalog_versions().await;
        assert_eq!(
            sig_ver.is_some(),
            cat_ver.is_some(),
            "signature availability must match catalog availability"
        );
        if let (Some(sig_ver), Some(cat_ver)) = (sig_ver, cat_ver) {
            assert_eq!(
                sig_ver, cat_ver,
                "signature version must match catalog version"
            );
        }
    }

    #[test]
    fn resolve_token_operator_none_when_no_env_token() {
        assert!(
            token_operator_from(None, None).is_none(),
            "no env token must resolve to no operator identity"
        );
    }

    #[test]
    fn resolve_token_operator_none_for_empty_token() {
        assert!(
            token_operator_from(Some(String::new()), None).is_none(),
            "empty ORCA_TOKEN must not resolve an operator"
        );
    }

    #[test]
    fn resolve_token_operator_falls_back_to_mcp_token_and_trims() {
        assert!(
            token_operator_from(None, Some("   ".to_owned())).is_none(),
            "whitespace-only ORCA_MCP_TOKEN must resolve to no operator"
        );
    }

    #[test]
    fn resolve_host_operator_none_when_session_file_missing() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("orca-mcp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        assert!(
            host_operator_under(&dir).is_none(),
            "missing session file must resolve to no operator"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_host_operator_none_for_empty_session_file() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("orca-mcp-test-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        std::fs::write(dir.join("session"), "   \n").expect("write blank session");
        assert!(
            host_operator_under(&dir).is_none(),
            "blank session id must resolve to no operator"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_host_operator_none_for_unknown_session_id() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("orca-mcp-test-bogus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        std::fs::write(dir.join("session"), "not-a-real-session-id").expect("write session");
        assert!(
            host_operator_under(&dir).is_none(),
            "unknown session id must resolve to no operator"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    fn wire_isolated_home(tag: &str) -> (db::Conn, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "orca-mcp-host-{tag}-{}-{}",
            std::process::id(),
            utils::time::now_millis_since_epoch()
        ));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        let conn = db::open_unencrypted(&dir.join("orca.db")).expect("open isolated db");
        (conn, dir)
    }

    fn in_isolated_db<R>(dir: &std::path::Path, f: impl FnOnce() -> R) -> R {
        db::with_thread_db_path(&dir.join("orca.db"), f)
    }

    fn unwire_isolated_home(dir: &std::path::Path) {
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn resolve_host_operator_returns_identity_for_active_session() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (conn, dir) = wire_isolated_home("ok");
        let created = utils::time::now_rfc3339();
        identities::users::insert(
            &conn,
            &identities::users::NewUser {
                id: "user-7",
                username: "carol",
                password_hash: "$hash$",
                role: "admin",
                now: &created,
            },
        )
        .expect("seed user");
        let future = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        auth::sessions::insert(&conn, "sess-abc", "user-7", &created, &future)
            .expect("seed session");
        std::fs::write(dir.join("session"), "sess-abc\n").expect("write session file");

        let id = in_isolated_db(&dir, || host_operator_under(&dir))
            .expect("active session must resolve an operator");
        assert_eq!(id.user_id, "user-7");
        assert_eq!(id.username, "carol");
        assert_eq!(id.role, "admin");

        let row = auth::sessions::find_active(&conn, "sess-abc")
            .unwrap()
            .expect("session still active");
        assert_ne!(row.expires_at, future, "touch must slide the expiry");

        unwire_isolated_home(&dir);
    }

    #[test]
    fn resolve_host_operator_none_for_expired_session() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (conn, dir) = wire_isolated_home("expired");
        let created = utils::time::now_rfc3339();
        identities::users::insert(
            &conn,
            &identities::users::NewUser {
                id: "user-9",
                username: "dave",
                password_hash: "$hash$",
                role: "admin",
                now: &created,
            },
        )
        .expect("seed user");
        auth::sessions::insert(
            &conn,
            "sess-old",
            "user-9",
            &created,
            "2000-01-01T00:00:00Z",
        )
        .expect("seed expired session");
        std::fs::write(dir.join("session"), "sess-old").expect("write session file");

        assert!(
            in_isolated_db(&dir, || host_operator_under(&dir)).is_none(),
            "expired session must not resolve an operator"
        );

        unwire_isolated_home(&dir);
    }

    #[test]
    fn core_tool_catalog_includes_plugin_declared_tools() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (conn, dir) = wire_isolated_home("plugincat");
        db::plugin_tools::upsert(
            &conn,
            db::plugin_tools::PluginScope {
                plugin_id: "pid",
                namespace: "myns",
            },
            db::plugin_tools::DeclaredTool {
                name: "dothing",
                description: "desc here",
                input_schema: r#"{"type":"object","properties":{"x":{"type":"string"}}}"#,
                sensitivity: "general",
            },
        )
        .expect("upsert plugin tool");

        let cat = in_isolated_db(&dir, core_tool_catalog);
        let entry = cat
            .iter()
            .find(|t| t["name"] == "myns.dothing")
            .expect("plugin tool must appear in catalog");
        assert_eq!(entry["description"], "desc here");
        assert_eq!(entry["inputSchema"]["properties"]["x"]["type"], "string");

        assert!(
            in_isolated_db(&dir, load_plugin_tool_rows)
                .iter()
                .any(|r| r.fq_name == "myns.dothing"),
            "seeded row must load from db"
        );

        unwire_isolated_home(&dir);
    }

    #[test]
    fn core_tool_catalog_plugin_rows_carry_the_declared_id() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut conn, dir) = wire_isolated_home("pluginid");
        let id = "019a5c1e-7b3a-7c4d-8e2f-0123456789ab";
        let decl = |name: &str, id: Option<&str>| {
            (
                format!("idns.{name}"),
                "d".to_owned(),
                "{}".to_owned(),
                "general".to_owned(),
                id.map(str::to_owned),
            )
        };
        db::plugin_tools::replace(
            &mut conn,
            "idpid",
            &[decl("with", Some(id)), decl("without", None)],
        )
        .expect("replace plugin tools");

        let cat = in_isolated_db(&dir, core_tool_catalog);
        let find = |n: &str| cat.iter().find(|t| t["name"] == n).expect("in catalog");
        assert_eq!(find("idns.with")["id"], id);
        assert!(find("idns.without").get("id").is_none());

        unwire_isolated_home(&dir);
    }

    #[test]
    fn core_tool_catalog_defaults_invalid_plugin_schema_to_object() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (conn, dir) = wire_isolated_home("badschema");
        db::plugin_tools::upsert(
            &conn,
            db::plugin_tools::PluginScope {
                plugin_id: "pid2",
                namespace: "badns",
            },
            db::plugin_tools::DeclaredTool {
                name: "broke",
                description: "d",
                input_schema: "not valid json{",
                sensitivity: "sensitive",
            },
        )
        .expect("upsert plugin tool with bad schema");

        let cat = in_isolated_db(&dir, core_tool_catalog);
        let entry = cat
            .iter()
            .find(|t| t["name"] == "badns.broke")
            .expect("entry present despite bad schema");
        assert_eq!(entry["inputSchema"], json!({ "type": "object" }));

        unwire_isolated_home(&dir);
    }

    fn jsonrpc_fixtures() -> (ToolCtx, ::mcp::client::McpPool, Config) {
        let cfg = Config::sandboxed();
        let ctx = build_tool_ctx(Arc::new(cfg.clone()));
        let pool = ::mcp::client::McpPool::new_with_db(cfg.db_path.clone(), &cfg.env);
        (ctx, pool, cfg)
    }

    #[tokio::test]
    async fn stdio_tools_call_secrets_put_passes_without_a_second_factor() {
        use auth as _;
        ::model::ensure_crypto_provider();
        let cfg = Config::sandboxed();
        let ctx = build_local_tool_ctx(Arc::new(cfg.clone()));
        assert!(!ctx.owner_cli());
        let pool = ::mcp::client::McpPool::new_with_db(cfg.db_path.clone(), &cfg.env);
        let mut reg = FederatedTools::default();
        let req = json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": "secrets.put", "arguments": { "name": "s", "value": "v", "dryRun": true } }
        });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: false,
                role: None,
                can_mutate: false,
            },
        )
        .await
        .expect("tools/call must reply");
        assert_eq!(resp["result"]["isError"], false, "{resp}");
    }

    #[tokio::test]
    async fn handle_jsonrpc_initialize_reports_server_info() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = FederatedTools::default();
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("initialize must reply");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["serverInfo"]["name"], "orca");
        assert_eq!(
            resp["result"]["serverInfo"]["version"],
            utils::build_info::version()
        );
        assert_eq!(resp["result"]["capabilities"]["tools"]["listChanged"], true);
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_list_serves_core_catalog_in_daemon() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = FederatedTools::default();
        let req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("tools/list must reply");
        let tools = resp["result"]["tools"]
            .as_array()
            .expect("tools must be an array");
        assert!(!tools.is_empty(), "in-daemon tools/list must be non-empty");
    }

    #[tokio::test]
    async fn handle_jsonrpc_unknown_method_is_minus_32601() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = FederatedTools::default();
        let req = json!({ "jsonrpc": "2.0", "id": 3, "method": "bogus/method" });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("unknown method must still reply with an error");
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn handle_jsonrpc_notification_returns_none() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = FederatedTools::default();
        let req = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await;
        assert!(resp.is_none(), "notification must not produce a reply");
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_list_hides_tools_above_the_callers_role() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let admin_tool = dispatch::names()
            .into_iter()
            .find(|n| dispatch::tool_roles::required_role(n) == "admin")
            .expect("an admin-gated tool is registered");
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let mut listed = Vec::new();
        for role in ["viewer", "admin"] {
            let resp = handle_jsonrpc(
                &req,
                &RpcContext {
                    tool_ctx: &ctx,
                    pool: &pool,
                    config: &cfg,
                },
                &mut FederatedTools::default(),
                RpcCaller {
                    in_daemon: true,
                    role: Some(role),
                    can_mutate: false,
                },
            )
            .await
            .expect("tools/list must reply");
            let names: Vec<String> = resp["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|t| str_field(t, "name").map(str::to_owned))
                .collect();
            listed.push(names.iter().any(|n| n == admin_tool));
        }
        assert_eq!(listed, [false, true]);
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_call_denies_when_role_insufficient() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = FederatedTools::default();
        let admin_tool = dispatch::names()
            .into_iter()
            .find(|n| dispatch::tool_roles::required_role(n) == "admin");
        let tool = admin_tool.expect("an admin-gated tool is registered");
        let req = json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": tool, "arguments": {} }
        });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("viewer"),
                can_mutate: false,
            },
        )
        .await
        .expect("tools/call must reply");
        assert_eq!(
            resp["error"]["code"], -32000,
            "insufficient role must yield an authz error, not a dispatch"
        );
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_call_unknown_matches_forbidden_below_admin() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let admin_tool = dispatch::names()
            .into_iter()
            .find(|n| dispatch::tool_roles::required_role(n) == "admin")
            .expect("an admin-gated tool is registered");
        let mut seen = Vec::new();
        for tool in [admin_tool, "nope_not_a_tool.x"] {
            let req = json!({
                "jsonrpc": "2.0", "id": 9, "method": "tools/call",
                "params": { "name": tool, "arguments": {} }
            });
            let resp = handle_jsonrpc(
                &req,
                &RpcContext {
                    tool_ctx: &ctx,
                    pool: &pool,
                    config: &cfg,
                },
                &mut FederatedTools::default(),
                RpcCaller {
                    in_daemon: true,
                    role: Some("viewer"),
                    can_mutate: false,
                },
            )
            .await
            .expect("tools/call must reply");
            let msg = resp["error"]["message"].as_str().unwrap_or_default();
            let generic = msg
                .replace(tool, "<tool>")
                .split(" (ref ")
                .next()
                .unwrap()
                .to_owned();
            seen.push((resp["error"]["code"].clone(), generic));
        }
        assert_eq!(seen[0].0, -32000, "{seen:?}");
        assert_eq!(seen[0], seen[1]);
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_call_refuses_a_blank_peer() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = FederatedTools::default();
        let tool = *dispatch::names()
            .first()
            .expect("a core tool is registered");
        let req = json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": { "name": tool, "arguments": { "peer": "  " } }
        });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("tools/call must reply");
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(text.contains("peer: a blank"), "{resp}");
    }

    const REMOTE_SYSTEM: &str = "0190a1b2-0000-7000-8000-000000000002";

    struct RosterExec;
    impl contract::RemoteExec for RosterExec {
        fn peers<'a, 'b>(
            &'a self,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<Vec<contract::PeerRef>>> + Send + 'b>>
        where
            'a: 'b,
            Self: 'b,
        {
            Box::pin(async {
                Ok(vec![contract::PeerRef {
                    id: REMOTE_SYSTEM.into(),
                    name: "there".into(),
                    is_local: false,
                }])
            })
        }
        fn exec<'a, 'b, 'c, 'd>(
            &'a self,
            peer: &'b str,
            tool: &'c str,
            args: JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<JsonRpcValue>> + Send + 'd>>
        where
            'a: 'd,
            'b: 'd,
            'c: 'd,
            Self: 'd,
        {
            let out = json!({ "peer": peer, "tool": tool, "args": args });
            Box::pin(async move { Ok(out) })
        }
    }

    fn call_text(resp: &JsonRpcValue) -> &str {
        resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_call_routes_unit_op_with_system_id() {
        ::model::ensure_crypto_provider();
        let (mut ctx, pool, cfg) = jsonrpc_fixtures();
        let remote: Arc<dyn contract::RemoteExec> = Arc::new(RosterExec);
        ctx.register_service(remote);
        let mut reg = FederatedTools::default();
        let req = json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": {
                "name": "routing_test_kind.list",
                "arguments": { "systemId": REMOTE_SYSTEM, "limit": 1 }
            }
        });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("tools/call must reply");
        assert_eq!(resp["result"]["isError"], false, "{resp}");
        let out: JsonRpcValue = serde_json::from_str(call_text(&resp)).expect("json text");
        assert_eq!(out["peer"], REMOTE_SYSTEM);
        assert_eq!(out["tool"], "routing_test_kind.list");
        assert_eq!(out["args"], json!({ "limit": 1 }));
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_call_rejects_system_id_on_static_tool() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = FederatedTools::default();
        let tool = dispatch::mcp_definitions()
            .into_iter()
            .find_map(|d| {
                let name = d["name"].as_str()?.to_owned();
                (dispatch::tool_exists(&name)
                    && d["inputSchema"]["properties"]["systemId"].is_null())
                .then_some(name)
            })
            .expect("a static tool without its own systemId field");
        let req = json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": { "name": tool, "arguments": { "systemId": REMOTE_SYSTEM } }
        });
        let resp = handle_jsonrpc(
            &req,
            &RpcContext {
                tool_ctx: &ctx,
                pool: &pool,
                config: &cfg,
            },
            &mut reg,
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("tools/call must reply");
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        assert!(
            call_text(&resp).contains("does not take systemId"),
            "{resp}"
        );
    }

    #[tokio::test]
    async fn call_core_tool_via_daemon_never_succeeds_for_unknown_tool() {
        ::model::ensure_crypto_provider();
        let res = call_core_tool_via_daemon("definitely_not_a_registered_tool", &json!({})).await;
        assert!(
            !matches!(res, Ok(Some(_))),
            "unknown core tool must never yield a success payload: {res:?}"
        );
    }
}
