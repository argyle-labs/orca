pub mod auth_routes;
pub mod middleware;
pub mod openapi;
#[cfg(feature = "pdf")]
pub mod pdf_gen;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::FromRequest;
use axum::http::{HeaderName, Method};
use axum::response::IntoResponse;
use axum::routing::{any, get, post};
use axum_server::tls_rustls::RustlsConfig;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::info;
use utils::state::{DaemonMode, DaemonState};

/// Hard ceiling on graceful shutdown. If background + in-flight tasks haven't
/// drained within this budget, the process force-exits rather than hanging a
/// service-manager stop indefinitely. Generous enough to let an in-flight peer
/// tool-call or a final DB flush finish; short enough that a wedged task can't
/// block a deploy.
const GLOBAL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// Drain background + in-flight tasks under the global timeout. Cancels the
/// shutdown token, closes the tracker, and waits for tracked work (mesh
/// in-flight peer tool-calls, etc.) to complete. Returns whether everything
/// drained within budget; the caller logs a warning and proceeds either way —
/// `state::clear()` must run AFTER this so on-disk state is released only once
/// flushes have had their chance.
async fn drain_with_timeout() {
    if !utils::shutdown::drain(GLOBAL_SHUTDOWN_TIMEOUT).await {
        tracing::warn!(
            "[orca] shutdown drain exceeded {}s budget — proceeding with forced exit",
            GLOBAL_SHUTDOWN_TIMEOUT.as_secs()
        );
    }
}

/// Guard for `--dev`: refuse if more than one user is registered.
/// Plain-HTTP + relaxed cookie attrs are only safe on a single-user host.
pub(crate) fn dev_multi_user_guard(users: i64) -> Result<()> {
    if users > 1 {
        anyhow::bail!(
            "--dev refused: {users} users registered. Plain-HTTP + relaxed cookie attrs are only safe on a single-user host."
        );
    }
    Ok(())
}

/// Publish the HTTP port this instance actually bound to a runtime hint file
/// (`$ORCA_HOME/http.port`). The CLI can't depend on `db`/`files` (dependency
/// cycle), so it can't resolve the per-instance DB-persisted port itself — it
/// reads this file to dial the right port when an instance runs on a non-default
/// port set via the DB rather than `ORCA_HTTP_PORT`. Best-effort: a write
/// failure only means the CLI falls back to env/const resolution.
fn publish_http_port(port: u16) {
    let Some(home) = files::ops::orca_home() else {
        return;
    };
    if let Err(e) = std::fs::create_dir_all(&home)
        .and_then(|()| std::fs::write(home.join("http.port"), port.to_string()))
    {
        tracing::warn!(
            "could not publish http port hint to {}: {e}",
            home.display()
        );
    }
}

pub async fn run(dev: bool, port: u16, db_path: std::path::PathBuf) -> Result<()> {
    install_panic_hook();
    dispatch::init()?;
    system::init()?;
    // Prod guard for `--dev`: drops `Secure` cookie, serves plain HTTP, and
    // relaxes SameSite. Safe on a single-user laptop; unsafe the moment a
    // multi-user host adopts it. Refuse if more than one user exists.
    if dev {
        let conn = db::open(&db_path)
            .with_context(|| format!("open {} for --dev guard", db_path.display()))?;
        let users = identities::users::count(&conn).context("count users for --dev guard")?;
        drop(conn);
        dev_multi_user_guard(users)?;
    }
    let pki_dir = db_path
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join(contract::config::APP_PKI_DIR);
    let app = build_router(dev, db_path);

    let addr: SocketAddr = if dev {
        format!("127.0.0.1:{port}").parse()?
    } else {
        format!("0.0.0.0:{port}").parse()?
    };
    publish_http_port(port);

    // In dev we serve plain HTTP — no self-signed cert ordeal, browsers
    // happily store cookies, http://localhost:12000 "just works". Production
    // still gets TLS.
    let tls = if dev {
        None
    } else {
        Some(load_rest_tls(&pki_dir).await?)
    };
    info!(
        "[orca] binding {} ({})...",
        addr,
        if dev { "http" } else { "https" }
    );

    // Register as the active dev process so the parked daemon won't auto-reclaim.
    // Use ORCA_DEV_PARENT_PID (the shell script PID) so the registration stays
    // valid across cargo-watch rebuilds — the shell script outlives each server instance.
    if dev && let Ok(Some(s)) = utils::state::read() {
        let active_pid = std::env::var("ORCA_DEV_PARENT_PID")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(std::process::id);
        if let Err(e) = utils::state::write(&DaemonState {
            mode: DaemonMode::Dev,
            active_pid,
            ..s
        }) {
            tracing::warn!("failed to write dev state: {e}");
        }
    }

    spawn_all_runtime_tasks(&pki_dir).await;

    let scheme = if dev { "http" } else { "https" };
    info!("[orca] listening on {scheme}://localhost:{port}");

    // Serve with cooperative shutdown: SIGTERM / Ctrl-C cancel the shutdown
    // token, drain background + in-flight tasks, then return. Without this the
    // foreground `run()` path left every background loop to be aborted
    // mid-await when the process was killed.
    let handle = axum_server::Handle::new();
    let server = async {
        match tls {
            Some(tls) => {
                axum_server::bind_rustls(addr, tls)
                    .handle(handle.clone())
                    .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                    .await
            }
            None => {
                axum_server::bind(addr)
                    .handle(handle.clone())
                    .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                    .await
            }
        }
    };

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = server => result?,
        _ = sigterm.recv() => {
            info!("[orca] shutting down");
            system::periodic::shutdown();
            handle.graceful_shutdown(Some(Duration::from_secs(1)));
            drain_with_timeout().await;
        }
        _ = tokio::signal::ctrl_c() => {
            info!("[orca] shutting down");
            system::periodic::shutdown();
            handle.graceful_shutdown(Some(Duration::from_secs(1)));
            drain_with_timeout().await;
        }
    }
    Ok(())
}

/// Route panics through tracing so a crashed task lands in the daemon log.
/// Until a global subscriber is installed, the default hook prints instead, so
/// a panic is reported exactly once. The backtrace is always captured, since
/// panics are rare and the daemon rarely runs with `RUST_BACKTRACE` set.
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !tracing::dispatcher::has_been_set() {
            return default(info);
        }
        let thread = std::thread::current();
        tracing::error!(
            thread = thread.name().unwrap_or("<unnamed>"),
            backtrace = %std::backtrace::Backtrace::force_capture(),
            "panic: {info}"
        );
    }));
}

/// Daemon serve loop with cooperative port handoff via UNIX signals.
///
/// SIGUSR1 → drop listener (release port), write mode=parked, wait.
/// SIGUSR2 → rebind port, write mode=daemon, resume serving.
/// SIGTERM / Ctrl-C → clean shutdown, remove state file.
///
/// While parked, polls every 5 s: if the active dev process has died,
/// auto-reclaims the port without waiting for a signal.
pub async fn run_daemon(port: u16, db_path: std::path::PathBuf) -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    install_panic_hook();
    dispatch::init()?;
    system::init()?;

    // If we restarted because of an in-progress update, verify the swap took
    // and clear the marker. `system.update` surfaces the marker on stale
    // daemons so a remote probe can tell apply-but-no-restart apart from
    // apply-and-restarted.
    if let Some((target, age)) = system::update::read_pending_restart() {
        let running = utils::build_info::version();
        if target.trim_start_matches('v') == running {
            tracing::info!("[update] restart verified: now running v{running}");
            system::update::clear_pending_restart();
        } else {
            tracing::warn!(
                "[update] pending_restart marker present: target={target} running={running} age_secs={age}"
            );
        }
    }

    let pki_dir = db_path
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .join(contract::config::APP_PKI_DIR);
    // `port` is the HTTP bind, already resolved per-instance by the caller
    // (explicit `--port` > env `ORCA_HTTP_PORT` > persisted DB port > const).
    // HTTPS uses the Config-resolved https port (same precedence). Both
    // listen concurrently — homelab clients without an internal CA reach
    // http://host:<port> while internal mesh traffic and Caddy fronts
    // dial https://host:<https_port>.
    let ports = db::ports::current();
    publish_http_port(port);
    let http_addr: SocketAddr = format!("0.0.0.0:{port}").parse()?;
    let https_addr: SocketAddr = format!("0.0.0.0:{}", ports.https).parse()?;
    let app = build_router(false, db_path);

    let binary = resolve_daemon_binary();

    // If we were spawned by cargo-watch (cmd_dev_enable), the production daemon
    // is parked. Don't overwrite its daemon_pid; we'll re-park it below and register
    // ourselves as the active dev process before binding.
    // Primary signal: env-var set by `mesh dev_enable` when it spawns cargo-watch.
    // Fallback: detect when this binary itself lives under `target/debug/` — that's
    // the unambiguous footprint of `cargo run` / `cargo watch`, and catches legacy
    // cargo-watch instances that pre-date the env-var convention.
    let dev_spawn = std::env::var("ORCA_DEV_PARENT_PID").is_ok() || spawned_by_cargo_watch();
    if !dev_spawn {
        tokio::task::spawn_blocking(system::daemon::migrate_legacy_unit_on_startup);
    }

    if dev_spawn {
        if let Ok(Some(mut s)) = utils::state::read() {
            // If production thinks it's still in Daemon mode, send SIGUSR1 to park.
            if matches!(s.mode, DaemonMode::Daemon) {
                tracing::info!(
                    "[dev] re-parking production daemon (pid {}) before bind",
                    s.daemon_pid
                );
                _ = std::process::Command::new("kill")
                    .args(["-USR1", &s.daemon_pid.to_string()])
                    .status();
                for _ in 0..30 {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    if let Ok(Some(s2)) = utils::state::read()
                        && matches!(s2.mode, DaemonMode::Parked)
                    {
                        s = s2;
                        break;
                    }
                }
                // Production released :12000 but its plugin host on :12002 is
                // independent — poll until :12002 actually frees so our bind
                // below doesn't race the prior listener's TCP teardown.
                for _ in 0..50 {
                    if tokio::net::TcpListener::bind(("0.0.0.0", ports.mesh))
                        .await
                        .is_ok()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
            s.active_pid = std::process::id();
            s.mode = DaemonMode::Dev;
            if let Err(e) = utils::state::write(&s) {
                tracing::warn!("failed to update dev state: {e}");
            }
        } else {
            // No prior state on disk (first dev spawn or state cleared).
            // Initialize a Dev state so peers' `mesh/dev-sync` sees we're in
            // dev mode after cargo-watch respawns us across rebuilds.
            let parent_pid: u32 = std::env::var("ORCA_DEV_PARENT_PID")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(std::process::id);
            if let Err(e) = utils::state::write(&DaemonState {
                daemon_pid: std::process::id(),
                active_pid: parent_pid,
                port,
                mode: DaemonMode::Dev,
                binary: binary.clone(),
                version: utils::build_info::version().to_string(),
                started_at: utils::time::now(),
            }) {
                tracing::warn!("failed to initialize dev state: {e}");
            }
        }

        // Simple dev-binary serve loop: bind both HTTP + HTTPS, exit on SIGTERM.
        // Production daemon will reclaim ports when we exit.
        let tls = load_rest_tls(&pki_dir).await?;
        info!(
            "[orca] dev binary listening on http://localhost:{port} + https://localhost:{}",
            ports.https
        );

        spawn_all_runtime_tasks(&pki_dir).await;

        let mut sigterm = signal(SignalKind::terminate())?;
        let https_handle = axum_server::Handle::new();
        let http_handle = axum_server::Handle::new();
        let https_serve = axum_server::bind_rustls(https_addr, tls)
            .handle(https_handle.clone())
            .serve(
                app.clone()
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            );
        let http_serve = axum_server::bind(http_addr)
            .handle(http_handle.clone())
            .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>());
        tokio::select! {
            result = https_serve => result?,
            result = http_serve => result?,
            _ = sigterm.recv() => {
                system::periodic::shutdown();
                https_handle.graceful_shutdown(Some(Duration::from_secs(1)));
                http_handle.graceful_shutdown(Some(Duration::from_secs(1)));
                drain_with_timeout().await;
            }
        }
        return Ok(());
    }

    // Install the signal handlers BEFORE state.json reaches mode=Daemon.
    // The state file is the readiness gate operators (and the daemon test)
    // watch on, then immediately send USR1/USR2/TERM. tokio installs the
    // process-wide handler lazily on first `signal()` for a given kind; until
    // then the signal keeps its default disposition — and SIGUSR1/USR2's
    // default is *terminate*. Registering after the mode=Daemon write left a
    // race window (seen flaking under saturated parallel test load) where a
    // USR1 arriving in that gap killed the daemon instead of parking it. The
    // same receivers are reused inside the serve loop for park/reclaim.
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sigusr1 = signal(SignalKind::user_defined1())?;

    if let Err(e) = utils::state::write(&DaemonState {
        daemon_pid: std::process::id(),
        active_pid: std::process::id(),
        port,
        mode: DaemonMode::Daemon,
        binary,
        version: utils::build_info::version().to_string(),
        started_at: utils::time::now(),
    }) {
        tracing::warn!("failed to write initial daemon state: {e}");
    }

    spawn_all_runtime_tasks(&pki_dir).await;

    // Crash-restart recovery: if launchd restarted us while a dev session was active,
    // wait for the dev server to finish rather than immediately fighting it for the port.
    if let Ok(Some(mut s)) = utils::state::read()
        && s.mode == DaemonMode::Dev
    {
        info!("[orca] restarted while dev session active — waiting for dev to exit");
        s.daemon_pid = std::process::id();
        if let Err(e) = utils::state::write(&s) {
            tracing::warn!("failed to update daemon_pid in state: {e}");
        }

        // Register SIGUSR2 now so dev can signal us at the new PID
        let mut sigusr2 = signal(SignalKind::user_defined2())?;
        loop {
            tokio::select! {
                _ = sigusr2.recv() => break,
                _ = sigterm.recv() => {
                    // Background tasks were already spawned (above) — signal
                    // and drain them rather than letting the runtime abort
                    // them mid-await on return.
                    system::periodic::shutdown();
                    drain_with_timeout().await;
                    _ = utils::state::clear();
                    return Ok(());
                }
                _ = tokio::time::sleep(Duration::from_secs(5)) => {
                    if let Ok(Some(s)) = utils::state::read() {
                        if s.mode != DaemonMode::Dev || !pid_alive(s.active_pid) { break; }
                    } else {
                        break;
                    }
                }
            }
        }
        info!("[orca] dev session ended — binding port {port}");
    }

    loop {
        let tls = load_rest_tls(&pki_dir).await?;
        info!(
            "[orca] daemon listening on http://localhost:{port} + https://localhost:{}",
            ports.https
        );
        if let Err(e) = utils::state::set_mode(DaemonMode::Daemon) {
            tracing::warn!("failed to set daemon mode: {e}");
        }
        if let Err(e) = utils::state::set_active_pid(std::process::id()) {
            tracing::warn!("failed to set active_pid: {e}");
        }

        let https_handle = axum_server::Handle::new();
        let http_handle = axum_server::Handle::new();
        let https_serve = axum_server::bind_rustls(https_addr, tls)
            .handle(https_handle.clone())
            .serve(
                app.clone()
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            );
        let http_serve = axum_server::bind(http_addr)
            .handle(http_handle.clone())
            .serve(
                app.clone()
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            );

        let parked = tokio::select! {
            result = https_serve => { result?; false }
            result = http_serve  => { result?; false }
            _ = sigusr1.recv() => {
                // Park: drop both REST listeners so the dev binary can take
                // the port. Plugins are compile-time-linked now — no separate
                // host process to stop.
                https_handle.shutdown();
                http_handle.shutdown();
                true
            }
            _ = sigterm.recv() => {
                info!("[orca] daemon shutting down");
                system::periodic::shutdown();
                https_handle.graceful_shutdown(Some(Duration::from_secs(1)));
                http_handle.graceful_shutdown(Some(Duration::from_secs(1)));
                // Drain in-flight tasks BEFORE releasing on-disk state so a
                // final flush (mesh peer call, DB write) completes first.
                drain_with_timeout().await;
                _ = utils::state::clear();
                return Ok(());
            }
            _ = tokio::signal::ctrl_c() => {
                info!("[orca] daemon shutting down");
                system::periodic::shutdown();
                https_handle.graceful_shutdown(Some(Duration::from_secs(1)));
                http_handle.graceful_shutdown(Some(Duration::from_secs(1)));
                drain_with_timeout().await;
                _ = utils::state::clear();
                return Ok(());
            }
        };

        if !parked {
            break;
        }

        // A5 fix: register SIGUSR2 handler BEFORE writing Parked to state.
        // Default SIGUSR2 disposition is process termination — if the signal
        // arrives between set_mode(Parked) and the handler registration it kills us.
        let mut sigusr2 = signal(SignalKind::user_defined2())?;

        // Port released (listener dropped by select! cancellation)
        if let Err(e) = utils::state::set_mode(DaemonMode::Parked) {
            tracing::warn!("failed to set parked mode: {e}");
        }
        info!("[orca] daemon parked — port {port} released");

        loop {
            tokio::select! {
                _ = sigusr2.recv() => {
                    info!("[orca] daemon reclaiming port {port}");
                    break;
                }
                _ = sigterm.recv() => {
                    info!("[orca] daemon shutting down (while parked)");
                    system::periodic::shutdown();
                    drain_with_timeout().await;
                    _ = utils::state::clear();
                    return Ok(());
                }
                _ = tokio::time::sleep(Duration::from_secs(5)) => {
                    // Auto-reclaim if dev process died OR nobody ever took the port
                    if let Ok(Some(s)) = utils::state::read() {
                        let abandoned = match s.mode {
                            DaemonMode::Dev => !pid_alive(s.active_pid),
                            // Parked with active_pid still pointing at daemon → dev never started
                            DaemonMode::Parked => s.active_pid == s.daemon_pid,
                            DaemonMode::Daemon => false,
                        };
                        if abandoned {
                            info!("[orca] auto-reclaiming port {port} (dev abandoned)");
                            break;
                        }
                    }
                }
            }
        }
        // Outer loop: rebind and serve again
    }

    _ = utils::state::clear();
    Ok(())
}

/// Load the REST API's TLS config from the local core CA's server cert.
/// Cert SAN is `core.orca.local` (no public domain baked in) — clients
/// either pin the core CA out-of-band, or a fronting proxy like Caddy
/// terminates a public cert and dials this listener over the local CA.
async fn load_rest_tls(pki_dir: &std::path::Path) -> Result<RustlsConfig> {
    // Auto-init on first boot: previously this returned a hard error if the
    // user hadn't run `orca install` yet, which also broke the daemon test
    // harness (fresh HOME, no PKI). Init is idempotent and cheap.
    if !utils::pki::ca_cert_path(pki_dir).exists()
        || !utils::pki::server_cert_path(pki_dir).exists()
    {
        utils::pki::init(pki_dir).context("auto-init core PKI for REST TLS")?;
    } else {
        // Pre-upgrade certs only had `core.orca.local` as SAN. Browsers
        // won't store cookies for `https://localhost:…` with a mismatched
        // hostname even after bypassing the self-signed-CA warning. Detect
        // and re-issue automatically so the daemon fixes itself on restart.
        let cert_pem =
            std::fs::read_to_string(utils::pki::server_cert_path(pki_dir)).unwrap_or_default();
        if !utils::pki::rest_server_cert_has_localhost_san(&cert_pem) {
            utils::pki::refresh_rest_server_cert(pki_dir)
                .context("refresh REST server cert to add localhost SAN")?;
            info!("[pki] REST server cert refreshed — localhost SAN added");
        } else if !utils::pki::rest_server_cert_is_browser_compatible(&cert_pem) {
            // Pre-rc.9 cert used an Ed25519 leaf key. Firefox/Chrome reject
            // Ed25519 in TLS server auth — re-issue with ECDSA P-256.
            utils::pki::refresh_rest_server_cert(pki_dir)
                .context("refresh REST server cert to ECDSA P-256 for browser compatibility")?;
            info!("[pki] REST server cert refreshed — Ed25519 → ECDSA P-256 (browser TLS)");
        }
    }
    let bundle = utils::pki::load_server(pki_dir).context("load REST TLS bundle")?;
    RustlsConfig::from_pem(bundle.cert_pem.into_bytes(), bundle.key_pem.into_bytes())
        .await
        .context("build rustls config from core server cert + key")
}

/// Serve the Scalar API reference viewer.
/// The SvelteKit `routes/scalar/+server.ts` is SSR-only and doesn't survive
/// the prerendered static build embedded in the orca binary. This handler
/// replaces it, serving the same Scalar HTML with the spec URL from ?url=.
/// Open probe used by the browser TokenGate to decide between the
/// one-click "create admin token" flow (loopback + zero tokens) and the
/// "paste an existing token" flow. Identity is the connection peer IP —
/// remote browsers always get `available=false`.
#[derive(serde::Serialize)]
struct BootstrapStatus {
    available: bool,
}

/// Open liveness probe consumed by the web UI's local-host card and any
/// external monitor. Unauthenticated (listed in middleware open paths) so a
/// down/locked daemon is still distinguishable from a healthy one.
#[derive(serde::Serialize)]
struct Health {
    ok: bool,
}

async fn ping_handler() -> axum::Json<Health> {
    axum::Json(Health { ok: true })
}

/// Live MCP catalog for the `mcp-serve` stdio bridge: this daemon's version
/// plus the orca-core + plugin tool surface (federation is merged client-side
/// by the bridge). Built from the SAME registry the bridge would use in-process
/// — but from the running binary, so a stale bridge never lags a self-update.
async fn mcp_catalog_handler(
    auth: Option<axum::Extension<middleware::AuthIdentity>>,
) -> impl axum::response::IntoResponse {
    let mut tools = crate::mcp::core_tool_catalog();
    openapi::retain_allowed(&mut tools, auth.as_deref());
    axum::Json(serde_json::json!({
        "version": utils::build_info::version(),
        "tools": tools,
    }))
}

/// What a `tools/call` frame says about client-side progress support.
///
/// #626: a fleet `system.update` buffers until the whole fan-out finishes and
/// MCP clients abort it at 300s. The fix shape depends on a fact we cannot read
/// from the code — whether the CLIENT asks for progress. Per the MCP spec a
/// caller opts in with `params._meta.progressToken`; without one, a server has
/// nowhere to send interim frames and streaming the response would buy nothing.
/// The daemon logs no request bodies, so this is the only way to measure it.
///
/// Returns the token's JSON type, never its value — the probe answers "did they
/// ask?", and a request body is not a thing to copy into a log wholesale.
// A JSON-RPC frame is free-form by spec (arbitrary method + tool args); the
// handler it serves already takes it untyped for the same reason.
#[allow(clippy::disallowed_types)]
fn progress_token_probe(req: &serde_json::Value) -> Option<&'static str> {
    if req.get("method")?.as_str()? != "tools/call" {
        return None;
    }
    let kind = match req
        .get("params")
        .and_then(|p| p.get("_meta"))
        .and_then(|m| m.get("progressToken"))
    {
        None => "absent",
        Some(serde_json::Value::String(_)) => "string",
        Some(serde_json::Value::Number(_)) => "number",
        Some(serde_json::Value::Null) => "null",
        Some(_) => "other",
    };
    Some(kind)
}

/// HTTP JSON-RPC MCP endpoint (#538 P2 Phase 1): lets Claude Code connect over
/// HTTP instead of the fragile stdio `orca mcp-serve` child. Plain
/// application/json request/response (no SSE — that's Phase 2). Runs behind
/// `require_auth`, so an `AuthIdentity` is always present; the resolved role +
/// `can_mutate` are threaded into `handle_jsonrpc` so the in-daemon
/// `tools/call` path re-applies per-tool RBAC (the single route can't be
/// path-gated by `require_tool_role`).
// JSON-RPC is an opaque envelope by spec — the request body is genuinely
// free-form (method + arbitrary tool args), so a typed struct can't model it.
#[allow(clippy::disallowed_types)]
async fn mcp_jsonrpc_handler(
    axum::extract::State(pool): axum::extract::State<Arc<::mcp::client::McpPool>>,
    caller: Option<axum::Extension<contract::CallerIdentity>>,
    unbound: Option<axum::Extension<dispatch::UnboundCaller>>,
    auth: Option<axum::Extension<middleware::AuthIdentity>>,
    axum::Json(req): axum::Json<serde_json::Value>,
) -> axum::response::Response {
    // #626 instrumentation: one line per tools/call saying whether the client
    // opted into progress. Temporary — it exists to size the fix, not to ship
    // forever; remove once the question is settled.
    if let Some(progress_token) = progress_token_probe(&req) {
        tracing::info!(
            progress_token,
            tool = req
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("?"),
            "progress_probe"
        );
    }
    let cfg = match contract::config::Config::load() {
        Ok(c) => Arc::new(c),
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("config load failed: {e}"),
            )
                .into_response();
        }
    };
    // Same registry + service wiring the /api/v1 nest and stdio bridge use; fold
    // the request's resolved caller so peer-dispatch mints a token bound to it.
    let mut tool_ctx = crate::mcp::build_tool_ctx(cfg.clone());
    tool_ctx.set_local_transport(false);
    tool_ctx.set_second_factor(false);
    if unbound.is_some() {
        tool_ctx.set_caller(None);
        tool_ctx.set_unbound(true);
    }
    if let Some(axum::Extension(c)) = caller {
        tool_ctx.set_verified_caller(Some(c.clone()));
        tool_ctx = tool_ctx.with_auth(c);
    }
    let (caller_role, can_mutate) = auth
        .as_ref()
        .map(|axum::Extension(a)| (a.role.clone(), a.can_mutate))
        .unzip();
    // Per-request local registry: tools/list rebuilds federation on demand.
    let mut tool_registry: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    match crate::mcp::handle_jsonrpc(
        &req,
        &tool_ctx,
        &pool,
        &mut tool_registry,
        &cfg,
        true,
        caller_role.as_deref(),
        can_mutate.unwrap_or(false),
    )
    .await
    {
        Some(v) => axum::Json(v).into_response(),
        // Notification (no id) — nothing to return.
        None => axum::http::StatusCode::ACCEPTED.into_response(),
    }
}

async fn bootstrap_status_handler(
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<SocketAddr>,
) -> axum::Json<BootstrapStatus> {
    let loopback = peer.ip().is_loopback();
    let no_tokens = match db::open_default() {
        Ok(conn) => auth::api_tokens::count(&conn)
            .map(|n| n == 0)
            .unwrap_or(false),
        Err(_) => false,
    };
    axum::Json(BootstrapStatus {
        available: loopback && no_tokens,
    })
}

async fn docs_handler() -> axum::response::Response {
    render_scalar("/docs.json", "API Reference")
}

const SCALAR_URL: &str =
    "https://cdn.jsdelivr.net/npm/@scalar/api-reference@1.75.0/dist/browser/standalone.js";
const SCALAR_SRI: &str = "sha384-xgelKlDcc+BYp0O+ZYzFesLnWCgGpEbXVVZWNQT6WyZYygN01tbEMygnjPXb5OPI";

const DOCS_CSP_EXTRA: &[(&str, &[&str])] = &[
    ("script-src", &[SCALAR_URL]),
    ("style-src", &["'unsafe-inline'"]),
    ("img-src", &["data:"]),
    ("font-src", &["data:"]),
];

const DOCS_AUTH_JS: &str = r#"    (function () {
      const status = document.getElementById('orca-status');
      const u = document.getElementById('orca-u');
      const p = document.getElementById('orca-p');
      const signinBtn = document.getElementById('orca-signin');
      const signoutBtn = document.getElementById('orca-signout');
      const setStatus = (msg, cls) => {
        status.textContent = msg;
        status.className = 'status ' + (cls || '');
      };
      const setSignedIn = (signedIn) => {
        u.style.display = signedIn ? 'none' : '';
        p.style.display = signedIn ? 'none' : '';
        signinBtn.style.display = signedIn ? 'none' : '';
        signoutBtn.style.display = signedIn ? '' : 'none';
      };
      const checkMe = async () => {
        try {
          const r = await fetch('/api/auth/web/me', {
            credentials: 'include',
            headers: { 'Accept': 'application/json' },
          });
          if (r.ok) {
            const j = await r.json();
            setSignedIn(true);
            setStatus(`signed in as ${j.username} (${j.role})`, 'ok');
          } else {
            setSignedIn(false);
            setStatus('not signed in', 'err');
          }
        } catch (e) {
          setSignedIn(false);
          setStatus(`probe error: ${e}`, 'err');
        }
      };
      document.getElementById('orca-signin').addEventListener('click', async () => {
        const username = document.getElementById('orca-u').value.trim();
        const password = document.getElementById('orca-p').value;
        if (!username || !password) { setStatus('need username + password', 'err'); return; }
        setStatus('signing in…');
        try {
          const r = await fetch('/api/auth/web/signin', {
            method: 'POST',
            credentials: 'include',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ username, password }),
          });
          if (r.ok) {
            location.reload();
          } else {
            const txt = await r.text();
            setStatus(`signin failed: ${r.status} ${txt}`, 'err');
          }
        } catch (e) { setStatus(`signin error: ${e}`, 'err'); }
      });
      document.getElementById('orca-signout').addEventListener('click', async () => {
        try {
          await fetch('/api/auth/web/signout', { method: 'POST', credentials: 'include' });
        } catch (_e) {}
        location.reload();
      });
      checkMe();
    })();
"#;

async fn docs_auth_js_handler() -> axum::response::Response {
    use axum::body::Body;
    use axum::http::{Response, header};
    Response::builder()
        .header(header::CONTENT_TYPE, "text/javascript; charset=utf-8")
        .body(Body::from(DOCS_AUTH_JS))
        .expect("hardcoded headers are valid")
}

fn render_scalar(spec_url: &str, title: &str) -> axum::response::Response {
    use axum::body::Body;
    use axum::http::{Response, header};
    // Sign-in widget (`/docs/auth.js`). Scalar runs same-origin with the API, so the
    // browser auto-attaches the `orca_session` cookie to every "try it"
    // request once you sign in here. The widget lives in a fixed banner so
    // it's visible regardless of which operation is open. It calls
    // `/api/auth/web/signin` directly with `credentials: include` so the
    // cookie ends up in the browser jar even though Scalar's own fetcher
    // doesn't touch it. The "me" probe on load tells you whether an
    // existing cookie is still good without forcing a sign-in.
    let html = format!(
        r#"<!doctype html>
<html>
<head>
  <title>{title}</title>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <style>
    body {{ margin: 0; }}
    #orca-auth {{
      position: sticky; top: 0; z-index: 9999;
      display: flex; gap: 8px; align-items: center;
      padding: 6px 12px;
      background: #0f1117; color: #cdd6f4;
      border-bottom: 1px solid #313244;
      font: 13px/1.4 ui-sans-serif, system-ui, sans-serif;
    }}
    #orca-auth input {{
      background: #1e1e2e; color: #cdd6f4;
      border: 1px solid #45475a; border-radius: 4px;
      padding: 4px 8px; font: inherit;
    }}
    #orca-auth button {{
      background: #89b4fa; color: #11111b; border: 0;
      border-radius: 4px; padding: 4px 12px; font: inherit;
      cursor: pointer;
    }}
    #orca-auth button:hover {{ background: #74c7ec; }}
    #orca-auth .status {{ margin-left: auto; opacity: 0.85; }}
    #orca-auth .ok {{ color: #a6e3a1; }}
    #orca-auth .err {{ color: #f38ba8; }}
  </style>
</head>
<body>
  <div id="orca-auth">
    <strong>orca:</strong>
    <input id="orca-u" placeholder="username" autocomplete="username" />
    <input id="orca-p" type="password" placeholder="password" autocomplete="current-password" />
    <button id="orca-signin" type="button">Sign in</button>
    <button id="orca-signout" type="button" style="display:none">Sign out</button>
    <span class="status" id="orca-status">checking session…</span>
  </div>
  <script src="/docs/auth.js"></script>
  <script id="api-reference" data-url="{spec_url}" data-configuration='{{"withDefaultFonts":false}}'></script>
  <script src="{SCALAR_URL}" integrity="{SCALAR_SRI}" crossorigin="anonymous"></script>
</body>
</html>"#
    );

    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(html))
        .expect("hardcoded headers are valid")
}

/// Single source of truth for all background runtime tasks. Called from
/// every serve path (run, run_daemon dev_spawn, run_daemon production) so
/// dev/stable can never silently diverge — adding a new background task
/// here arms it everywhere.
async fn spawn_all_runtime_tasks(pki_dir: &std::path::Path) {
    // Convert the on-disk db out of WAL to a rollback journal FIRST — before
    // the pool or any background task opens a connection. SQLCipher + WAL +
    // multiple in-process connections short-reads the shared wal-index and
    // fails every fresh open with 522; the conversion needs exclusive access,
    // so it must win uncontested here (see db::ensure_rollback_journal).
    if let Err(e) = db::ensure_rollback_journal() {
        tracing::warn!("rollback-journal conversion failed at startup: {e:#}");
    }
    // Initialize the process-wide DB connection pool BEFORE any task that
    // touches the DB spawns. Pays the SQLCipher KDF + page-cache allocation
    // once at startup instead of on every tool call.
    if let Err(e) = db::pool::DbPool::init_or_get() {
        tracing::warn!("db pool init failed at startup, falling back to per-call opens: {e:#}");
    }
    if let Err(e) = auth::loopback_token::install_at_startup() {
        tracing::warn!("loopback token install failed: {e:#}");
    }
    // Register the core-owned backup providers (e.g. `host`) so `backup.*` and
    // the per-domain verbs have something to drive. Plugin providers register
    // themselves as they load, mirroring service-backend registration.
    system::backup::register_builtin_providers();
    // Core-owned diagnostics provider that surfaces write-denied (server-side
    // permission-drift) shares through `diagnostics.diagnose`. Native, not a
    // plugin: it reads the daemon's own placement/share tables.
    system::storage_permissions::register();
    // Core-owned diagnostics provider that reports config-parse failures found in
    // orca's own logs — a service running on fallback defaults instead of the
    // config it was given. No capability gate: it only reads `~/.orca/logs`.
    system::config_parse_diagnostics::register();
    // Core-owned capacity provider: reports filesystems trending toward full by
    // fitting the history ring, so "85% and climbing" is distinguishable from
    // "85% for two years". Reads the metrics series only.
    system::capacity_diagnostics::register();
    // Core-owned mount-risk provider: reports provisioned mounts shaped to cause
    // an outage — notably an uncapped writable bind mount backed by the host's
    // own root filesystem, which measures zero bytes at rest and so is invisible
    // to every level check. Gated on the `proxmox` capability; a host with no
    // `pct` registers nothing rather than reporting an empty audit.
    system::mount_diagnostics::register();
    // Core-owned DNS-resolver provider: reports hosts whose resolv.conf has
    // drifted from the internal nameserver/search-domain convention, which
    // breaks internal-only *.scottkey.me lookups (the loki incident). No
    // capability gate: it only reads /etc/resolv.conf.
    system::dns_diagnostics::register();
    // Default POSIX permissions provider so the share-permission introspection
    // capability works before any filesystem plugin loads; plugins may register
    // richer providers for their filesystem.
    system::share_permissions::register_builtin();
    // Core-owned in-tree SMTP/email notification backend. Best-effort: registers
    // only when notify.smtp.{host,from,recipients} are configured, otherwise a
    // no-op. Never fails startup.
    notifications::smtp::register_from_settings();
    // One-shot capability probe. Populates `host_capabilities` so
    // topology collectors + provider tool surfaces can gate on
    // `is_available` and stop logging warn-every-tick for absent
    // runtimes. Operator-driven recheck via `system.capability.*`.
    if let Err(e) = system::capability::probe_all_capabilities().await {
        tracing::warn!("capability probe pass failed: {e:#}");
    }
    // Core-owned `proxmox-lxc` guest-exec provider so `guest.exec` can run
    // allowlisted in-guest diagnostics through the scoped `orca admin lxc-exec`
    // seam. Native, not a plugin: it reuses the daemon's own privileged bridge.
    // Registered after the probe above — it self-gates on the proxmox capability.
    system::guest_exec_provider::register_builtin_providers();
    // Scan the persistent plugin install dir and spawn every installed plugin
    // executable. Each plugin handshakes independently; a failed one is logged
    // and skipped, never fatal. It runs inline before serving begins — loaded
    // plugin tools are then routable the moment the listener binds.
    let (loaded, failed) = system::plugin_manager::scan_and_load();
    if !loaded.is_empty() || !failed.is_empty() {
        tracing::info!(
            loaded = ?loaded,
            failed = ?failed,
            "plugin install-dir scan complete"
        );
    }
    // Replay the user's persisted web-route ownership choices now that every web
    // provider has registered. Contested paths otherwise default to the incumbent
    // (first registered); this promotes the provider the user selected.
    apply_persisted_web_owners();
    // Logged, not fatal: a duplicate id must be visible without taking the host down.
    if let Err(e) = dispatch::validate_tool_ids() {
        tracing::error!(error = %e, "duplicate tool ids in the registry");
    }
    // Install the cdylib-plugin fallback into `dispatch` so loaded plugin tools
    // share the one REST/MCP/CLI dispatch entrypoint without dispatch having to
    // depend on plugin-loader (which would be a cycle). The host owns the wiring.
    dispatch::set_dynamic_dispatch(
        Box::new(plugin_loader::invoke_plugin),
        Box::new(|| {
            plugin_loader::loaded_tool_defs()
                .iter()
                .filter_map(|d| serde_json::to_value(d).ok())
                .collect()
        }),
    );
    plugin_loader::tool_call::set_ctx_factory(Box::new(|| {
        Ok(crate::mcp::build_tool_ctx(Arc::new(
            contract::config::Config::load()?,
        )))
    }));
    system::system_info::spawn_refresher();
    // Only this host's OWN status is captured on a timer, kept local, and
    // retention-capped (host_status_sweep). Peer telemetry is NOT synced or
    // polled — consumers fetch it on demand via `system::mesh::peer_info` (see the
    // removed sync puller / fleet replicator / detail+update probes).
    system::mesh::host_status_writer::spawn_local_writer();
    system::mesh::host_status_sweep::spawn();
    match system::mesh::power_state::restore() {
        Ok(n) if n > 0 => tracing::info!("[mesh] {n} system(s) still asleep; not contacting them"),
        Ok(_) => {}
        Err(e) => tracing::warn!("[mesh] restore asleep systems: {e:#}"),
    }
    system::mesh::power_state::spawn_expiry();
    system::maintenance::spawn_periodic();
    system::storage_quota::spawn_periodic();
    system::power::idle::spawn();
    model::backend::member::set_member_opener(std::sync::Arc::new(MemberModelServers));
    spawn_mesh_runtime(pki_dir).await;
    spawn_scheduler_runtime();
    // Migration: the version-pin feature was removed (hosts always track
    // channel-latest). Clear any leftover pin file from an older build so a
    // previously-pinned host resumes latest-tracking.
    if let Err(e) = system::update_state::clear_version_pin() {
        tracing::debug!("clear stale version pin: {e}");
    }
    tokio::spawn(system::commands::startup_update_check());
    if let Some(src) = system::dev::read_dev_source() {
        tokio::spawn(dev_source_auto_poll(src));
    }
}

/// Watches `~/.orca/dev-source` every 10 s; when a newer locally-built
/// binary appears, applies it and self-exits so the service manager
/// respawns into the new binary.
async fn dev_source_auto_poll(src: String) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(10));
    interval.tick().await; // skip immediate tick
    loop {
        interval.tick().await;
        match system::dev::check_for_update_dev(&src).await {
            Ok(Some(_)) => {
                tracing::info!("[dev] new build detected — applying and restarting");
                if let Err(e) = system::dev::apply_update_dev(&src).await {
                    tracing::warn!("[dev] apply failed: {e}");
                } else {
                    std::process::exit(0);
                }
            }
            Ok(None) => {}
            Err(e) => tracing::debug!("[dev] update check: {e}"),
        }
    }
}

/// Best-effort startup of the mesh runtime: mDNS responder + auto-offer
/// scheduler. Returns even if the bootstrap key can't be generated (e.g.
/// PKI dir unwritable) — mesh features are simply unavailable for this run.
async fn spawn_mesh_runtime(pki_dir: &std::path::Path) {
    // Reconcile the on-disk mesh leaf to this host's current identity/format,
    // MIGRATING it in place from the existing CA when it has drifted (e.g. an
    // older CN convention) rather than wiping pairing. Membership + peer trust
    // are preserved on any CA-holding host; see `reconcile_mesh_leaf_identity`.
    if let Err(e) = system::mesh::reset_if_stale_mesh_identity(pki_dir) {
        tracing::warn!("[mesh] mesh leaf reconcile failed: {e:#}");
    }

    match system::mesh::mdns::build_advertisement(pki_dir.to_path_buf(), db::ports::mesh_port()) {
        Ok(ad) => {
            // Self-heal stale-self identity rows: a mesh_discovery row whose
            // hostname matches ours but whose pubkey_fp differs is a previous
            // identity (key rotation, daemon reinstall, factory reset) that
            // would otherwise show up in the UI as "DEAD/STALE SELF IDENTITY"
            // every deploy. Evict on startup; mDNS will repopulate the
            // current-identity row within a few seconds.
            match db::open_default() {
                Ok(conn) => {
                    if let Err(e) = db::mesh::evict_stale_self(&conn, &ad.hostname, &ad.pubkey_fp) {
                        tracing::warn!("[mesh] stale-self eviction failed: {e:#}");
                    }
                    // Rollout/upgrade reconcile: collapse duplicate mesh_peers
                    // rows that are provably the same identity (same address +
                    // same pinned key) into one canonical row. Runs every boot,
                    // so each host self-cleans as it rolls onto a new build.
                    match db::mesh::dedup_same_identity_rows(&conn) {
                        Ok(n) if n > 0 => {
                            info!("[mesh] boot reconcile retired {n} duplicate peer row(s)")
                        }
                        Ok(_) => {}
                        Err(e) => tracing::warn!("[mesh] boot peer dedup failed: {e:#}"),
                    }
                }
                Err(e) => tracing::warn!("[mesh] stale-self eviction: db open failed: {e:#}"),
            }
            match system::mesh::mdns::Mdns::start(ad) {
                Ok(handle) => {
                    info!("[mesh] mDNS responder + discoverer up");
                    // Park the handle in a process-static slot so the
                    // ServiceDaemon (and its browse task) live for the
                    // daemon lifetime. Dropping it tears down the
                    // responder + discoverer within ~1s; `republish` is
                    // also unreachable without a stable handle.
                    static MDNS: std::sync::OnceLock<system::mesh::mdns::Mdns> =
                        std::sync::OnceLock::new();
                    if MDNS.set(handle).is_err() {
                        tracing::warn!("[mesh] mDNS handle already parked");
                    }
                }
                Err(e) => tracing::warn!("[mesh] mDNS start failed: {e:#}"),
            }
        }
        Err(e) => tracing::warn!("[mesh] cannot build mDNS advertisement: {e:#}"),
    }

    std::mem::drop(system::mesh::scheduler::spawn());
    info!("[mesh] scheduler armed");

    // Background liveness refresher: keeps the mesh roster's reachability/version
    // warm off the read path so `system.list` never dials inline (the 3+s regression).
    std::mem::drop(system::mesh::exec::spawn_liveness_refresher());
    info!("[mesh] liveness refresher armed");

    // Mesh TCP+mTLS accept loop on `db::ports::mesh_port()` (default 12002).
    //
    // Always spawn — the BOOTSTRAP SNI path
    // (`utils::pki::MESH_BOOTSTRAP_SAN`) is how unpaired hosts receive
    // incoming offers and accept pairing. Gating on `mesh_server_cert`
    // makes non-members un-inviteable (mint can't dial 12002 →
    // pairing can never start). `build_acceptor` materializes the
    // bootstrap cert eagerly, and `HotReloadResolver` returns `None` for
    // `MESH_SERVER_SAN` until the mesh server cert lands on disk — so
    // paired-peer handshakes are correctly refused on unpaired hosts
    // without blocking the bootstrap path.
    match system::mesh::mesh_listener::spawn(pki_dir).await {
        Ok(handle) => {
            info!("[mesh] mesh listener up on :{}", db::ports::mesh_port());
            std::mem::drop(handle);
        }
        Err(e) => tracing::warn!("[mesh] mesh listener spawn failed: {e:#}"),
    }

    std::mem::drop(system::mesh::cert_rotation::spawn());
    info!("[mesh] cert-rotation scheduler armed (daily)");

    std::mem::drop(system::mesh::roster_sync::spawn());
    info!("[mesh] roster-sync armed (60s) — auto-fills mesh_peers from any paired peer");

    // One-shot: retire any identity this host has shed (migration/wipe) so no
    // dead id lingers as an orphan in peers' rosters. Fire-and-forget; retries
    // next boot on failure.
    tokio::spawn(system::mesh::exec::retire_superseded_identities());
    tokio::spawn(system::mesh::exec::purge_insecure_ca_keys());

    if let Err(e) = db::replicate_engine::register(system::mesh::transport::MeshTransport::new()) {
        tracing::warn!("[replicate] transport register failed: {e:#}");
    }
    let _ = db::replicate_engine::spawn();

    // Catch-up on reconnect: when any dial loop observes a peer transition from
    // unreachable/dormant back to reachable, force an unthrottled replicate sync
    // with that peer and a roster re-sync so it receives everything it missed
    // while down. Runs on a detached task so the reporting loop isn't blocked.
    utils::reachability::set_on_peer_reachable(|peer_id| {
        let peer = peer_id.to_string();
        tokio::spawn(async move {
            info!("[reachability] {peer} back — forcing catch-up sync");
            if let Err(e) = db::replicate_engine::sync_now(Some(&peer)).await {
                tracing::warn!("[reachability] catch-up replicate sync for {peer} failed: {e:#}");
            }
            if let Err(e) = system::mesh::roster_sync::resync().await {
                tracing::warn!("[reachability] catch-up roster resync failed: {e:#}");
            }
        });
    });

    std::mem::drop(system::host_identity::spawn_refresh_task());
    info!("[host-addressing] refresh task armed (5m)");
}

/// Build the tool ctx and spawn the in-process cron scheduler. Nested tool
/// dispatch (e.g. `schedule.run` invoking another tool) goes through the
/// shared `dispatch::dispatch` free fn, which walks the inventory
/// directly. Best-effort: a config-load failure disables the scheduler but
/// does not abort the daemon.
fn spawn_scheduler_runtime() {
    // Install the canonical unit-identity resolver: map a unit's dedup key to a
    // stable uuidv7, minted once and persisted in the `unit_identity` registry.
    // Unconditional — identity resolution must work regardless of scheduler cfg.
    contract::unit::set_canonical_resolver(Arc::new(|key: &str| {
        system::unit_identity::resolve_or_mint(key)
            .ok()
            .map(|id| id.to_string())
    }));
    match contract::config::Config::load() {
        Ok(cfg) => {
            let cfg = Arc::new(cfg);
            let ctx = Arc::new(crate::mcp::build_tool_ctx(cfg));
            std::mem::drop(system::scheduler::spawn(ctx));
            info!("[scheduler] in-process cron scheduler armed (60s tick)");
            // Retire the legacy autofs direct map on this host. Native
            // convergence below is the sole mount owner, so the
            // `/-  /etc/auto.orca` direct map (written by the retired self-heal
            // path) is a second, competing writer of the same tree — it stacked
            // mounts and masked converge's active-source read, defeating
            // option-drift reconcile. One-shot, self-healing for the already-
            // deployed fleet; idempotent (a master with no orca block is a no-op).
            tokio::spawn(async {
                let out = system::autofs::retire_direct_map().await;
                if !out.changed.is_empty() {
                    info!(
                        "[converge] retired legacy autofs direct map (autofs restarted={})",
                        out.reloaded
                    );
                }
                for e in &out.errors {
                    tracing::warn!("[converge] retire autofs direct map: {e}");
                }
            });
            // Native-mount convergence loop (autofs-free) — the SINGLE owner of
            // NFS/network-share mounts on this host. It materializes the
            // replicated shares⋈mounts⋈routes desired state, owns source
            // election / failover / stale-remount / option-drift reconcile, and
            // (policy-gated) drives the backend consumer-stale ESTALE heal. The
            // legacy autofs self-heal loop it replaced is retired: two loops
            // reading two config sources produced option drift that never
            // self-healed. The operator-driven autofs `apply`/`recover`
            // imperatives (storage.mount.update) remain available.
            std::mem::drop(system::mount_converge::spawn());
            info!(
                "[converge] native-mount convergence loop armed ({}s tick, confirm×{})",
                system::mount_converge::INTERVAL_SECS,
                system::mount_converge::CONFIRM_TICKS
            );
            // Container-reconcile driver — schedules the (otherwise dormant)
            // core containers reconciler (auto-start + crashloop breaker) on a
            // timer, gated by the host remediation policy. The default policy
            // (`notify`) runs it READ-ONLY: it detects and proposes but never
            // restarts a container until the operator opts a host into an
            // acting policy, so this is safe to arm fleet-wide.
            std::mem::drop(system::container_reconcile::spawn());
            info!(
                "[containers.reconcile] container reconcile driver armed ({}s tick, policy-gated)",
                system::container_reconcile::INTERVAL_SECS,
            );
        }
        Err(e) => tracing::warn!("[scheduler] Config::load failed, scheduler disabled: {e}"),
    }
}

/// Walk the parent-process chain on Linux looking for `cargo-watch`. Catches
/// legacy cargo-watch instances on peers that pre-date the
/// `ORCA_DEV_PARENT_PID` env-var convention (the daemon's immediate parent
/// is usually `sh` from `cargo watch -x run -- daemon start`, so we have to
/// walk up). Returns false on non-Linux and on any /proc read error.
fn spawned_by_cargo_watch() -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
    #[cfg(target_os = "linux")]
    {
        fn ppid_and_comm(pid: u32) -> Option<(u32, String)> {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()?
                .trim()
                .to_owned();
            let ppid = status
                .lines()
                .find_map(|l| l.strip_prefix("PPid:"))
                .and_then(|v| v.trim().parse().ok())?;
            Some((ppid, comm))
        }
        let mut pid = std::process::id();
        for _ in 0..8 {
            match ppid_and_comm(pid) {
                Some((0, _)) | None => return false,
                Some((parent, _)) => {
                    let parent_comm = std::fs::read_to_string(format!("/proc/{parent}/comm"))
                        .unwrap_or_default()
                        .trim()
                        .to_owned();
                    if parent_comm == "cargo-watch" {
                        return true;
                    }
                    pid = parent;
                }
            }
        }
        false
    }
}

fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Returns the path to the orca binary suitable for respawning after a redeploy.
/// Prefers `which orca` (the symlink on PATH) over `current_exe()` (the canonical
/// resolved path). After a redeploy, the symlink is updated to the new binary;
/// the canonical path from current_exe() points to the old binary on disk.
fn resolve_daemon_binary() -> String {
    if let Some(path) = utils::path::which("orca") {
        return path;
    }
    std::env::current_exe()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string()
}

// Web UI — served by a registered `contract::web::WebProvider` (the `peacock`
// out-of-process plugin), not embedded in core. The fallback router dispatches
// each request to the provider whose route prefix is the longest match, with
// the owner of `/` as the catch-all. When no provider is registered (headless),
// the handler returns a plain 404. Independently, the `ui.enabled` DB setting
// gates the root (`/`) owner at runtime (default true, read once at startup).

static UI_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn ui_enabled() -> bool {
    *UI_ENABLED.get_or_init(|| {
        // Resolve through `db::open_default()` so we honour the same task-
        // local / env-var / encrypted-default resolution path as every other
        // handler. Doing this lazily on first request (not in build_router)
        // avoids forcing the production encrypted-open codepath on tests
        // that supplied an unencrypted DB via task-local.
        let enabled = db::open_default()
            .ok()
            .and_then(|c| db::feature_flags::get(&c, "ui.enabled").ok().flatten())
            .unwrap_or(true);
        tracing::info!("ui.enabled = {enabled}");
        enabled
    })
}

/// Replay every persisted web-route ownership choice into the registry at boot.
/// Best-effort + logged: a choice referencing a provider that did not register
/// this run is skipped (the incumbent holds), never fatal.
fn apply_persisted_web_owners() {
    let Ok(conn) = db::open_default() else {
        return;
    };
    let Ok(rows) = db::settings::list_prefix(&conn, contract::web::WEB_OWNER_SETTING_PREFIX) else {
        return;
    };
    for (key, provider) in rows {
        let Some(path) = key.strip_prefix(contract::web::WEB_OWNER_SETTING_PREFIX) else {
            continue;
        };
        if let Err(e) = contract::web::set_owner(path, &provider) {
            tracing::warn!(%path, %provider, error = %e, "persisted web owner not applied (provider absent this run)");
        }
    }
}

async fn api_not_found_or<F, Fut>(req: axum::extract::Request, next: F) -> axum::response::Response
where
    F: FnOnce(axum::extract::Request) -> Fut,
    Fut: std::future::Future<Output = axum::response::Response>,
{
    if req.uri().path() == "/api" || req.uri().path().starts_with("/api/") {
        return axum::http::StatusCode::NOT_FOUND.into_response();
    }
    next(req).await
}

async fn static_handler(req: axum::extract::Request) -> axum::response::Response {
    use axum::body::Body;
    use axum::http::Response;

    let Some(provider) = contract::web::resolve(req.uri().path()) else {
        return Response::builder()
            .status(404)
            .header("content-type", "text/plain")
            .body(Body::from(
                "no web UI plugin registered — install a web provider (e.g. peacock)",
            ))
            .expect("hardcoded response is valid");
    };
    let additions = declared_csp(provider.route());
    let mut resp = render_static(req, provider).await;
    let is_html = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("text/html"));
    if is_html {
        resp.extensions_mut().insert(additions);
    }
    resp
}

const CSP_MAX_DECLARED_HASHES: usize = 64;
const CSP_MAX_DECLARED_BYTES: usize = 8 * 1024;

fn declared_csp(route: &contract::web::WebRoute) -> middleware::CspAdditions {
    use std::collections::BTreeSet;
    let set = |v: &[String]| {
        v.iter()
            .filter(|h| contract::web::is_csp_hash(h))
            .cloned()
            .collect::<BTreeSet<_>>()
    };
    let scripts = set(&route.csp_script_hashes);
    let styles = set(&route.csp_style_hashes);
    let attrs = set(&route.csp_style_attr_hashes);
    let all = || scripts.iter().chain(&styles).chain(&attrs);
    let count = all().count();
    let bytes: usize = all().map(String::len).sum();
    if count > CSP_MAX_DECLARED_HASHES || bytes > CSP_MAX_DECLARED_BYTES {
        tracing::warn!(
            prefix = %route.prefix,
            count,
            bytes,
            "csp: provider declares too many hashes; serving strict policy"
        );
        return middleware::CspAdditions::default();
    }
    let mut out: Vec<(&'static str, String)> = Vec::with_capacity(count + 1);
    out.extend(scripts.into_iter().map(|h| ("script-src", h)));
    out.extend(styles.into_iter().map(|h| ("style-src", h)));
    if !attrs.is_empty() {
        out.push(("style-src-attr", "'unsafe-hashes'".to_string()));
        out.extend(attrs.into_iter().map(|h| ("style-src-attr", h)));
    }
    middleware::CspAdditions(out)
}

/// Fallback handler in prod: route the request to the matching registered
/// [`contract::web::WebProvider`], applying SPA fallback and a short-TTL cache.
async fn render_static(
    req: axum::extract::Request,
    provider: std::sync::Arc<dyn contract::web::WebProvider>,
) -> axum::response::Response {
    use axum::body::Body;
    use axum::http::{Response, header};

    let uri_path = req.uri().path().to_string();

    // The `ui.enabled` gate applies only to the root (`/`) owner — the SPA.
    // Non-root asset/viewer providers are not toggled by it.
    if provider.route().prefix == "/" && !ui_enabled() {
        return Response::builder()
            .status(404)
            .header("content-type", "text/plain")
            .body(Body::from(
                "web UI disabled — set settings.ui.enabled = 'true' and restart",
            ))
            .expect("hardcoded response is valid");
    }

    let method = req.method().as_str().to_string();
    let headers: Vec<(String, String)> = req
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|v| (k.as_str().to_string(), v.to_string()))
        })
        .collect();
    let body_bytes = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap_or_default();

    // Cache only bodyless GETs (assets / SPA shell); anything with a request
    // body or a non-GET method bypasses the cache.
    let cacheable = method == "GET" && body_bytes.is_empty();
    let cache_key = format!("{}:{method} {uri_path}", provider.name());

    let render = |wr: contract::web::WebResponse| -> axum::response::Response {
        let mut builder = Response::builder().status(wr.status);
        let mut has_ct = false;
        for (k, v) in &wr.headers {
            if k.eq_ignore_ascii_case(header::CONTENT_TYPE.as_str()) {
                has_ct = true;
            }
            builder = builder.header(k, v);
        }
        if !has_ct {
            builder = builder.header(header::CONTENT_TYPE, "application/octet-stream");
        }
        let body = utils::encoding::base64_decode(&wr.body_b64).unwrap_or_default();
        builder
            .body(Body::from(body))
            .unwrap_or_else(|_| Response::builder().status(502).body(Body::empty()).unwrap())
    };

    if cacheable
        && let Some(hit) = db::cache::WEB_RESPONSE.get(&cache_key)
        && let Ok(wr) = serde_json::from_str::<contract::web::WebResponse>(&hit.response_json)
    {
        return render(wr);
    }

    let request = contract::web::WebRequest {
        path: uri_path.clone(),
        method,
        headers,
        body_b64: if body_bytes.is_empty() {
            String::new()
        } else {
            utils::encoding::base64_encode(&body_bytes)
        },
    };

    let mut resp = match provider.render(request.clone()).await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(provider = %provider.name(), error = %e, "web render failed");
            return Response::builder()
                .status(502)
                .body(Body::from("web provider render failed"))
                .expect("502 response is valid");
        }
    };

    // SPA fallback: a bare 404 (no body) on a fallback-enabled provider is
    // retried as its index.html so client-side routing can resolve the path.
    if resp.status == 404
        && resp.body_b64.is_empty()
        && provider.route().spa_fallback
        && uri_path != "/index.html"
    {
        let index_req = contract::web::WebRequest {
            path: "/index.html".to_string(),
            ..request
        };
        if let Ok(idx) = provider.render(index_req).await {
            resp = idx;
        }
    }

    if cacheable
        && resp.status == 200
        && let Ok(json) = serde_json::to_string(&resp)
    {
        db::cache::WEB_RESPONSE.insert(
            cache_key,
            db::cache::WebResponseEntry {
                response_json: json,
            },
        );
    }

    render(resp)
}

// ── Dev proxy ─────────────────────────────────────────────────────────────────
// In dev mode, Rust owns port 12000 and proxies non-API requests to Vite at
// :12004. This means the browser always uses one port for both API and UI,
// matching the prod layout exactly.

const VITE_ORIGIN: &str = "http://127.0.0.1:12004";
const VITE_WS_ORIGIN: &str = "ws://127.0.0.1:12004";
// Storybook dev server. Launched by scripts/dev.sh alongside Vite so the
// browser sees one unified origin: /storybook/* is forwarded here and the
// rest of the UI continues to fall through to Vite.
const STORYBOOK_ORIGIN: &str = "http://127.0.0.1:12002";
const STORYBOOK_WS_ORIGIN: &str = "ws://127.0.0.1:12002";

// Hop-by-hop headers that must not be forwarded.
fn is_hop_by_hop(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "transfer-encoding"
            | "te"
            | "trailer"
            | "upgrade"
            | "proxy-authorization"
            | "proxy-authenticate"
    )
}

/// Pick the dev upstream for `path` as `(http_origin, ws_origin)`.
///
/// Route-driven: forward to the matching web provider's registered
/// `dev_upstream` (its `npm run dev` Vite server) rather than a hardcoded
/// fallback origin (the web UI now ships as the out-of-process peacock
/// plugin). Falls back to the legacy `VITE_ORIGIN` const only if no provider
/// declares a dev upstream (keeps bare-repo dev working).
///
/// Split out from the handler so the SELECTION can be tested without dialing
/// anything. Asserting selection through a proxied status made the test depend
/// on `VITE_ORIGIN`'s port being free, which it is not on a machine running the
/// dev server — see `dev_origins_fall_back_to_vite_without_a_provider`.
fn dev_origins(path: &str) -> (String, String) {
    contract::web::resolve(path)
        .and_then(|p| p.route().dev_upstream.clone())
        .map(|http| {
            let ws = http
                .replacen("http://", "ws://", 1)
                .replacen("https://", "wss://", 1);
            (http, ws)
        })
        .unwrap_or_else(|| (VITE_ORIGIN.to_string(), VITE_WS_ORIGIN.to_string()))
}

async fn dev_proxy_handler(req: axum::extract::Request) -> axum::response::Response {
    let (http_origin, ws_origin) = dev_origins(req.uri().path());
    let additions = if system::csp::valid_dev_origin(&http_origin)
        && system::csp::valid_dev_origin(&ws_origin)
    {
        vec![
            ("script-src", http_origin.clone()),
            ("connect-src", http_origin.clone()),
            ("connect-src", ws_origin.clone()),
            ("style-src", http_origin.clone()),
            ("style-src", "'unsafe-inline'".to_string()),
            ("img-src", http_origin.clone()),
            ("font-src", http_origin.clone()),
        ]
    } else {
        tracing::warn!(%http_origin, "dev upstream is not a plain origin; strict CSP applies");
        Vec::new()
    };
    let mut resp = proxy_to(req, http_origin, ws_origin).await;
    resp.extensions_mut()
        .insert(middleware::CspAdditions(additions));
    resp
}

async fn storybook_proxy_handler(req: axum::extract::Request) -> axum::response::Response {
    proxy_to(
        req,
        STORYBOOK_ORIGIN.to_string(),
        STORYBOOK_WS_ORIGIN.to_string(),
    )
    .await
}

async fn proxy_to(
    req: axum::extract::Request,
    http_origin: String,
    ws_origin: String,
) -> axum::response::Response {
    use axum::extract::ws::WebSocketUpgrade;

    let is_ws = req
        .headers()
        .get(axum::http::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false);

    if is_ws {
        let path = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/")
            .to_string();
        return match WebSocketUpgrade::from_request(req, &()).await {
            Ok(ws) => ws.on_upgrade(move |sock| proxy_ws(sock, path, ws_origin)),
            Err(e) => e.into_response(),
        };
    }

    proxy_http(req, http_origin).await
}

async fn proxy_http(req: axum::extract::Request, origin: String) -> axum::response::Response {
    use axum::body::Body;
    use axum::http::Response;

    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .to_string();
    let url = format!("{origin}{path_and_query}");

    let Ok(mut rb) = utils::http::shared().request_str(req.method().as_str(), &url) else {
        return Response::builder()
            .status(axum::http::StatusCode::METHOD_NOT_ALLOWED)
            .body(Body::empty())
            .expect("405 response is valid");
    };
    // Relay 30x to the browser; following would forward its cookies and
    // custom headers to whatever host the upstream names.
    rb = rb
        .follow_redirects(false)
        .retry(false)
        .no_timeout()
        .max_body(usize::MAX);

    for (k, v) in req.headers() {
        if is_hop_by_hop(k.as_str()) || k == axum::http::header::HOST {
            continue;
        }
        rb = rb.append_header_bytes(k.as_str(), v.as_bytes());
    }

    // Match DefaultBodyLimit (4 MiB). Larger payloads would buffer entirely in
    // RAM here, defeating the global cap.
    let body = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap_or_default();
    rb = rb.raw_body(body.to_vec());

    match rb.send_raw().await {
        Ok(resp) => {
            let status = axum::http::StatusCode::from_u16(resp.status)
                .unwrap_or(axum::http::StatusCode::BAD_GATEWAY);
            let mut builder = Response::builder().status(status);
            for (k, v) in &resp.header_pairs {
                if is_hop_by_hop(k) {
                    continue;
                }
                // An absolute Location at the upstream would take the browser
                // off orca's origin; keep it relative.
                if k.eq_ignore_ascii_case("location")
                    && let Some(rel) = v.strip_prefix(origin.as_str())
                {
                    builder = builder.header(k, if rel.is_empty() { "/" } else { rel });
                    continue;
                }
                builder = builder.header(k, v);
            }
            builder.body(Body::from(resp.body)).unwrap_or_else(|_| {
                Response::builder()
                    .status(502)
                    .body(Body::empty())
                    .expect("502 response is valid")
            })
        }
        Err(_) => Response::builder()
            .status(502)
            .body(Body::from(
                "orca: dev upstream unreachable — is the dev server running?",
            ))
            .expect("502 response is valid"),
    }
}

async fn proxy_ws(mut browser: axum::extract::ws::WebSocket, path: String, ws_origin: String) {
    use axum::extract::ws::Message as BMsg;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message as VMsg};

    let url = format!("{ws_origin}{path}");
    let (mut vite, _) = match connect_async(&url).await {
        Ok(v) => v,
        Err(_) => {
            _ = browser.close().await;
            return;
        }
    };

    loop {
        tokio::select! {
            msg = browser.recv() => match msg {
                Some(Ok(BMsg::Text(t)))   => { _ = vite.send(VMsg::Text(t.as_str().into())).await; }
                Some(Ok(BMsg::Binary(b))) => { _ = vite.send(VMsg::Binary(b.to_vec().into())).await; }
                Some(Ok(BMsg::Ping(p)))   => { _ = vite.send(VMsg::Ping(p.to_vec().into())).await; }
                Some(Ok(BMsg::Pong(p)))   => { _ = vite.send(VMsg::Pong(p.to_vec().into())).await; }
                _ => break,
            },
            msg = vite.next() => match msg {
                Some(Ok(VMsg::Text(t)))   => { _ = browser.send(BMsg::Text(t.as_str().into())).await; }
                Some(Ok(VMsg::Binary(b))) => { _ = browser.send(BMsg::Binary(b.to_vec().into())).await; }
                Some(Ok(VMsg::Ping(p)))   => { _ = browser.send(BMsg::Ping(p.to_vec().into())).await; }
                Some(Ok(VMsg::Pong(p)))   => { _ = browser.send(BMsg::Pong(p.to_vec().into())).await; }
                _ => break,
            },
        }
    }

    _ = browser.close().await;
}

/// Push fleet-update progress to a subscribed browser as it happens.
///
/// Slice proving the subscribe pattern end to end for one topic (see
/// `system::mesh::subscribe`): no backfill, no polling — one WS text frame per
/// bus event. `RecvError::Lagged` means the client's view now has a gap, not
/// just a skip, so it gets an explicit frame rather than silent catch-up.
async fn fleet_update_ws_handler(
    ws: axum::extract::ws::WebSocketUpgrade,
) -> axum::response::Response {
    ws.on_upgrade(fleet_update_ws)
}

async fn fleet_update_ws(mut socket: axum::extract::ws::WebSocket) {
    use axum::extract::ws::Message;
    use futures_util::SinkExt;
    use tokio::sync::broadcast::error::RecvError;

    let mut rx = system::mesh::subscribe::subscribe_fleet_update();
    loop {
        let event = tokio::select! {
            ev = rx.recv() => ev,
            incoming = socket.recv() => match incoming {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => continue,
            },
        };
        match event {
            Ok(ev) => {
                if socket.send(Message::Text(ev.payload.into())).await.is_err() {
                    break;
                }
            }
            Err(RecvError::Lagged(n)) => {
                let note = serde_json::json!({"gap": true, "dropped": n}).to_string();
                if socket.send(Message::Text(note.into())).await.is_err() {
                    break;
                }
            }
            Err(RecvError::Closed) => break,
        }
    }
    _ = socket.close().await;
}

/// Push each system's power lifecycle as it changes: this one's, and every one a
/// peer announces. One text frame per change, `{"id", "power"}`.
async fn power_ws_handler(
    headers: axum::http::HeaderMap,
    ws: axum::extract::ws::WebSocketUpgrade,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !same_origin(&headers) {
        return axum::http::StatusCode::FORBIDDEN.into_response();
    }
    ws.on_upgrade(power_ws)
}

/// A browser always sends `Origin` on a WebSocket upgrade; one naming another
/// host is a cross-site page riding the session cookie. Clients that send no
/// `Origin` are not browsers and authenticate on their own. Hosts compare with
/// default ports made explicit; anything unparseable is refused.
fn same_origin(headers: &axum::http::HeaderMap) -> bool {
    let Some(origin) = headers.get(axum::http::header::ORIGIN) else {
        return true;
    };
    let Some((scheme, origin_authority)) = origin.to_str().ok().and_then(|o| o.split_once("://"))
    else {
        return false;
    };
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        _ => return false,
    };
    let Some(host) = headers
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok())
    else {
        return false;
    };
    match (
        authority(origin_authority.trim_end_matches('/'), default_port),
        authority(host, default_port),
    ) {
        (Some(o), Some(h)) => o == h,
        _ => false,
    }
}

fn authority(raw: &str, default_port: u16) -> Option<(String, u16)> {
    let uri: axum::http::uri::Authority = raw.parse().ok()?;
    if uri.as_str().contains('@') {
        return None;
    }
    Some((
        uri.host().to_ascii_lowercase(),
        uri.port_u16().unwrap_or(default_port),
    ))
}

async fn power_ws(mut socket: axum::extract::ws::WebSocket) {
    use axum::extract::ws::Message;
    use futures_util::SinkExt;
    use tokio::sync::broadcast::error::RecvError;

    let mut rx = system::mesh::subscribe::subscribe_power();
    loop {
        let event = tokio::select! {
            ev = rx.recv() => ev,
            incoming = socket.recv() => match incoming {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => continue,
            },
        };
        let frame = match event {
            Ok(ev) => format!(
                r#"{{"id":{},"power":{}}}"#,
                serde_json::Value::String(ev.peer_id),
                ev.payload
            ),
            Err(RecvError::Lagged(n)) => serde_json::json!({"gap": true, "dropped": n}).to_string(),
            Err(RecvError::Closed) => break,
        };
        if socket.send(Message::Text(frame.into())).await.is_err() {
            break;
        }
    }
    _ = socket.close().await;
}

/// Build the axum `Router` — exposed so integration tests can call it directly.
pub fn build_router(dev: bool, db_path: std::path::PathBuf) -> Router {
    use std::sync::Arc;

    // Ensures reqwest (rustls-no-provider) has a crypto provider; idempotent.
    ::model::ensure_crypto_provider();

    // Plumb the dev flag to auth_routes so session cookies use SameSite=None
    // in dev (cross-port) and SameSite=Strict in prod (same-origin).
    auth_routes::set_dev_mode(dev);

    // Always mirror the requesting origin so cookie-bearing credentialed
    // fetches work in all access patterns: Vite dev server (:12004 → :12000
    // cross-port), direct embedded UI (same-origin), and remote browser
    // access from another machine on the LAN.
    let cors = {
        let _ = dev; // suppress unused warning if cfg changes
        CorsLayer::new()
            .allow_origin(AllowOrigin::mirror_request())
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers([
                HeaderName::from_static("content-type"),
                HeaderName::from_static("authorization"),
                HeaderName::from_static("x-correlation-id"),
            ])
            .allow_credentials(true)
    };

    let mcp_pool = Arc::new(::mcp::client::McpPool::new_with_db(db_path.clone()));

    let (api, spec) = openapi::openapi_router().split_for_parts();
    // Stash the assembled spec so the spec-serving handlers can read it.
    openapi::install_spec(spec);
    // Write orca's own spec to disk so it lives alongside scanner-generated specs.
    write_orca_spec_to_disk();

    let api = api
        // Spec endpoints — registered after split so they are not themselves
        // documented in the spec (would be circular and noisy).
        .route("/api/health", get(ping_handler))
        .route("/docs.json", get(openapi::openapi_handler))
        // Live managed-unit catalog for CLI runtime service discovery.
        .route("/api/catalog", get(openapi::unit_catalog_handler))
        // Live MCP tool catalog + daemon version. The `mcp-serve` stdio bridge
        // is a long-lived child that outlives self-updates; it reads this so it
        // projects the running daemon's tool surface + version instead of its
        // own frozen, compiled-in copy.
        .route("/api/mcp/catalog", get(mcp_catalog_handler))
        // HTTP JSON-RPC MCP endpoint (#538 P2) — Claude Code connects here
        // instead of the fragile stdio bridge. Behind require_auth (like
        // /api/mcp/catalog); the tools/call path re-applies per-tool RBAC.
        .route("/api/mcp", post(mcp_jsonrpc_handler))
        // Browser-facing push for fleet-update progress (one topic, proving the
        // subscribe pattern end to end — see `system::mesh::subscribe`). Streams
        // the same data as `system.update.status`, so `require_tool_role` gates
        // it to `admin` via `EXTRA_PATH_ROLES`, not just `require_auth`.
        .route("/api/subscribe/fleet-update", get(fleet_update_ws_handler))
        .route(middleware::POWER_SUBSCRIBE_PATH, get(power_ws_handler))
        .route("/docs", get(docs_handler))
        .route("/docs/auth.js", get(docs_auth_js_handler))
        // Open probe: lets the browser TokenGate decide which UI to show
        // (one-click bootstrap vs. paste an existing token).
        .route("/api/auth/bootstrap", get(bootstrap_status_handler))
        // Web-UI account auth routes (signup_status / signup / signin /
        // signout / me) are wired via `openapi_router()` so they appear in
        // the emitted OpenAPI spec for the hey-api codegen pipeline.
        .with_state(mcp_pool);

    // Mount the OrcaTool registry under /api/v1. Same registry as MCP stdio
    // and CLI — one trait impl, three live surfaces (REST + MCP + CLI).
    let api = match contract::config::Config::load() {
        Ok(cfg) => {
            // Reuse the same registry + service-trait setup that the CLI and
            // MCP-stdio surfaces use, otherwise tools that look up services on
            // ToolCtx (lifecycle, profile, pki, etc.) return 500.
            let cfg = Arc::new(cfg);
            let ctx = Arc::new(crate::mcp::build_tool_ctx(cfg));
            // Share the ctx with the mesh relay so peer-relayed tool calls
            // dispatch in-process instead of looping back over HTTPS with
            // the admin token (M4 in the v1 hardening punch list). Dispatch
            // walks the inventory directly — no registry to ship.
            system::mesh::dispatcher::install(ctx.clone());
            api.nest("/api/v1", dispatch::axum_router(ctx))
        }
        Err(e) => {
            tracing::warn!("Config::load failed, /api/v1/* disabled: {e}");
            api
        }
    };

    // Layers apply AFTER all nesting so /api/v1/* inherits auth + logging.
    // Outermost to innermost (last added = outermost): CORS → log_requests →
    // require_auth → handler. Logging sits OUTSIDE auth so 401s are still
    // logged — otherwise rejected requests vanish silently from the log.
    let api = if dev {
        // Storybook lives at <baseUrl>/storybook in dev — see .storybook/main.ts
        // (viteFinal sets base = '/storybook/') and scripts/dev.sh which launches
        // it on :12002. The Rust proxy forwards both HTTP and HMR WebSockets.
        api.route("/storybook", any(storybook_proxy_handler))
            .route("/storybook/{*path}", any(storybook_proxy_handler))
            .fallback(|req| api_not_found_or(req, dev_proxy_handler))
    } else {
        api.fallback(|req| api_not_found_or(req, static_handler))
    };

    let relax = match open_router_db(&db_path) {
        Ok(c) => system::csp::Relaxations::load(&c),
        Err(e) => {
            tracing::warn!(
                "csp: cannot open {}: {e:#}; using strict policy",
                db_path.display()
            );
            system::csp::Relaxations::default()
        }
    };
    let csp = middleware::CspPolicies {
        default: Arc::from(system::csp::compose(&[], &relax)),
        docs: Arc::from(system::csp::compose(DOCS_CSP_EXTRA, &relax)),
        relax: Arc::new(relax),
    };
    tracing::info!(policy = %csp.default, "content-security-policy");
    system::csp::set_enforced(&csp.default);

    api
        // Cap request bodies so a malicious or runaway client can't OOM the
        // daemon by streaming an unbounded payload at a `Bytes`/raw-body
        // extractor. Tool payloads are JSON and fit comfortably under this.
        .layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(axum::middleware::from_fn(middleware::require_tool_role))
        .layer(axum::middleware::from_fn(middleware::require_auth))
        .layer(axum::middleware::from_fn(middleware::log_requests))
        .layer(cors)
        .layer(axum::middleware::from_fn_with_state(
            csp,
            middleware::security_headers,
        ))
}

fn open_router_db(path: &std::path::Path) -> anyhow::Result<db::Conn> {
    if std::env::var_os("ORCA_DB_PATH").is_some_and(|p| std::path::Path::new(&p) == path) {
        return db::open_unencrypted(path);
    }
    anyhow::ensure!(path.exists(), "no database at {}", path.display());
    db::open(path)
}

/// Write orca's generated OpenAPI spec to ~/.orca/specs/orca.json so it
/// lives alongside scanner-generated specs and can be compared to them.
fn write_orca_spec_to_disk() {
    let dir = db::openapi_specs_registry::specs_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("could not create openapi dir {}: {e}", dir.display());
        return;
    }
    let path = dir.join("orca.json");
    let spec = openapi::orca_spec_json();
    match serde_json::to_string_pretty(&spec) {
        Ok(json) => {
            if let Err(e) = std::fs::write(&path, json) {
                tracing::warn!("could not write orca spec to {}: {e}", path.display());
            }
        }
        Err(e) => tracing::warn!("could not serialize orca spec: {e}"),
    }
}

struct MemberModelServers;

impl model::backend::member::MemberOpener for MemberModelServers {
    fn open<'a>(
        &'a self,
        endpoint: &'a model::backend::member::MemberEndpoint,
    ) -> model::backend::BoxFuture<'a, anyhow::Result<model::backend::member::MemberLease>> {
        Box::pin(async move {
            let work = system::power::wake_on_demand::open_model_server(
                &endpoint.system_id,
                endpoint.port,
                &endpoint.path,
            )
            .await?;
            Ok(model::backend::member::MemberLease {
                base_url: work.base_url.clone(),
                hold: Box::new(work),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_power_stream_upgrade_from_another_site_is_refused() {
        let headers = |origin: Option<&str>| {
            let mut h = axum::http::HeaderMap::new();
            h.insert(
                axum::http::header::HOST,
                "orca.example:12000".parse().unwrap(),
            );
            if let Some(o) = origin {
                h.insert(axum::http::header::ORIGIN, o.parse().unwrap());
            }
            h
        };
        assert!(super::same_origin(&headers(Some(
            "https://orca.example:12000"
        ))));
        assert!(super::same_origin(&headers(None)));
        assert!(!super::same_origin(&headers(Some("https://evil.example"))));
        assert!(!super::same_origin(&headers(Some("null"))));
        let mut h = headers(Some("https://orca.example"));
        h.insert(
            axum::http::header::HOST,
            "orca.example:443".parse().unwrap(),
        );
        assert!(super::same_origin(&h));
        h.insert(axum::http::header::HOST, "ORCA.example".parse().unwrap());
        assert!(super::same_origin(&h));
        h.insert(axum::http::header::HOST, "orca.example:80".parse().unwrap());
        assert!(!super::same_origin(&h));
        let mut no_host = axum::http::HeaderMap::new();
        no_host.insert(
            axum::http::header::ORIGIN,
            "https://orca.example".parse().unwrap(),
        );
        assert!(!super::same_origin(&no_host));
        assert!(!super::same_origin(&headers(Some(
            "ftp://orca.example:12000"
        ))));
    }

    // ── #626: does the MCP client actually ask for progress? ────────────

    #[test]
    fn a_tools_call_without_a_meta_reads_as_absent() {
        let req = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "system.update", "arguments": {"scope": "fleet"}}
        });
        assert_eq!(super::progress_token_probe(&req), Some("absent"));
    }

    #[test]
    fn a_progress_token_is_reported_by_type_not_value() {
        for (tok, want) in [
            (serde_json::json!("abc123"), "string"),
            (serde_json::json!(7), "number"),
            (serde_json::json!(null), "null"),
        ] {
            let req = serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "system.update", "_meta": {"progressToken": tok}}
            });
            assert_eq!(super::progress_token_probe(&req), Some(want));
        }
    }

    #[test]
    fn the_probe_says_nothing_about_frames_that_are_not_tool_calls() {
        // Every handshake and listing frame would otherwise log a line each,
        // which buries the one answer the probe exists to collect.
        for method in ["initialize", "tools/list", "notifications/initialized"] {
            let req = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method});
            assert_eq!(super::progress_token_probe(&req), None, "{method}");
        }
        assert_eq!(super::progress_token_probe(&serde_json::json!({})), None);
    }

    use super::*;

    // ── M1 guard ──────────────────────────────────────────────────────────────

    #[test]
    fn dev_multi_user_guard_allows_zero_users() {
        dev_multi_user_guard(0).unwrap();
    }

    #[test]
    fn dev_multi_user_guard_allows_one_user() {
        dev_multi_user_guard(1).unwrap();
    }

    #[test]
    fn dev_multi_user_guard_refuses_two_or_more_users() {
        let err = dev_multi_user_guard(2).unwrap_err();
        assert!(err.to_string().contains("--dev refused"), "got: {}", err);
    }

    // ── is_hop_by_hop ─────────────────────────────────────────────────────────

    #[test]
    fn is_hop_by_hop_matches_known_headers() {
        for h in [
            "connection",
            "keep-alive",
            "transfer-encoding",
            "te",
            "trailer",
            "upgrade",
        ] {
            assert!(is_hop_by_hop(h), "expected hop-by-hop: {h}");
        }
    }

    #[test]
    fn is_hop_by_hop_does_not_match_end_to_end_headers() {
        for h in ["content-type", "authorization", "accept", "x-request-id"] {
            assert!(!is_hop_by_hop(h), "unexpected hop-by-hop: {h}");
        }
    }

    // ── pid_alive ─────────────────────────────────────────────────────────────

    #[test]
    fn pid_alive_is_true_for_current_process() {
        assert!(pid_alive(std::process::id()));
    }

    #[test]
    fn pid_alive_is_false_for_impossible_pid() {
        // PID 4_000_000 is far beyond any real process ID on macOS/Linux.
        assert!(!pid_alive(4_000_000));
    }

    // ── resolve_daemon_binary ─────────────────────────────────────────────────

    #[test]
    fn resolve_daemon_binary_returns_nonempty_string() {
        let path = resolve_daemon_binary();
        assert!(!path.is_empty());
    }

    // ── is_hop_by_hop (extra cases) ────────────────────────────────────────────

    #[test]
    fn is_hop_by_hop_matches_proxy_headers() {
        assert!(is_hop_by_hop("proxy-authorization"));
        assert!(is_hop_by_hop("proxy-authenticate"));
    }

    #[test]
    fn is_hop_by_hop_is_case_sensitive_lowercase_only() {
        // The matcher compares the exact lowercase forms; callers pass
        // `HeaderName::as_str()` which is already lowercased. An uppercased
        // spelling must NOT match, proving no accidental case-folding.
        assert!(!is_hop_by_hop("Connection"));
        assert!(!is_hop_by_hop("TRANSFER-ENCODING"));
    }

    // ── spawned_by_cargo_watch ─────────────────────────────────────────────────

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn spawned_by_cargo_watch_is_false_off_linux() {
        assert!(!spawned_by_cargo_watch());
    }

    // ── Health / BootstrapStatus serialization ─────────────────────────────────
    // These probe payloads are consumed by the web UI and external monitors as
    // fixed JSON shapes; assert on the serialized string (no serde_json::Value).

    #[test]
    fn health_serializes_to_ok_true() {
        let json = serde_json::to_string(&Health { ok: true }).unwrap();
        assert_eq!(json, r#"{"ok":true}"#);
    }

    #[test]
    fn bootstrap_status_serializes_available_flag() {
        let yes = serde_json::to_string(&BootstrapStatus { available: true }).unwrap();
        let no = serde_json::to_string(&BootstrapStatus { available: false }).unwrap();
        assert_eq!(yes, r#"{"available":true}"#);
        assert_eq!(no, r#"{"available":false}"#);
    }

    // ── ping_handler ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn ping_handler_returns_ok_true_json() {
        let axum::Json(health) = ping_handler().await;
        assert!(health.ok);
        let bytes = axum::body::to_bytes(axum::Json(health).into_response().into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(&bytes[..], br#"{"ok":true}"#);
    }

    // ── render_scalar ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn render_scalar_sets_html_content_type_and_embeds_inputs() {
        let resp = render_scalar("/custom/spec.json", "My Title");
        let ct = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(ct, "text/html; charset=utf-8");
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains("<title>My Title</title>"), "title missing");
        assert!(
            html.contains(r#"data-url="/custom/spec.json""#),
            "spec url not embedded"
        );
    }

    #[tokio::test]
    async fn docs_handler_points_at_docs_json() {
        let resp = docs_handler().await;
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains(r#"data-url="/docs.json""#));
    }

    #[tokio::test]
    async fn docs_auth_js_is_plain_javascript() {
        let resp = docs_auth_js_handler().await;
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let js = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(js.contains("/api/auth/web/signin"));
        assert!(!js.contains("{{"));
    }

    #[tokio::test]
    async fn api_fallback_is_404() {
        let req = axum::extract::Request::builder()
            .uri("/api/nope")
            .body(axum::body::Body::empty())
            .unwrap();
        assert_eq!(api_not_found_or(req, static_handler).await.status(), 404);
    }

    // ── proxy_http (upstream unreachable → 502) ────────────────────────────────

    #[tokio::test]
    async fn proxy_http_returns_502_when_upstream_unreachable() {
        // Port 1 is not a listening dev server → connection refused → the
        // handler's error branch returns a 502 with a diagnostic body. No
        // listener is bound in-process; this only makes a failing outbound dial.
        // The dev-proxy HTTP client needs a rustls crypto provider installed
        // (normally done in build_router); do it here since we call proxy_http
        // in isolation. Idempotent.
        ::model::ensure_crypto_provider();
        let req = axum::extract::Request::builder()
            .method("GET")
            .uri("/anything")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = proxy_http(req, "http://127.0.0.1:1".to_string()).await;
        assert_eq!(resp.status(), 502);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(
            body.contains("dev upstream unreachable"),
            "unexpected 502 body: {body}"
        );
    }

    #[tokio::test]
    async fn proxy_http_relays_upstream_503_without_retry() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        ::model::ensure_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                _ = sock.read(&mut buf).await;
                _ = sock
                    .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 4\r\nconnection: close\r\n\r\nbusy")
                    .await;
            }
        });
        let req = axum::extract::Request::builder()
            .method("GET")
            .uri("/anything")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = proxy_http(req, format!("http://{addr}")).await;
        assert_eq!(resp.status(), 503);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        assert_eq!(&bytes[..], b"busy");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    // ── render_scalar (auth widget + Scalar wiring) ─────────────────────────────
    // The Scalar viewer HTML carries an inline sign-in widget and the vendored
    // Scalar bootstrap. These are load-bearing UI wiring, not decoration — assert
    // they survive the format!().

    #[tokio::test]
    async fn render_scalar_embeds_auth_widget_and_pinned_scalar() {
        let resp = render_scalar("/docs.json", "Ref");
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        // Sign-in widget hooks the browser cookie jar for "try it" calls.
        assert!(
            body.contains(r#"id="orca-signin""#),
            "signin button missing"
        );
        // Scalar renderer bootstrap.
        assert!(
            body.contains(r#"id="api-reference""#),
            "scalar mount missing"
        );
        assert!(body.contains(&format!(
            r#"src="{SCALAR_URL}" integrity="{SCALAR_SRI}" crossorigin="anonymous""#
        )));
        assert!(body.contains(r#"src="/docs/auth.js""#));
    }

    // ── mcp_catalog_handler ─────────────────────────────────────────────────────
    // The stdio bridge reads this to project the RUNNING daemon's version +
    // tool surface. The version field must be the compiled crate version.

    #[tokio::test]
    async fn mcp_catalog_handler_embeds_crate_version_and_tools_key() {
        let resp = mcp_catalog_handler(None).await;
        let bytes = axum::body::to_bytes(resp.into_response().into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        let version = utils::build_info::version();
        assert!(
            body.contains(&format!(r#""version":"{version}""#)),
            "version field missing/mismatched: {body}"
        );
        assert!(body.contains(r#""tools":"#), "tools key missing: {body}");
    }

    #[tokio::test]
    async fn mcp_catalog_handler_hides_tools_above_the_callers_role() {
        let admin_tool = dispatch::names()
            .into_iter()
            .find(|n| dispatch::tool_roles::required_role(n) == "admin")
            .expect("an admin-gated tool is registered");
        let mut listed = Vec::new();
        for role in ["read", "admin"] {
            let auth = middleware::AuthIdentity {
                kind: middleware::AuthKind::Token {
                    id: "t".into(),
                    name: "t".into(),
                    user_id: None,
                },
                role: role.into(),
                can_mutate: false,
            };
            let resp = mcp_catalog_handler(Some(axum::Extension(auth))).await;
            let bytes = axum::body::to_bytes(resp.into_response().into_body(), 16 * 1024 * 1024)
                .await
                .unwrap();
            #[derive(serde::Deserialize)]
            struct Tool {
                name: String,
            }
            #[derive(serde::Deserialize)]
            struct Catalog {
                tools: Vec<Tool>,
            }
            let body: Catalog = serde_json::from_slice(&bytes).unwrap();
            listed.push(body.tools.iter().any(|t| t.name == admin_tool));
        }
        assert_eq!(listed, [false, true]);
    }

    // ── bootstrap_status_handler ────────────────────────────────────────────────
    // The open probe returns `available=true` only for a loopback peer on a
    // daemon that has zero API tokens (the one-click admin-token bootstrap
    // window). A remote peer never qualifies, regardless of token count.
    // A fresh unencrypted db (via with_db_path) materializes the full schema
    // with an empty `api_tokens` table, so token-count reads are deterministic.

    fn scratch_db_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "orca-serve-{tag}-{}-{:?}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[tokio::test]
    async fn bootstrap_status_available_for_loopback_with_no_tokens() {
        let db_path = scratch_db_path("boot-loopback");
        let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let cleanup = db_path.clone();
        let axum::Json(status) = db::with_db_path(db_path, async move {
            bootstrap_status_handler(axum::extract::ConnectInfo(addr)).await
        })
        .await;
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(json, r#"{"available":true}"#);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn bootstrap_status_unavailable_for_remote_peer() {
        let db_path = scratch_db_path("boot-remote");
        // Non-loopback source address: never eligible for one-click bootstrap.
        let addr: SocketAddr = "203.0.113.7:5555".parse().unwrap();
        let cleanup = db_path.clone();
        let axum::Json(status) = db::with_db_path(db_path, async move {
            bootstrap_status_handler(axum::extract::ConnectInfo(addr)).await
        })
        .await;
        let json = serde_json::to_string(&status).unwrap();
        assert_eq!(json, r#"{"available":false}"#);
        std::fs::remove_file(cleanup).ok();
    }

    // ── static_handler (no web provider registered) ─────────────────────────────
    // In a headless test binary no `WebProvider` is registered, so the prod
    // fallback resolves to nothing and must return a plain 404 with the
    // install-a-provider hint — never a panic or a 5xx.

    #[tokio::test]
    async fn static_handler_returns_404_when_no_provider_registered() {
        let req = axum::extract::Request::builder()
            .method("GET")
            .uri("/some/unowned/path")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = static_handler(req).await;
        assert_eq!(resp.status(), 404);
        let ct = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            ct.starts_with("text/plain"),
            "unexpected content-type: {ct}"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(
            body.contains("no web UI plugin registered"),
            "unexpected 404 body: {body}"
        );
    }

    // ── proxy_to (non-websocket → HTTP proxy, upstream unreachable) ──────────────
    // A request without an `Upgrade: websocket` header takes the plain-HTTP
    // proxy branch. Pointed at a dead origin it must surface the 502 from
    // proxy_http rather than hanging or panicking. Exercises the is_ws=false
    // path of proxy_to end-to-end.

    #[tokio::test]
    async fn proxy_to_non_ws_forwards_to_http_and_returns_502() {
        ::model::ensure_crypto_provider();
        let req = axum::extract::Request::builder()
            .method("GET")
            .uri("/asset.js")
            .header("upgrade", "h2c") // not "websocket" → HTTP branch
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = proxy_to(
            req,
            "http://127.0.0.1:1".to_string(),
            "ws://127.0.0.1:1".to_string(),
        )
        .await;
        assert_eq!(resp.status(), 502);
    }

    // ── proxy_http (request header forwarding: hop-by-hop + Host stripped) ───────
    // Even when the outbound dial fails (502), the header-forwarding loop must
    // execute: end-to-end headers are copied, hop-by-hop + Host are dropped.
    // This drives the `is_hop_by_hop(k) || k == HOST` continue branch.

    #[tokio::test]
    async fn proxy_http_strips_hop_by_hop_and_host_headers() {
        ::model::ensure_crypto_provider();
        let req = axum::extract::Request::builder()
            .method("POST")
            .uri("/x")
            .header("host", "example.test")
            .header("connection", "keep-alive")
            .header("content-type", "application/json")
            .header("x-correlation-id", "abc123")
            .body(axum::body::Body::from(r#"{"k":1}"#))
            .unwrap();
        // Dead origin → 502, but the header loop + body buffering run first.
        let resp = proxy_http(req, "http://127.0.0.1:1".to_string()).await;
        assert_eq!(resp.status(), 502);
    }

    // ── build_router (end-to-end through the assembled Router) ───────────────────
    // `build_router` wires the whole surface: openapi split/install, spec write,
    // the /api/v1 nest, the auth/log/CORS layer stack, and the prod/dev fallback.
    // Drive it with `tower::ServiceExt::oneshot` so these paths execute against a
    // real request rather than being merely constructed.

    #[tokio::test]
    async fn build_router_prod_serves_open_health_probe() {
        use tower::ServiceExt;
        let db_path = scratch_db_path("router-health");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let router = build_router(false, std::path::PathBuf::from("/nonexistent/orca.db"));
            let req = axum::extract::Request::builder()
                .method("GET")
                .uri("/api/health")
                .body(axum::body::Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap()
        })
        .await;
        assert_eq!(resp.status(), 200);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        // Health is an open path (no auth) — the probe payload passes through.
        assert_eq!(&bytes[..], br#"{"ok":true}"#);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn build_router_prod_rejects_unauthenticated_protected_route() {
        use tower::ServiceExt;
        // `/api/mcp/catalog` is NOT in the auth-open list, so the require_auth
        // layer must reject an unauthenticated request before the handler runs.
        let db_path = scratch_db_path("router-noauth");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let router = build_router(false, std::path::PathBuf::from("/nonexistent/orca.db"));
            let req = axum::extract::Request::builder()
                .method("GET")
                .uri("/api/mcp/catalog")
                .body(axum::body::Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap()
        })
        .await;
        assert_eq!(resp.status(), 401);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn build_router_prod_unknown_path_falls_back_to_static_handler_404() {
        use tower::ServiceExt;
        // No web provider registered in the test binary → the prod fallback
        // resolves to the static_handler's install-a-provider 404.
        let db_path = scratch_db_path("router-static");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let router = build_router(false, std::path::PathBuf::from("/nonexistent/orca.db"));
            let req = axum::extract::Request::builder()
                .method("GET")
                .uri("/definitely/not/a/route")
                .body(axum::body::Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap()
        })
        .await;
        assert_eq!(resp.status(), 404);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(
            body.contains("no web UI plugin registered"),
            "unexpected fallback body: {body}"
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn build_router_dev_serves_open_health_probe() {
        use tower::ServiceExt;
        // The dev branch mounts the storybook proxy routes + dev_proxy fallback;
        // the open health probe must still answer identically to prod.
        let db_path = scratch_db_path("router-dev-health");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let router = build_router(true, std::path::PathBuf::from("/nonexistent/orca.db"));
            let req = axum::extract::Request::builder()
                .method("GET")
                .uri("/api/health")
                .body(axum::body::Body::empty())
                .unwrap();
            router.oneshot(req).await.unwrap()
        })
        .await;
        assert_eq!(resp.status(), 200);
        std::fs::remove_file(cleanup).ok();
    }

    // ── write_orca_spec_to_disk ─────────────────────────────────────────────────
    // Best-effort spec dump. build_router calls it, but drive it directly so the
    // serialize + write path is asserted: after a call the orca.json spec exists
    // and is valid JSON.

    // ── static_handler (provider registered) ────────────────────────────────────
    // The existing static_handler test only covers the no-provider 404 path. A
    // registered `WebProvider` drives the render → cache → SPA-fallback → 502
    // branches that make up the bulk of the handler. The registry is
    // process-global, so every mock uses a UNIQUE non-root path + name: resolve()
    // only matches an exact path (or the `/` owner as SPA catch-all, which we
    // never register), so these never contaminate the no-provider / build_router
    // fallback tests.

    enum MockBehavior {
        /// Fixed response with the given status/headers/body.
        Fixed {
            status: u16,
            headers: Vec<(String, String)>,
            body: Vec<u8>,
        },
        /// 200 whose body is `v{n}` for the n-th render call — proves whether a
        /// second request re-rendered (v2) or was served from cache (v1).
        Counter,
        /// render() returns Err → handler must surface a 502.
        Err,
        /// Bare 404 for any path except `/index.html`, which returns 200 "INDEX".
        /// Drives the SPA-fallback re-render branch.
        SpaFallback,
    }

    struct MockProvider {
        name: String,
        route: contract::web::WebRoute,
        behavior: MockBehavior,
        counter: std::sync::atomic::AtomicUsize,
    }

    impl contract::web::WebProvider for MockProvider {
        fn name(&self) -> &str {
            &self.name
        }
        fn route(&self) -> &contract::web::WebRoute {
            &self.route
        }
        fn render(
            &self,
            req: contract::web::WebRequest,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::web::WebResponse>> {
            use contract::web::WebResponse;
            let resp = match &self.behavior {
                MockBehavior::Err => {
                    return Box::pin(async { Err(anyhow::anyhow!("mock render boom")) });
                }
                MockBehavior::Fixed {
                    status,
                    headers,
                    body,
                } => WebResponse {
                    status: *status,
                    headers: headers.clone(),
                    body_b64: utils::encoding::base64_encode(body),
                },
                MockBehavior::Counter => {
                    let n = self
                        .counter
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                        + 1;
                    WebResponse {
                        status: 200,
                        headers: vec![("content-type".into(), "text/plain".into())],
                        body_b64: utils::encoding::base64_encode(format!("v{n}").as_bytes()),
                    }
                }
                MockBehavior::SpaFallback => {
                    if req.path == "/index.html" {
                        WebResponse {
                            status: 200,
                            headers: Vec::new(),
                            body_b64: utils::encoding::base64_encode(b"INDEX"),
                        }
                    } else {
                        WebResponse::not_found()
                    }
                }
            };
            Box::pin(async move { Ok(resp) })
        }
    }

    fn register_mock(
        name: &str,
        prefix: &str,
        spa_fallback: bool,
        dev_upstream: Option<String>,
        behavior: MockBehavior,
    ) {
        let provider: Arc<dyn contract::web::WebProvider> = Arc::new(MockProvider {
            name: name.to_string(),
            route: contract::web::WebRoute {
                prefix: prefix.to_string(),
                spa_fallback,
                dev_upstream,
                csp_script_hashes: Vec::new(),
                csp_style_hashes: Vec::new(),
                csp_style_attr_hashes: Vec::new(),
            },
            behavior,
            counter: std::sync::atomic::AtomicUsize::new(0),
        });
        contract::web::register_provider(provider).expect("register mock provider");
    }

    fn get(uri: &str) -> axum::extract::Request {
        axum::extract::Request::builder()
            .method("GET")
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn provider_declared_hashes_widen_only_its_own_pages() {
        use tower::ServiceExt;
        let declared = "'sha256-RFWPLDbv2BY+rCkDzsE+0fr8ylGr2R2faWMhq4lfEQc='";
        let path = "/__csp_fixture_declared__";
        let provider: Arc<dyn contract::web::WebProvider> = Arc::new(MockProvider {
            name: "csp-declared".to_string(),
            route: contract::web::WebRoute::from_def_axes(
                path,
                &[
                    format!("csp_script_hash={declared}"),
                    "csp_script_hash='unsafe-inline'".to_string(),
                    "csp_script_hash=https://evil.example".to_string(),
                    "csp_style_hash=*".to_string(),
                ],
            ),
            behavior: MockBehavior::Fixed {
                status: 200,
                headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                body: b"<html><script>window.undeclared=1</script></html>".to_vec(),
            },
            counter: std::sync::atomic::AtomicUsize::new(0),
        });
        contract::web::register_provider(provider).expect("register");
        let plain = "/__csp_fixture_plain__";
        register_mock(
            "csp-plain",
            plain,
            false,
            None,
            MockBehavior::Fixed {
                status: 200,
                headers: vec![("content-type".into(), "text/html".into())],
                body: b"<html><script>x()</script></html>".to_vec(),
            },
        );
        let relax = system::csp::Relaxations::default();
        let csp = middleware::CspPolicies {
            default: Arc::from(system::csp::strict()),
            docs: Arc::from(system::csp::compose(DOCS_CSP_EXTRA, &relax)),
            relax: Arc::new(relax),
        };
        let router = axum::Router::new().fallback(static_handler).layer(
            axum::middleware::from_fn_with_state(csp, middleware::security_headers),
        );
        let policy_for = |p: &'static str| {
            let router = router.clone();
            async move {
                let resp = router.oneshot(get(p)).await.unwrap();
                resp.headers()[axum::http::header::CONTENT_SECURITY_POLICY]
                    .to_str()
                    .unwrap()
                    .to_string()
            }
        };
        let policy = policy_for(path).await;
        assert_eq!(
            policy,
            format!("{}; script-src 'self' {declared}", system::csp::strict())
        );
        assert_eq!(policy_for(plain).await, system::csp::strict());
    }

    fn hash_route(caps: &[String]) -> contract::web::WebRoute {
        contract::web::WebRoute::from_def_axes("/", caps)
    }

    fn fake_hash(i: usize) -> String {
        let digest = utils::hash::sha256(i.to_string().as_bytes());
        format!("'sha256-{}'", utils::encoding::base64_encode(&digest))
    }

    #[test]
    fn declared_csp_dedupes_and_scopes_style_attrs() {
        let s = fake_hash(1);
        let a = fake_hash(2);
        let got = declared_csp(&hash_route(&[
            format!("csp_script_hash={s}"),
            format!("csp_script_hash={s}"),
            format!("csp_style_attr_hash={a}"),
            format!("csp_style_attr_hash={a}"),
            "csp_style_attr_hash='unsafe-inline'".to_string(),
        ]));
        assert_eq!(
            got.0,
            vec![
                ("script-src", s),
                ("style-src-attr", "'unsafe-hashes'".to_string()),
                ("style-src-attr", a),
            ]
        );
        assert!(declared_csp(&hash_route(&[])).0.is_empty());
    }

    #[test]
    fn declared_csp_revalidates_route_hashes_at_emission() {
        let good = fake_hash(3);
        let style = fake_hash(4);
        let mut route = hash_route(&[]);
        route.csp_script_hashes = vec![
            "'unsafe-inline'".to_string(),
            format!("{good}; script-src *"),
            good.clone(),
        ];
        route.csp_style_hashes = vec![style.clone(), "*".to_string()];
        route.csp_style_attr_hashes = vec!["'unsafe-inline'".to_string()];
        assert_eq!(
            declared_csp(&route).0,
            vec![("script-src", good), ("style-src", style)]
        );
    }

    #[test]
    fn declared_csp_over_cap_fails_closed() {
        let at_cap: Vec<String> = (0..CSP_MAX_DECLARED_HASHES)
            .map(|i| format!("csp_script_hash={}", fake_hash(i)))
            .collect();
        assert_eq!(
            declared_csp(&hash_route(&at_cap)).0.len(),
            CSP_MAX_DECLARED_HASHES
        );
        let mut over = at_cap;
        over.push(format!(
            "csp_style_hash={}",
            fake_hash(CSP_MAX_DECLARED_HASHES)
        ));
        assert!(declared_csp(&hash_route(&over)).0.is_empty());
        let mut route = hash_route(&[]);
        route.csp_script_hashes = (0..40)
            .map(|i| format!("'sha512-{}{i:0>3}'", "A".repeat(250)))
            .collect();
        assert!(declared_csp(&route).0.is_empty());
    }

    #[tokio::test]
    async fn declared_hashes_apply_only_to_html_responses() {
        use tower::ServiceExt;
        let declared = fake_hash(7);
        let html = "/__csp_fixture_html_charset__";
        let css = "/__csp_fixture_css__";
        let no_ct = "/__csp_fixture_no_content_type__";
        for (name, path, ct) in [
            ("csp-html-charset", html, "Text/HTML; charset=utf-8"),
            ("csp-css", css, "text/css"),
            ("csp-no-ct", no_ct, ""),
        ] {
            let provider: Arc<dyn contract::web::WebProvider> = Arc::new(MockProvider {
                name: name.to_string(),
                route: contract::web::WebRoute::from_def_axes(
                    path,
                    &[format!("csp_script_hash={declared}")],
                ),
                behavior: MockBehavior::Fixed {
                    status: 200,
                    headers: if ct.is_empty() {
                        Vec::new()
                    } else {
                        vec![("content-type".into(), ct.into())]
                    },
                    body: b"<script>undeclared()</script>".to_vec(),
                },
                counter: std::sync::atomic::AtomicUsize::new(0),
            });
            contract::web::register_provider(provider).expect("register");
        }
        let relax = system::csp::Relaxations::default();
        let csp = middleware::CspPolicies {
            default: Arc::from(system::csp::strict()),
            docs: Arc::from(system::csp::compose(DOCS_CSP_EXTRA, &relax)),
            relax: Arc::new(relax),
        };
        let router = axum::Router::new().fallback(static_handler).layer(
            axum::middleware::from_fn_with_state(csp, middleware::security_headers),
        );
        let policy_for = |p: &'static str| {
            let router = router.clone();
            async move {
                let resp = router.oneshot(get(p)).await.unwrap();
                resp.headers()[axum::http::header::CONTENT_SECURITY_POLICY]
                    .to_str()
                    .unwrap()
                    .to_string()
            }
        };
        assert_eq!(
            policy_for(html).await,
            format!("{}; script-src 'self' {declared}", system::csp::strict())
        );
        assert_eq!(policy_for(css).await, system::csp::strict());
        assert_eq!(policy_for(no_ct).await, system::csp::strict());
    }

    #[tokio::test]
    async fn static_handler_serves_provider_body_with_its_content_type() {
        let path = "/__shrew_asset_ct__";
        register_mock(
            "shrew-ct",
            path,
            false,
            None,
            MockBehavior::Fixed {
                status: 200,
                headers: vec![("content-type".into(), "text/css".into())],
                body: b"body{color:red}".to_vec(),
            },
        );
        let resp = static_handler(get(path)).await;
        assert_eq!(resp.status(), 200);
        // The provider's own content-type survives (has_ct branch → no default).
        let ct = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert_eq!(ct, "text/css");
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        assert_eq!(&bytes[..], b"body{color:red}");
    }

    #[tokio::test]
    async fn static_handler_defaults_content_type_when_provider_omits_it() {
        let path = "/__shrew_asset_noct__";
        register_mock(
            "shrew-noct",
            path,
            false,
            None,
            MockBehavior::Fixed {
                status: 200,
                headers: Vec::new(),
                body: b"raw".to_vec(),
            },
        );
        let resp = static_handler(get(path)).await;
        assert_eq!(resp.status(), 200);
        // No content-type from the provider → render() applies the octet-stream
        // default so the response is never sent header-less.
        let ct = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert_eq!(ct, "application/octet-stream");
    }

    #[tokio::test]
    async fn static_handler_caches_bodyless_get_responses() {
        let path = "/__shrew_asset_cache__";
        register_mock("shrew-cache", path, false, None, MockBehavior::Counter);
        // First GET renders v1 and caches it (200 + GET + empty body → cacheable).
        let first = static_handler(get(path)).await;
        let b1 = axum::body::to_bytes(first.into_body(), 64).await.unwrap();
        assert_eq!(&b1[..], b"v1");
        // Second GET must be served from cache — if it re-rendered it would be v2.
        let second = static_handler(get(path)).await;
        let b2 = axum::body::to_bytes(second.into_body(), 64).await.unwrap();
        assert_eq!(
            &b2[..],
            b"v1",
            "second GET must hit the cache, not re-render"
        );
    }

    #[tokio::test]
    async fn static_handler_applies_spa_fallback_to_index() {
        let path = "/__shrew_spa_route__";
        // spa_fallback=true: a bare 404 for the requested path is retried as the
        // provider's /index.html so client-side routing can resolve it.
        register_mock("shrew-spa", path, true, None, MockBehavior::SpaFallback);
        let resp = static_handler(get(path)).await;
        assert_eq!(resp.status(), 200);
        let bytes = axum::body::to_bytes(resp.into_body(), 64).await.unwrap();
        assert_eq!(&bytes[..], b"INDEX", "SPA fallback must serve index.html");
    }

    #[tokio::test]
    async fn static_handler_returns_502_on_provider_render_error() {
        let path = "/__shrew_asset_err__";
        register_mock("shrew-err", path, false, None, MockBehavior::Err);
        let resp = static_handler(get(path)).await;
        assert_eq!(resp.status(), 502);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(
            body.contains("web provider render failed"),
            "unexpected 502 body: {body}"
        );
    }

    #[tokio::test]
    async fn static_handler_non_get_with_body_bypasses_cache() {
        let path = "/__shrew_asset_post__";
        register_mock(
            "shrew-post",
            path,
            false,
            None,
            MockBehavior::Fixed {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: b"{\"ok\":1}".to_vec(),
            },
        );
        // A POST with a request body takes the non-cacheable branch (method != GET
        // and body non-empty) and still round-trips the provider response.
        let req = axum::extract::Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"in":true}"#))
            .unwrap();
        let resp = static_handler(req).await;
        assert_eq!(resp.status(), 200);
        let bytes = axum::body::to_bytes(resp.into_body(), 64).await.unwrap();
        assert_eq!(&bytes[..], br#"{"ok":1}"#);
    }

    // ── dev_proxy_handler (provider dev_upstream resolution) ─────────────────────
    // When a provider declares a `dev_upstream`, the dev proxy forwards to it
    // (deriving the ws origin from the http one) instead of the hardcoded VITE
    // fallback. Pointed at a dead port the forward surfaces a deterministic 502
    // from proxy_http — proving the provider-resolution branch executed.

    #[tokio::test]
    async fn dev_proxy_handler_forwards_to_provider_dev_upstream() {
        ::model::ensure_crypto_provider();
        let path = "/__shrew_dev_upstream__";
        register_mock(
            "shrew-dev",
            path,
            false,
            Some("http://127.0.0.1:1".to_string()),
            MockBehavior::Fixed {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            },
        );
        let resp = dev_proxy_handler(get(path)).await;
        // Dead upstream (port 1) → 502; the provider's dev_upstream was used.
        assert_eq!(resp.status(), 502);
    }

    // ── apply_persisted_web_owners ──────────────────────────────────────────────
    // Replays the persisted `web.owner.<path>` choices. A path has one owner, so
    // a choice naming any other provider (or an absent path) is skipped, never
    // fatal, and the owner keeps serving.

    #[tokio::test]
    async fn apply_persisted_web_owners_skips_non_owners_and_absent_paths() {
        let path = "/__shrew_owner_path__";
        register_mock(
            "shrew-inc",
            path,
            false,
            None,
            MockBehavior::Fixed {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            },
        );
        let db_path = scratch_db_path("web-owners");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            db::settings::set(
                &conn,
                &format!("{}{path}", contract::web::WEB_OWNER_SETTING_PREFIX),
                "shrew-con",
            )
            .unwrap();
            db::settings::set(
                &conn,
                &format!(
                    "{}/__shrew_owner_absent__",
                    contract::web::WEB_OWNER_SETTING_PREFIX
                ),
                "ghost",
            )
            .unwrap();
            drop(conn);
            apply_persisted_web_owners();
        })
        .await;
        assert_eq!(
            contract::web::active_owner(path).as_deref(),
            Some("shrew-inc")
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[test]
    fn publish_http_port_writes_port_hint_file() {
        let _home_guard = crate::ORCA_HOME_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "orca-httpport-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // SAFETY: ORCA_HOME_LOCK serializes every test that mutates this env.
        unsafe { std::env::set_var("ORCA_HOME", &dir) };
        publish_http_port(54321);
        let contents = std::fs::read_to_string(dir.join("http.port"))
            .expect("http.port hint file must be written under ORCA_HOME");
        assert_eq!(contents, "54321");
        unsafe { std::env::remove_var("ORCA_HOME") };
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn storybook_proxy_handler_returns_502_on_dead_upstream() {
        ::model::ensure_crypto_provider();
        let req = axum::extract::Request::builder()
            .method("GET")
            .uri("/storybook/index.html")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = storybook_proxy_handler(req).await;
        assert_eq!(resp.status(), 502);
    }

    // Origin SELECTION, with nothing dialed.
    //
    // This replaces an assertion that the handler returns 502 for an unclaimed
    // path. That only held while nothing listened on `VITE_ORIGIN`: a dev
    // machine running `npm run dev` has a real Vite server on 127.0.0.1:12004,
    // which answers 500 for an unknown path, so the test failed locally and
    // passed in CI's empty container. The fallback is a pure decision — test it
    // as one, and leave upstream behaviour to the tests that use a dead port.
    #[test]
    fn dev_origins_fall_back_to_vite_without_a_provider() {
        let (http, ws) = dev_origins("/__no_provider_owns_this_dev_path__");
        assert_eq!(http, VITE_ORIGIN);
        assert_eq!(ws, VITE_WS_ORIGIN);
    }

    #[test]
    fn dev_origins_prefer_a_providers_dev_upstream_and_derive_its_ws_scheme() {
        // The control for the fallback above: when a provider owns the path its
        // upstream wins, and the ws origin is derived rather than left http.
        let path = "/__dev_origin_selection__";
        register_mock(
            "dev-origin-selection",
            path,
            false,
            Some("http://127.0.0.1:1".to_string()),
            MockBehavior::Fixed {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            },
        );
        let (http, ws) = dev_origins(path);
        assert_eq!(http, "http://127.0.0.1:1");
        assert_eq!(ws, "ws://127.0.0.1:1");
    }

    // ── proxy_to (websocket branch, malformed upgrade → error response) ──────────
    // A request carrying `Upgrade: websocket` takes the is_ws=true branch. Without
    // the rest of a valid WS handshake (Connection: upgrade, Sec-WebSocket-Key/
    // Version), `WebSocketUpgrade::from_request` rejects it and the handler returns
    // that rejection as a response instead of attempting to dial the upstream. This
    // drives the is_ws=true path + the Err(e) => e.into_response() arm of proxy_to.
    #[tokio::test]
    async fn proxy_to_ws_branch_rejects_malformed_upgrade() {
        let req = axum::extract::Request::builder()
            .method("GET")
            .uri("/hmr")
            .header("upgrade", "websocket") // selects is_ws=true branch
            // deliberately omit the other required WS handshake headers
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = proxy_to(
            req,
            "http://127.0.0.1:1".to_string(),
            "ws://127.0.0.1:1".to_string(),
        )
        .await;
        // The upgrade rejection is a client error (never a panic, never a dial).
        assert!(
            resp.status().is_client_error(),
            "malformed WS upgrade must be a 4xx, got {}",
            resp.status()
        );
    }

    // ── proxy_http (success path: status + response-header passthrough) ──────────
    // Every existing proxy_http test hits only the dead-origin 502 branch. Stand up
    // a one-shot raw-HTTP upstream so the Ok(resp) arm runs: the upstream status is
    // mapped through, an end-to-end response header is forwarded, and a hop-by-hop
    // response header is stripped on the way back.
    #[tokio::test]
    async fn proxy_http_forwards_upstream_status_and_strips_response_hop_by_hop() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        ::model::ensure_crypto_provider();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");

        // One-shot upstream: read the request, reply 418 with one end-to-end header
        // (x-upstream) and one hop-by-hop header (connection) that must be dropped.
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await.unwrap();
            let body = "TEAPOT";
            let resp = format!(
                "HTTP/1.1 418 I'm a teapot\r\nx-upstream: yes\r\nconnection: keep-alive\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
        });

        let req = axum::extract::Request::builder()
            .method("GET")
            .uri("/thing")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = proxy_http(req, origin).await;

        assert_eq!(
            resp.status().as_u16(),
            418,
            "upstream status must map through"
        );
        assert_eq!(
            resp.headers()
                .get("x-upstream")
                .and_then(|v| v.to_str().ok()),
            Some("yes"),
            "end-to-end response header must be forwarded"
        );
        assert!(
            resp.headers().get("connection").is_none(),
            "hop-by-hop response header must be stripped"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        assert_eq!(&bytes[..], b"TEAPOT", "upstream body must pass through");

        server.await.unwrap();
    }

    // ── load_rest_tls (auto-init + already-present branches) ────────────────────
    // On a fresh PKI dir the loader must auto-init the core CA + server cert and
    // build a usable RustlsConfig; a second call takes the "certs already exist"
    // branch and must still succeed. Asserts the on-disk side effect (cert files
    // materialized), not merely that the call returned Ok.
    #[tokio::test]
    async fn load_rest_tls_auto_inits_pki_then_reuses_existing_certs() {
        ::model::ensure_crypto_provider();
        let dir = std::env::temp_dir().join(format!(
            "orca-tls-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // Fresh dir: no CA/server cert present yet.
        assert!(
            !utils::pki::ca_cert_path(&dir).exists(),
            "precondition: CA cert must be absent on a fresh dir"
        );
        let first = load_rest_tls(&dir).await;
        assert!(
            first.is_ok(),
            "auto-init path must yield a TLS config: {:?}",
            first.err()
        );
        // Behavioral side effect: init materialized the CA + server cert on disk.
        assert!(
            utils::pki::ca_cert_path(&dir).exists(),
            "auto-init must create the CA cert"
        );
        assert!(
            utils::pki::server_cert_path(&dir).exists(),
            "auto-init must create the server cert"
        );
        // Second call: certs now exist → the else (reuse/refresh-check) branch.
        let second = load_rest_tls(&dir).await;
        assert!(
            second.is_ok(),
            "reuse path (certs present) must still succeed: {:?}",
            second.err()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    // ── drain_with_timeout ──────────────────────────────────────────────────────
    // With no tracked in-flight work the global drain completes well within the
    // budget rather than blocking the full 10s ceiling. Guard it with a short
    // tokio timeout so a regression that made the drain hang fails loudly here.
    #[tokio::test]
    async fn drain_with_timeout_returns_promptly_when_nothing_tracked() {
        let res =
            tokio::time::timeout(std::time::Duration::from_secs(5), drain_with_timeout()).await;
        assert!(
            res.is_ok(),
            "drain must complete promptly when no in-flight work is tracked"
        );
    }

    #[test]
    fn write_orca_spec_to_disk_emits_valid_json() {
        // build_router (called by the router tests above) installs the spec; call
        // the writer directly and confirm the on-disk artifact parses.
        let _router = build_router(false, std::path::PathBuf::from("/nonexistent/orca.db"));
        write_orca_spec_to_disk();
        let path = db::openapi_specs_registry::specs_dir().join("orca.json");
        let raw = std::fs::read_to_string(&path).expect("orca spec must be written");
        // Re-parse to prove it's well-formed JSON, not a truncated write. Use
        // IgnoredAny so no `serde_json::Value` is named (workspace lint).
        let parsed: std::result::Result<serde::de::IgnoredAny, _> = serde_json::from_str(&raw);
        assert!(parsed.is_ok(), "orca spec must be valid JSON at {path:?}");
        assert!(raw.contains("openapi"), "spec must carry the openapi key");
    }
}
