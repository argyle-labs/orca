#![allow(clippy::disallowed_types)] // MCP JSON-RPC protocol — opaque tool args/results required
/// MCP stdio server — exposes orca tools to Claude Code via JSON-RPC 2.0.
///
/// Usage: orca mcp-serve
/// Register: claude mcp add orca-local -- orca mcp-serve
// Server-side tool-implementations moved to `crate::services::*` — only
// the MCP-protocol pieces (handlers, context7 federation, run_agent legacy
// static tool defs) stay here.
mod tools;
use ::mcp::context7;

use anyhow::Result;
use contract::ToolCtx;
use contract::config::Config;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};

pub fn build_tool_ctx(config: Arc<Config>) -> ToolCtx {
    let mut ctx = ToolCtx::new(config);
    // Host-addressing refresh hook: host.refresh tool calls into this to
    // trigger a fresh detect + persist before reading host_addressing rows.
    let host_refresh: Arc<dyn system::host::HostRefreshHook + Send + Sync> =
        Arc::new(system::host_identity::ServerHostRefreshHook);
    ctx.register_service(host_refresh);
    // Fleet fan-out hook: `system.update` with no `--id` (and its CLI alias
    // `orca update`) calls into the mesh-wide update fan-out through this seam.
    let fleet_update: Arc<dyn system::fleet::FleetUpdateHook + Send + Sync> =
        Arc::new(system::mesh::fleet_update::MeshFleetUpdateHook);
    ctx.register_service(fleet_update);
    // Peer transport for `cli::exec_remote` (orca-dispatch dispatches
    // remote_ok tools through whatever RemoteExec the host registers).
    system::mesh::register_host_transport(&mut ctx);
    // Mesh cluster roster — plugin-agnostic discovery used by
    // `system.list --snapshot` so the systems UI can group peers by cluster without
    // depending on a specific virtualization plugin. The installed service is
    // an aggregator that fans out across every roster provider registered in
    // `contract::cluster_roster` — contributed by a loaded cdylib plugin
    // (proxmox, …) through the loader's `cluster_roster` domain.
    let cluster_roster: Arc<dyn contract::ClusterRoster> =
        Arc::new(contract::cluster_roster::AggregateClusterRoster);
    ctx.register_service(cluster_roster);
    // Names the system a hostname or address passed as a system id belongs to;
    // reads this host's roster only when an args parse has already failed.
    let arg_hint: Arc<dyn contract::ArgRefusalHint> = Arc::new(system::system_id::SystemIdHint);
    ctx.register_service(arg_hint);
    // Everything is REMOTE_OK by default; install only the `local_only`
    // opt-outs as the denylist (reachability is default-allow, tightened per
    // tool via `local_only`, and separately gated by role).
    dispatch::remote_ok::install(dispatch::local_only_names());
    // Fold in the fixed diagnostics surface ops (not OrcaToolDefs): make
    // `diagnostics.repair` an admin + data-mutation op so delegated,
    // runtime-mutating repairs are gated like any other write.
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
    match resolve_host_operator().or_else(resolve_token_operator) {
        Some(id) => ctx.with_auth(id),
        None => ctx,
    }
}

/// Fallback operator identity for `mcp-serve` when there is no interactive
/// session on disk: present the admin bearer token supplied via `ORCA_TOKEN`
/// (or `ORCA_MCP_TOKEN`), resolved through the SAME `api_tokens` → replicated
/// `users` path as REST bearer auth. This is an explicit credential — the
/// operator must supply a valid admin token — so it does NOT violate the
/// "local DB access does not imply admin" rule that bars a `first_admin`
/// fallback. Without it, remote peer-dispatch over MCP cannot mint a signed
/// caller token and every admin mesh op refuses (see the mesh-admin-auth gap).
fn resolve_token_operator() -> Option<contract::CallerIdentity> {
    let token = std::env::var("ORCA_TOKEN")
        .ok()
        .or_else(|| std::env::var("ORCA_MCP_TOKEN").ok())?;
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    crate::serve::middleware::caller_from_token(token)
}

/// Resolve the host's ambient operator identity for minting signed caller
/// tokens on the CLI/MCP remote-dispatch path. Reads the on-disk session
/// written by `orca auth login` (see [[project-orca-login-local-auth]]),
/// validates it against `sessions`, and slides expiry by the CLI TTL.
/// Returns `None` when there is no active session — remote admin tools then
/// refuse with the recipient's normal zero-trust handling. No `first_admin`
/// fallback: local DB access does not imply admin.
fn resolve_host_operator() -> Option<contract::CallerIdentity> {
    let path = files::ops::orca_home()?.join("session");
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
        ::auth::auth::CLI_SESSION_TTL_SECS as u64,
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

/// Servers whose tools orca already exposes natively or that must not be proxied back.
/// - orca-local: orca itself — proxying would spawn a recursive child
const FEDERATION_SKIP: &[&str] = &["orca-local"];

pub async fn serve(config: &Config) -> Result<()> {
    // Reqwest is built with `rustls-no-provider`; without this the first HTTPS
    // client construction (e.g. on tools/list federation calls) panics with
    // "No provider set" and Claude Code sees zero tools. Mirrors `build_router`.
    ::model::ensure_crypto_provider();

    let pool = ::mcp::client::McpPool::new_with_db(config.db_path.clone());

    let config_arc = Arc::new(config.clone());
    let tool_ctx = build_local_tool_ctx(config_arc);

    // Maps exposed tool name → (server_name, internal_tool_name).
    // For universal-mapped tools: exposed name differs from internal name.
    // For pass-through tools: both names are the same.
    let mut tool_registry: HashMap<String, (String, String)> = HashMap::new();

    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();
    // Shared with the catalog-watcher task below, which pushes
    // `notifications/tools/list_changed` on the same stream — guard it so a
    // notification never interleaves a response mid-write.
    let out = Arc::new(tokio::sync::Mutex::new(tokio::io::BufWriter::new(stdout)));

    // Auto-refresh without a manual reconnect: watch the live daemon catalog and,
    // when it changes (a self-update added/removed tools), emit
    // `notifications/tools/list_changed`. The client re-requests tools/list, which
    // #136 already serves from the daemon — so new tools appear on their own.
    // Gated on `initialized` so we never notify before the handshake.
    let initialized = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let watch_out = Arc::clone(&out);
        let watch_init = Arc::clone(&initialized);
        tokio::spawn(async move {
            use std::sync::atomic::Ordering;
            // Seed the baseline so we only fire on a CHANGE after startup.
            let mut last_sig = catalog_signature().await;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                if !watch_init.load(Ordering::Relaxed) {
                    continue;
                }
                let sig = catalog_signature().await;
                // Only notify on a real change (ignore transient daemon-down Nones).
                if sig.is_some() && sig != last_sig {
                    last_sig = sig;
                    let mut note =
                        json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
                            .to_string();
                    note.push('\n');
                    // Best-effort: if the client pipe is gone the next response
                    // write will surface it; a dropped notification is harmless.
                    utils::framing::write_flush_locked(&watch_out, note.as_bytes())
                        .await
                        .ok();
                }
            }
        });
    }

    // Resilient read loop (#538 P1): a transient stdin read error must NOT
    // silently kill the bridge while the daemon stays healthy. Distinguish
    // clean EOF from recoverable errors, log every terminal path to stderr
    // (stdout is reserved for the JSON-RPC frame stream), and bound retries so
    // a persistently failing stdin can't hot-spin.
    tracing::info!("stdio MCP bridge: read loop started");
    let mut consecutive_errors: u32 = 0;
    loop {
        // `classify_read` owns the pure decision (unit-tested); the loop body
        // stays a thin shell for the impure parts (logging, backoff, break).
        let line = match classify_read(
            lines.next_line().await,
            &mut consecutive_errors,
            MAX_CONSECUTIVE_ERRORS,
        ) {
            ReadStep::Line(line) => line,
            ReadStep::Eof => {
                // True EOF — the client closed stdin. Clean shutdown.
                tracing::info!("stdio MCP bridge: stdin EOF, clean shutdown");
                break;
            }
            ReadStep::GiveUp(e) => {
                tracing::error!(error = %e, consecutive_errors, "stdio MCP bridge: stdin read-error threshold exceeded, terminating read loop");
                break;
            }
            ReadStep::Retry(e) => {
                tracing::warn!(error = %e, consecutive_errors, "stdio MCP bridge: recoverable stdin read error, retrying");
                // Brief backoff so a persistently failing stdin can't hot-spin.
                tokio::time::sleep(BACKOFF).await;
                continue;
            }
        };
        let line = line.trim().to_owned();
        if line.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };

        // `initialize` arms the catalog watcher; detect it before dispatch so
        // the stdio-only watcher stays wired without leaking that concern into
        // the shared (HTTP-reused) `handle_jsonrpc` seam.
        if req.get("method").and_then(Value::as_str) == Some("initialize")
            && req.get("id").is_some()
        {
            initialized.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        // stdio transport = the fragile mcp-serve child: `in_daemon = false`, so
        // tools/list + tools/call keep forwarding to the live daemon exactly as
        // before. RBAC role/can_mutate are unused on this path (the child holds
        // an admin ORCA_TOKEN and forwards to the daemon, which re-gates).
        let Some(response) = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &tool_ctx,
                pool: &pool,
                tool_registry: &mut tool_registry,
                config,
                in_daemon: false,
                caller_role: None,
                can_mutate: false,
            },
        )
        .await
        else {
            continue;
        };

        let mut payload = serde_json::to_string(&response)?;
        payload.push('\n');
        utils::framing::write_flush_locked(&out, payload.as_bytes()).await?;
    }

    Ok(())
}

#[derive(Debug)]
pub struct JsonRpcCall<'a> {
    pub tool_ctx: &'a ToolCtx,
    pub pool: &'a ::mcp::client::McpPool,
    pub tool_registry: &'a mut HashMap<String, (String, String)>,
    pub config: &'a Config,
    pub in_daemon: bool,
    pub caller_role: Option<&'a str>,
    pub can_mutate: bool,
}

pub async fn handle_jsonrpc(req: &Value, json_rpc_call: JsonRpcCall<'_>) -> Option<Value> {
    let JsonRpcCall {
        tool_ctx,
        pool,
        tool_registry,
        config,
        in_daemon,
        caller_role,
        can_mutate,
    } = json_rpc_call;
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req["method"].as_str().unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    // MCP notifications (no id) are fire-and-forget — replying would break the
    // protocol; `?` short-circuits to None so the caller emits no response.
    req.get("id")?;

    let response = match method {
        "initialize" => {
            // In-daemon we ARE the live binary, so use the compiled-in version;
            // the stdio child prefers the daemon's reported version (a long-lived
            // bridge outlives self-updates) and falls back to compiled-in.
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
        "ping" => reply(id, json!({})),
        "tools/list" => {
            // In-daemon: serve the in-process catalog directly. Stdio: prefer the
            // LIVE daemon's catalog (falling back to compiled-in) so a stale child
            // projects the daemon's current surface, not its own frozen inventory.
            let all_orca: Vec<Value> = if in_daemon {
                core_tool_catalog()
            } else {
                match fetch_daemon_catalog().await {
                    Some((_version, tools)) => tools,
                    None => core_tool_catalog(),
                }
            };

            let orca_names: std::collections::HashSet<&str> =
                all_orca.iter().filter_map(|t| t["name"].as_str()).collect();

            // Discover tools from federated servers, skipping orca-local
            let external = pool.all_tools_filtered(FEDERATION_SKIP).await;

            tool_registry.clear();
            for tool in &external {
                let name = tool["name"].as_str().unwrap_or("");
                let server = tool["server"].as_str().unwrap_or("");
                let alias = tool["alias"].as_str().unwrap_or(name);
                if !name.is_empty() && !server.is_empty() && !orca_names.contains(name) {
                    tool_registry.insert(name.to_owned(), (server.to_owned(), alias.to_owned()));
                }
            }

            let mut all_tools = all_orca;
            for mut tool in external {
                let name = tool
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if tool_registry.contains_key(&name) {
                    if let Some(obj) = tool.as_object_mut() {
                        obj.remove("server");
                        obj.remove("alias");
                    }
                    all_tools.push(tool);
                }
            }

            if in_daemon {
                all_tools.retain(|t| {
                    crate::serve::middleware::mcp_tool_role_allows(
                        t["name"].as_str().unwrap_or(""),
                        caller_role,
                        can_mutate,
                    )
                });
            }

            reply(id, json!({ "tools": all_tools }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = &params["arguments"];

            // SECURITY: the HTTP `/api/mcp` route hides the tool name from the
            // path-keyed `require_tool_role` middleware, so re-apply the identical
            // per-tool RBAC here before dispatching anything in-process.
            // Below admin, an unknown name is refused exactly like a forbidden
            // one so a caller cannot enumerate which tools exist.
            if in_daemon {
                let unknown = dispatch::tool_roles::known_role(name).is_none()
                    && !tool_registry.contains_key(name);
                let detail = if unknown && crate::serve::middleware::below_admin(caller_role) {
                    Some("unknown tool".to_owned())
                } else if !crate::serve::middleware::mcp_tool_role_allows(
                    name,
                    caller_role,
                    can_mutate,
                ) {
                    let required = dispatch::tool_roles::required_role(name);
                    Some(format!("requires role '{required}'"))
                } else {
                    None
                };
                if let Some(detail) = detail {
                    return Some(error_reply(
                        id,
                        -32000,
                        &utils::refusal::deny(name, &detail),
                    ));
                }
            }

            if let Some((server_name, internal_name)) = tool_registry.get(name).cloned() {
                // Route to the owning federated server using the internal tool name
                match pool.get_or_connect(&server_name).await {
                    Err(e) => reply(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": format!("Error connecting to {server_name}: {e}") }],
                            "isError": true
                        }),
                    ),
                    Ok(client) => {
                        let cid = id.to_string();
                        match client.call_tool(&internal_name, args.clone(), &cid).await {
                            Ok(result) => reply(id, result),
                            Err(e) => {
                                let msg = e.to_string();
                                if msg.contains("MCP server closed") {
                                    pool.evict(&server_name).await;
                                }
                                reply(
                                    id,
                                    json!({
                                        "content": [{ "type": "text", "text": format!("Error: {msg}") }],
                                        "isError": true
                                    }),
                                )
                            }
                        }
                    }
                }
            } else if dispatch::tool_exists(name)
                || (in_daemon && dispatch::dispatchable(name, args))
            {
                // Ambient-input overlay — the MCP equivalent of REST's
                // header extraction in `http_dispatch`. JSON-RPC has no
                // header/flag channel for a tool call, so peer-dispatch and
                // correlation-id ride as reserved keys inside `arguments`.
                // Strip them and fold onto a per-call ctx clone (base ctx
                // stays immutable across concurrent calls) so the universal
                // macro peer-dispatch stanza fires for every remote_ok tool.
                let (clean_args, peer, correlation_id) = match dispatch::take_ambient(args.clone())
                {
                    Ok(ambient) => ambient,
                    Err(e) => {
                        return Some(reply(
                            id,
                            json!({ "content": [{ "type": "text", "text": format!("Error: {e}") }], "isError": true }),
                        ));
                    }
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
                // MCP wants text — Value::String passes through, structs pretty-print.
                match dispatch::dispatch(name, clean_args, ctx_ref).await {
                    Ok(value) => reply(id, tool_ok_result(value)),
                    Err(e) => reply(id, tool_error_result(&e)),
                }
            } else if in_daemon {
                // In-process: this tool isn't a plugin, federated, or registry
                // tool — go straight to legacy federation dispatch (context7).
                // No loopback forward: we ARE the daemon.
                match dispatch(name, args, config).await {
                    Ok(text) => reply(
                        id,
                        json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                    ),
                    Err(e) => reply(
                        id,
                        json!({ "content": [{ "type": "text", "text": format!("Error: {e}") }], "isError": true }),
                    ),
                }
            } else {
                // Not in THIS (possibly stale) child's in-process registry.
                // The live daemon may have gained this tool since the bridge
                // launched — forward there first. Only if the daemon also
                // doesn't know it do we fall through to legacy federation
                // dispatch (context7).
                match call_core_tool_via_daemon(name, args).await {
                    Ok(Some(result)) => reply(
                        id,
                        json!({
                            "content": [{
                                "type": "text",
                                "text": serde_json::to_string(&result).unwrap_or_default()
                            }],
                            "isError": false,
                            "structuredContent": result,
                        }),
                    ),
                    Ok(None) => {
                        // Legacy dispatch for tools not on the registry at all.
                        match dispatch(name, args, config).await {
                            Ok(text) => reply(
                                id,
                                json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                            ),
                            Err(e) => reply(
                                id,
                                json!({ "content": [{ "type": "text", "text": format!("Error: {e}") }], "isError": true }),
                            ),
                        }
                    }
                    Err(e) => reply(id, tool_error_result(&e)),
                }
            }
        }
        _ => error_reply(id, -32601, &format!("method not found: {method}")),
    };
    Some(response)
}

/// A cheap fingerprint of the live daemon catalog: `(version, hash-of-tool-names)`.
/// The watcher compares successive signatures to decide whether to push a
/// `tools/list_changed`. `None` when the daemon is unreachable (treated as "no
/// change" so a transient outage doesn't spam notifications).
async fn catalog_signature() -> Option<(String, u64)> {
    let (version, tools) = fetch_daemon_catalog().await?;
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    Some((version, tool_names_hash(&names)))
}

/// Order-independent hash of a tool-name set. Two catalogs with the same names
/// in any order hash equal; adding/removing a tool changes the hash.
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

// ── Plugin tool bridge ────────────────────────────────────────────────────────
//
// `mcp-serve` is a stdio child process spawned by Claude — distinct from the
// orca daemon, so it cannot share the in-process `PluginRegistry`. Plugin tool
// declarations are read from orca.db (cheap, no IPC); calls go through the
// daemon's `/api/v1/{name}` route, which dispatches via the registry.

const PLUGIN_TOOL_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(35);

/// Loopback base URL for plugin-tool HTTP dispatch. Read fresh from env
/// so an operator override (`ORCA_HTTPS_PORT=…`) takes effect without
/// recompiling. Cheap (pure env parse).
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

/// The orca-core tool catalog (registry-derived + not-yet-migrated static +
/// plugin-declared), WITHOUT federated servers. Shared by two callers:
///   1. the daemon's `/api/mcp/catalog` handler (fresh binary — authoritative);
///   2. this stdio child's `tools/list`, as the fallback when the daemon is
///      unreachable.
///
/// This is the seam that un-pins the MCP bridge: a long-lived `mcp-serve`
/// child normally serves ITS OWN compiled inventory, so tools added by a
/// self-update never appear until the child is restarted. `tools/list` now
/// prefers the daemon's copy of this list (via `fetch_daemon_catalog`), so a
/// stale child projects the live daemon's surface instead of its frozen one.
#[must_use]
pub fn core_tool_catalog() -> Vec<Value> {
    let registry_defs = dispatch::mcp_definitions();
    let registry_names: std::collections::HashSet<String> = registry_defs
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();

    let mut all_orca: Vec<Value> = registry_defs;
    // Static tools not yet migrated to the registry.
    if let Some(arr) = tools::tool_defs().as_array() {
        for t in arr {
            if t["name"]
                .as_str()
                .is_none_or(|n| !registry_names.contains(n))
            {
                all_orca.push(t.clone());
            }
        }
    }
    // Plugin-declared tools (`<plugin_id>.<tool>`) from orca.db.
    for row in load_plugin_tool_rows() {
        let schema: Value =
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

/// GET the running daemon's live MCP catalog (`{version, tools}`). Returns
/// `None` on any transport/auth failure so callers fall back to the compiled-in
/// `core_tool_catalog()`. This is what keeps a stale `mcp-serve` child honest.
async fn fetch_daemon_catalog() -> Option<(String, Vec<Value>)> {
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
    let payload: Value = resp.json().ok()?;
    let version = payload.get("version").and_then(Value::as_str)?.to_owned();
    let tools = payload.get("tools").and_then(Value::as_array)?.clone();
    Some((version, tools))
}

/// The live daemon's reported version, or `None` if it can't be reached.
async fn daemon_version() -> Option<String> {
    fetch_daemon_catalog().await.map(|(v, _)| v)
}

/// Forward a core (non-plugin, non-federated) tool call to the daemon's
/// `/api/v1/{name}` REST surface — the SAME registry this stdio child would
/// dispatch in-process, but executed by the LIVE binary. Used for tools this
/// (possibly stale) child does not recognize locally, so a self-update's new
/// tools are callable without a bridge restart.
///
/// Returns `Ok(None)` when the daemon also doesn't know the tool (so the caller
/// can fall through to legacy federation dispatch), `Ok(Some(result))` on
/// success, and `Err` on transport failure.
async fn call_core_tool_via_daemon(name: &str, args: &Value) -> Result<Option<Value>> {
    use anyhow::Context;
    let url = format!("{}/api/v1/{name}", plugin_tool_http_base());
    let token = auth::loopback_token::get()
        .map(ToOwned::to_owned)
        .or_else(auth::loopback_token::read_from_disk)
        .context("loopback token unavailable — is the daemon running?")?;
    // Forward args verbatim: the daemon's `http_dispatch` performs the same
    // ambient-peer / correlation-id overlay this child would, off the body.
    let resp = auth::loopback_token::loopback_only_request("POST", &url)?
        .bearer(token)
        .json(args)
        .timeout(PLUGIN_TOOL_CALL_TIMEOUT)
        .max_body(usize::MAX)
        .send_raw()
        .await
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status;
    let payload: Value =
        serde_json::from_slice(&resp.body).context("tool response was not JSON")?;
    if (200..300).contains(&status) {
        return Ok(Some(payload));
    }
    // A `tool.unknown` from the daemon means fall through to legacy dispatch.
    let code = payload.get("code").and_then(Value::as_str).unwrap_or("");
    let kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
    if status == 404 || code == "tool.unknown" || kind == "not_found" {
        return Ok(None);
    }
    if let Some(oe) = structured_daemon_error(&payload) {
        return Err(oe.into());
    }
    let msg = payload
        .get("message")
        .or_else(|| payload.get("error"))
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    anyhow::bail!("tool '{name}' failed ({status}): {msg}");
}

/// A daemon error body that carries a remediation, rebuilt so the MCP reply
/// can return it as `structuredContent` instead of flattening it to text.
fn structured_daemon_error(payload: &Value) -> Option<contract::OrcaError> {
    payload.get("remediation")?;
    serde_json::from_value(payload.clone()).ok()
}

/// The `tools/call` result for a successful tool. Follow-up steps under
/// `actionRequired` also ride as `structuredContent` so agents relay them intact.
fn tool_ok_result(value: Value) -> Value {
    let text = dispatch::value_to_text(&value);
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

/// The `tools/call` result for a failed tool. A classified error with a
/// remediation also rides as `structuredContent` (kind, code, remediation).
fn tool_error_result(e: &anyhow::Error) -> Value {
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

// Context7 federation dispatch. All other tools flow through
// `orca_dispatch`'s inventory and never reach this match.
async fn dispatch(name: &str, args: &Value, config: &Config) -> Result<String> {
    match name {
        "resolve_library" | "get_library_docs" => {
            context7::proxy_context7(name, args, config).await
        }
        _ => anyhow::bail!("unknown tool: {name}"),
    }
}

/// Bound retries so a persistently failing stdin can't kill the bridge on a
/// single transient error — but also can't hot-spin forever (#538 P1).
const MAX_CONSECUTIVE_ERRORS: u32 = 5;
/// Brief backoff between recoverable stdin read errors to avoid a busy-loop.
const BACKOFF: std::time::Duration = std::time::Duration::from_millis(50);

/// Next action for the resilient stdin read loop.
enum ReadStep {
    Line(String),
    Eof,
    /// Recoverable read error (streak below threshold); carries the error text.
    Retry(String),
    /// Read-error threshold exceeded; carries the error text.
    GiveUp(String),
}

/// Pure decision for the read loop: maps a read outcome to the next step and
/// updates the consecutive-error streak. Extracted so the retry/EOF policy is
/// unit-testable without real stdin, async, or timing.
fn classify_read<E: std::fmt::Display>(
    outcome: Result<Option<String>, E>,
    consecutive: &mut u32,
    max: u32,
) -> ReadStep {
    match outcome {
        Ok(Some(line)) => {
            // Any successful read clears the transient-error streak.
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

fn reply(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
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
        // A successful read must clear the accumulated error streak.
        let ok: Result<Option<String>, std::io::Error> = Ok(Some("hi".into()));
        let ReadStep::Line(l) = classify_read(ok, &mut consecutive, 5) else {
            panic!("expected Line");
        };
        assert_eq!(l, "hi");
        assert_eq!(consecutive, 0);
    }

    #[test]
    fn classify_read_threshold_boundary() {
        // max-1 consecutive errors still retries; the max-th gives up (>= 5).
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
        // EOF is a clean shutdown regardless of prior errors — never Retry.
        let mut consecutive = 4;
        let eof: Result<Option<String>, std::io::Error> = Ok(None);
        assert!(matches!(
            classify_read(eof, &mut consecutive, 5),
            ReadStep::Eof
        ));
    }

    #[test]
    fn federation_skip_excludes_orca_local() {
        // Proxying orca-local back through federation would spawn a recursive
        // mcp-serve child. The skip list is the sole guard against that.
        assert!(
            FEDERATION_SKIP.contains(&"orca-local"),
            "orca-local must be in the federation skip list to avoid recursion"
        );
    }

    #[test]
    fn build_tool_ctx_installs_dispatch_surface() {
        // build_tool_ctx wires the role/mutation/remote-ok tables and registers
        // the host/remote/cluster services. After it runs, the dispatch
        // inventory must be populated (the tables it installs are process-global).
        let cfg = Arc::new(Config::load().expect("config load"));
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
        // Reordering the same set must not trigger a spurious list_changed.
        assert_eq!(
            tool_names_hash(&["a", "b", "c"]),
            tool_names_hash(&["c", "a", "b"])
        );
        // Adding a tool (the self-update case) must change the signature.
        assert_ne!(
            tool_names_hash(&["a", "b"]),
            tool_names_hash(&["a", "b", "storage.mount.create"])
        );
    }

    #[test]
    fn core_tool_catalog_entries_are_well_formed() {
        // The daemon serves this to the stdio bridge; every entry must carry a
        // name + inputSchema so tools/list is a valid MCP catalog. (Federation
        // is merged client-side and is intentionally absent here.)
        let cat = core_tool_catalog();
        assert!(!cat.is_empty(), "registry should yield at least one tool");
        for t in &cat {
            assert!(
                t.get("name").and_then(Value::as_str).is_some(),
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
        // The dispatch base must stay loopback regardless of which port the
        // operator overrode — it's the same-process daemon, not a peer.
        let base = plugin_tool_http_base();
        assert!(
            base.contains("127.0.0.1") || base.contains("localhost") || base.contains("[::1]"),
            "plugin_tool_http_base must target loopback: {base}"
        );
    }

    // ── JSON-RPC framing: assert on the serialized wire bytes, not Value
    // indexing — the client parses a UTF-8 string, so that is the real
    // contract. ────────────────────────────────────────────────────────────

    #[test]
    fn reply_serializes_numeric_id_verbatim() {
        let wire = serde_json::to_string(&reply(json!(7), json!({ "ok": true }))).unwrap();
        // JSON-RPC 2.0 envelope, numeric id preserved (not stringified), and
        // the result nested under `result`.
        assert_eq!(
            wire, r#"{"jsonrpc":"2.0","id":7,"result":{"ok":true}}"#,
            "reply wire shape drifted: {wire}"
        );
    }

    #[test]
    fn reply_preserves_string_and_null_ids() {
        let s = serde_json::to_string(&reply(json!("abc"), json!(null))).unwrap();
        assert_eq!(s, r#"{"jsonrpc":"2.0","id":"abc","result":null}"#);
        // A null id is legal (matches the request's missing/None id fallback in
        // the serve loop) and must serialize as JSON null, never the string
        // "null".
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
        // An error reply must never carry a `result` member — the two are
        // mutually exclusive in JSON-RPC 2.0.
        assert!(
            !wire.contains("\"result\""),
            "error must not contain result: {wire}"
        );
    }

    #[test]
    fn tool_names_hash_empty_differs_from_populated() {
        // The watcher seeds an empty baseline; the first real catalog must read
        // as a change.
        assert_ne!(tool_names_hash(&[]), tool_names_hash(&["host.detail"]));
        // Two independent empty sets hash equal (stable baseline).
        assert_eq!(tool_names_hash(&[]), tool_names_hash(&[]));
    }

    #[test]
    fn tool_names_hash_multiplicity_is_significant() {
        // Multiset semantics: a duplicated name is not the same as a single
        // one. Real catalogs never duplicate, but the hash must not silently
        // collapse them (which could mask a malformed catalog).
        assert_ne!(tool_names_hash(&["a"]), tool_names_hash(&["a", "a"]));
    }

    #[test]
    fn core_tool_catalog_names_are_unique() {
        // The daemon merges federation on top of this list keyed by name; a
        // duplicate here would let one entry shadow another. Registry, static,
        // and plugin sources must not collide.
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
        // Every entry is emitted verbatim into `tools/list`; each must be
        // serializable (no NaN/invalid) and re-parseable — the bridge writes
        // these straight to the wire.
        for t in &core_tool_catalog() {
            let s = serde_json::to_string(t).expect("catalog entry must serialize");
            assert!(s.starts_with('{'), "entry must be a JSON object: {s}");
            let round: Value = serde_json::from_str(&s).expect("catalog entry must re-parse");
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
        // A concrete port must be present so the URL is dialable.
        let port = base.rsplit(':').next().unwrap_or("");
        assert!(
            port.parse::<u16>().is_ok(),
            "loopback base must end in a numeric port: {base}"
        );
    }

    #[test]
    fn load_plugin_tool_rows_never_panics() {
        // Robustness: a missing/locked db must degrade to an empty list, not a
        // panic — the bridge falls back to the registry-only catalog.
        let _rows = load_plugin_tool_rows();
    }

    #[tokio::test]
    async fn dispatch_rejects_unknown_tool() {
        // Legacy context7 federation dispatch only knows two names; anything
        // else must error out (never silently succeed) without touching the
        // network.
        let cfg = Config::load().expect("config load");
        let err = dispatch("nope_not_a_tool", &json!({}), &cfg)
            .await
            .expect_err("unknown tool must error");
        let msg = err.to_string();
        assert!(
            msg.contains("unknown tool") && msg.contains("nope_not_a_tool"),
            "error must name the offending tool: {msg}"
        );
    }

    // Take a paired (catalog, daemon_version) observation that is internally
    // stable: because both are independent live probes of the same daemon, a
    // reachability transition *between* the two calls would produce an
    // inconsistent snapshot. Re-read until two consecutive snapshots agree on
    // availability (a window with no transition), so the caller asserts the real
    // invariant against a coherent observation rather than a torn one. Returns
    // the stable snapshot; the invariant assertions themselves are NOT relaxed.
    // Version-only projections of the three live daemon probes, so callers can
    // assert the real invariants without naming the catalog's opaque payload
    // type. Returns each probe's version string (None when the probe found no
    // daemon).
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
        // Daemon-independent invariant: whatever the environment (daemon up or
        // down), a returned catalog must carry a non-empty version and its
        // version must equal what `daemon_version` reports from the same seam.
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
        // The watcher only fires on a real change; a signature is present iff a
        // catalog is fetchable, so the two seams must agree on availability.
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
        // With neither ORCA_TOKEN nor ORCA_MCP_TOKEN set, the `?` on the env
        // lookup short-circuits to None — the MCP bridge then falls back to the
        // recipient's normal zero-trust handling rather than fabricating an
        // identity. (nextest runs each test in its own process, so mutating the
        // env here cannot race other tests.)
        unsafe {
            std::env::remove_var("ORCA_TOKEN");
            std::env::remove_var("ORCA_MCP_TOKEN");
        }
        assert!(
            resolve_token_operator().is_none(),
            "no env token must resolve to no operator identity"
        );
    }

    #[test]
    fn resolve_token_operator_none_for_empty_token() {
        // An explicitly-set but blank ORCA_TOKEN must be rejected (trim → empty
        // → None), never treated as a valid credential.
        unsafe {
            std::env::set_var("ORCA_TOKEN", "");
            std::env::remove_var("ORCA_MCP_TOKEN");
        }
        assert!(
            resolve_token_operator().is_none(),
            "empty ORCA_TOKEN must not resolve an operator"
        );
        unsafe {
            std::env::remove_var("ORCA_TOKEN");
        }
    }

    #[test]
    fn resolve_token_operator_falls_back_to_mcp_token_and_trims() {
        // When ORCA_TOKEN is unset the resolver falls back to ORCA_MCP_TOKEN;
        // a whitespace-only value trims to empty and yields None (exercising
        // both the `or_else` fallback and the emptiness guard).
        unsafe {
            std::env::remove_var("ORCA_TOKEN");
            std::env::set_var("ORCA_MCP_TOKEN", "   ");
        }
        assert!(
            resolve_token_operator().is_none(),
            "whitespace-only ORCA_MCP_TOKEN must resolve to no operator"
        );
        unsafe {
            std::env::remove_var("ORCA_MCP_TOKEN");
        }
    }

    #[test]
    fn resolve_host_operator_none_when_session_file_missing() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // With ORCA_HOME pointed at an empty dir there is no `session` file, so
        // `std::fs::read_to_string` fails and the `?` short-circuits to None —
        // no ambient operator is fabricated from mere local state.
        let dir = std::env::temp_dir().join(format!("orca-mcp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        unsafe {
            std::env::set_var("ORCA_HOME", &dir);
        }
        assert!(
            resolve_host_operator().is_none(),
            "missing session file must resolve to no operator"
        );
        unsafe {
            std::env::remove_var("ORCA_HOME");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_host_operator_none_for_empty_session_file() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A present-but-blank `session` file trims to empty and must be rejected
        // (never treated as a valid session id) before any db lookup.
        let dir = std::env::temp_dir().join(format!("orca-mcp-test-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        std::fs::write(dir.join("session"), "   \n").expect("write blank session");
        unsafe {
            std::env::set_var("ORCA_HOME", &dir);
        }
        assert!(
            resolve_host_operator().is_none(),
            "blank session id must resolve to no operator"
        );
        unsafe {
            std::env::remove_var("ORCA_HOME");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_host_operator_none_for_unknown_session_id() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A non-empty but bogus session id is looked up in `sessions` and finds
        // no active row (or the db can't be opened at all), so the resolver
        // still yields None — never an identity for an unrecognized session.
        let dir = std::env::temp_dir().join(format!("orca-mcp-test-bogus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        std::fs::write(dir.join("session"), "not-a-real-session-id").expect("write session");
        unsafe {
            std::env::set_var("ORCA_HOME", &dir);
        }
        assert!(
            resolve_host_operator().is_none(),
            "unknown session id must resolve to no operator"
        );
        unsafe {
            std::env::remove_var("ORCA_HOME");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    // Build an isolated on-disk db + orca-home under a unique temp dir, wired
    // through ORCA_DB_PATH (so `db::open_default` targets it) and ORCA_HOME (so
    // `files::ops::orca_home` resolves the `session` file there). Returns the
    // opened connection and the home dir; caller seeds rows and writes the
    // `session` file. nextest's process-per-test isolation makes the env set
    // race-free.
    fn wire_isolated_home(tag: &str) -> (db::Conn, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "orca-mcp-host-{tag}-{}-{}",
            std::process::id(),
            utils::time::now_millis_since_epoch()
        ));
        std::fs::create_dir_all(&dir).expect("mk tmp home");
        let db_path = dir.join("orca.db");
        unsafe {
            std::env::set_var("ORCA_DB_PATH", &db_path);
            std::env::set_var("ORCA_HOME", &dir);
        }
        let conn = db::open_default().expect("open isolated db");
        (conn, dir)
    }

    fn unwire_isolated_home(dir: &std::path::Path) {
        unsafe {
            std::env::remove_var("ORCA_DB_PATH");
            std::env::remove_var("ORCA_HOME");
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn resolve_host_operator_returns_identity_for_active_session() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Happy path: a present `session` file whose id maps to a non-expired,
        // non-revoked row must yield the joined user's identity (user_id /
        // username / role), and the resolver slides the session's expiry.
        let (conn, dir) = wire_isolated_home("ok");
        let created = utils::time::now_rfc3339();
        identities::users::insert(&conn, "user-7", "carol", "$hash$", "admin", &created)
            .expect("seed user");
        let future = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        auth::sessions::insert(&conn, "sess-abc", "user-7", &created, &future)
            .expect("seed session");
        std::fs::write(dir.join("session"), "sess-abc\n").expect("write session file");

        let id = resolve_host_operator().expect("active session must resolve an operator");
        assert_eq!(id.user_id, "user-7");
        assert_eq!(id.username, "carol");
        assert_eq!(id.role, "admin");

        // Expiry slid forward by the CLI TTL (was `future`, now well beyond it).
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
        // A session row whose `expires_at` is in the past must be rejected by the
        // wall-clock guard (`exp_parsed <= now`) even though it is non-revoked
        // and present on disk.
        let (conn, dir) = wire_isolated_home("expired");
        let created = utils::time::now_rfc3339();
        identities::users::insert(&conn, "user-9", "dave", "$hash$", "admin", &created)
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
            resolve_host_operator().is_none(),
            "expired session must not resolve an operator"
        );

        unwire_isolated_home(&dir);
    }

    #[test]
    fn core_tool_catalog_includes_plugin_declared_tools() {
        let _home_guard = ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A plugin-declared row in orca.db must surface in the catalog as an
        // `<namespace>.<name>` entry carrying the plugin's description and its
        // parsed input schema — this is the plugin bridge's slice of tools/list.
        let (conn, dir) = wire_isolated_home("plugincat");
        db::plugin_tools::upsert(
            &conn,
            "pid",
            "myns",
            "dothing",
            "desc here",
            r#"{"type":"object","properties":{"x":{"type":"string"}}}"#,
            "general",
        )
        .expect("upsert plugin tool");

        let cat = core_tool_catalog();
        let entry = cat
            .iter()
            .find(|t| t["name"] == "myns.dothing")
            .expect("plugin tool must appear in catalog");
        assert_eq!(entry["description"], "desc here");
        assert_eq!(entry["inputSchema"]["properties"]["x"]["type"], "string");

        assert!(
            load_plugin_tool_rows()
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

        let cat = core_tool_catalog();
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
        // A plugin row whose stored input_schema is not valid JSON must not
        // break the catalog: the entry falls back to a bare `{"type":"object"}`
        // schema so tools/list stays a valid MCP catalog.
        let (conn, dir) = wire_isolated_home("badschema");
        db::plugin_tools::upsert(
            &conn,
            "pid2",
            "badns",
            "broke",
            "d",
            "not valid json{",
            "sensitive",
        )
        .expect("upsert plugin tool with bad schema");

        let cat = core_tool_catalog();
        let entry = cat
            .iter()
            .find(|t| t["name"] == "badns.broke")
            .expect("entry present despite bad schema");
        assert_eq!(entry["inputSchema"], json!({ "type": "object" }));

        unwire_isolated_home(&dir);
    }

    // ── handle_jsonrpc (shared stdio + HTTP dispatch seam) ──────────────────

    // Build the collaborators handle_jsonrpc needs without a running daemon.
    fn jsonrpc_fixtures() -> (ToolCtx, ::mcp::client::McpPool, Config) {
        let cfg = Config::load().expect("config load");
        let ctx = build_tool_ctx(Arc::new(cfg.clone()));
        let pool = ::mcp::client::McpPool::new_with_db(cfg.db_path.clone());
        (ctx, pool, cfg)
    }

    #[tokio::test]
    async fn stdio_tools_call_secrets_put_passes_without_a_second_factor() {
        // secrets.put doesn't opt into `second_factor = true` — no 2FA
        // enrollment exists yet, so requiring it would lock every super-admin
        // out. Role alone (asserted elsewhere) still gates it.
        use auth as _;
        ::model::ensure_crypto_provider();
        let cfg = Config::load().expect("config load");
        let ctx = build_local_tool_ctx(Arc::new(cfg.clone()));
        assert!(!ctx.owner_cli());
        let pool = ::mcp::client::McpPool::new_with_db(cfg.db_path.clone());
        let mut reg = HashMap::new();
        let req = json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": "secrets.put", "arguments": { "name": "s", "value": "v", "dryRun": true } }
        });
        let resp = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: false,
                caller_role: None,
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
        let mut reg = HashMap::new();
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
        // in_daemon=true so version is the compiled-in one (no daemon probe).
        let resp = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("admin"),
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
        let mut reg = HashMap::new();
        let req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        let resp = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("tools/list must reply");
        let tools = resp["result"]["tools"]
            .as_array()
            .expect("tools must be an array");
        // In-daemon path serves the in-process catalog directly (non-empty).
        assert!(!tools.is_empty(), "in-daemon tools/list must be non-empty");
    }

    #[tokio::test]
    async fn handle_jsonrpc_unknown_method_is_minus_32601() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = HashMap::new();
        let req = json!({ "jsonrpc": "2.0", "id": 3, "method": "bogus/method" });
        let resp = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("admin"),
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
        let mut reg = HashMap::new();
        // No `id` → notification → fire-and-forget, no reply.
        let req = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        let resp = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("admin"),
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
                JsonRpcCall {
                    tool_ctx: &ctx,
                    pool: &pool,
                    tool_registry: &mut HashMap::new(),
                    config: &cfg,
                    in_daemon: true,
                    caller_role: Some(role),
                    can_mutate: false,
                },
            )
            .await
            .expect("tools/list must reply");
            let names: Vec<String> = resp["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|t| t["name"].as_str().map(str::to_owned))
                .collect();
            listed.push(names.iter().any(|n| n == admin_tool));
        }
        assert_eq!(listed, [false, true]);
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_call_denies_when_role_insufficient() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = HashMap::new();
        // Pick a real admin-gated tool from the role table so the RBAC re-check
        // fires; a viewer role with no mutate opt-in must be rejected (-32000).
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
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("viewer"),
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
                JsonRpcCall {
                    tool_ctx: &ctx,
                    pool: &pool,
                    tool_registry: &mut HashMap::new(),
                    config: &cfg,
                    in_daemon: true,
                    caller_role: Some("viewer"),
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
        let mut reg = HashMap::new();
        let tool = *dispatch::names()
            .first()
            .expect("a core tool is registered");
        let req = json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": { "name": tool, "arguments": { "peer": "  " } }
        });
        let resp = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("admin"),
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
    // Hand-desugared `async_trait` impl: this crate does not depend on the macro.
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
            args: Value,
            _caller: Option<contract::CallerIdentity>,
            _cid: Option<String>,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<Value>> + Send + 'd>>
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

    fn call_text(resp: &Value) -> &str {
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
        let mut reg = HashMap::new();
        let req = json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": {
                "name": "routing_test_kind.list",
                "arguments": { "systemId": REMOTE_SYSTEM, "limit": 1 }
            }
        });
        let resp = handle_jsonrpc(
            &req,
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .expect("tools/call must reply");
        assert_eq!(resp["result"]["isError"], false, "{resp}");
        let out: Value = serde_json::from_str(call_text(&resp)).expect("json text");
        assert_eq!(out["peer"], REMOTE_SYSTEM);
        assert_eq!(out["tool"], "routing_test_kind.list");
        assert_eq!(out["args"], json!({ "limit": 1 }));
    }

    #[tokio::test]
    async fn handle_jsonrpc_tools_call_rejects_system_id_on_static_tool() {
        ::model::ensure_crypto_provider();
        let (ctx, pool, cfg) = jsonrpc_fixtures();
        let mut reg = HashMap::new();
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
            JsonRpcCall {
                tool_ctx: &ctx,
                pool: &pool,
                tool_registry: &mut reg,
                config: &cfg,
                in_daemon: true,
                caller_role: Some("admin"),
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
        // Stable across daemon up/down: an unknown core tool must resolve to
        // "fall through to legacy dispatch" (Ok(None)) or a transport error
        // (Err) — it must NEVER return Ok(Some(_)), which would fabricate a
        // successful result for a tool that does not exist.
        ::model::ensure_crypto_provider();
        let res = call_core_tool_via_daemon("definitely_not_a_registered_tool", &json!({})).await;
        assert!(
            !matches!(res, Ok(Some(_))),
            "unknown core tool must never yield a success payload: {res:?}"
        );
    }
}
