//! Unified CLI surface for `OrcaOp`-flavoured tools.
//!
//! Each migrated op contributes one `CliOp` to a linker-time inventory via
//! the [`register_op!`] macro. The orca binary walks the inventory once at
//! startup to build a clap `Command` tree (`orca <domain> <verb> [args]`)
//! and dispatches matched args back through the tool's own `OrcaTool::run`.
//!
//! Why this exists: before this module, every tool needed a hand-written
//! `commands/<domain>_cmd.rs` shim duplicating arg parsing + dispatch that
//! already lives on the tool. With `register_op!`, that file goes away —
//! Args/Output flow end-to-end across MCP/REST/WASM/CLI from one source.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use clap::{ArgMatches, Command};

use contract::ToolCtx;

/// Transport for the CLI/embedder → local-daemon HTTP round-trip. The concrete
/// client (reqwest + session-cookie / loopback-token auth) lives in the `server`
/// crate and is installed once at startup via [`set_daemon_client`].
///
/// Keeping the HTTP stack OUT of `dispatch` is what lets a **plugin** stay thin:
/// a plugin links `dispatch` only for the `register_op!` / `OrcaTool` surface,
/// and the macro-emitted CLI `run` closure references only this trait — never a
/// linked reqwest/rustls. A plugin never installs a client (its tools are
/// invoked by the daemon over the UDS capability channel, not through this
/// CLI→daemon path), so the transport is dead code there and adds no deps.
pub trait DaemonClient: Send + Sync {
    /// POST typed args (already serialized to JSON) to the local daemon's
    /// `/api/v1/<name>` and return the JSON output — the same route + auth the
    /// web UI and MCP use, so CLI = REST = MCP.
    #[allow(clippy::disallowed_types)]
    fn post_tool<'a>(
        &'a self,
        name: &'a str,
        args: serde_json::Value,
        correlation_id: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>>;

    /// GET a JSON document from the local daemon (e.g. `/api/catalog`).
    #[allow(clippy::disallowed_types)]
    fn get_json<'a>(
        &'a self,
        path: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>>;
}

static DAEMON_CLIENT: OnceLock<Box<dyn DaemonClient>> = OnceLock::new();

/// Install the local-daemon HTTP client. Called once by the orca binary at
/// startup — the CLI and the daemon are the only builds that own an HTTP stack.
/// Idempotent: a second call is ignored (the `OnceLock` keeps the first).
pub fn set_daemon_client(client: Box<dyn DaemonClient>) {
    if DAEMON_CLIENT.set(client).is_err() {
        tracing::warn!("daemon client already installed; ignoring second install");
    }
}

/// The installed daemon client, or `None` in a build that never installs one
/// (e.g. a plugin subprocess, which reaches the daemon over the UDS instead).
fn daemon_client() -> Option<&'static dyn DaemonClient> {
    DAEMON_CLIENT.get().map(|b| b.as_ref())
}

/// Top-level `--peer <hostname>` flag exposed on every CLI invocation. When
/// present, the dispatcher populates `ToolCtx::peer_target` before invoking
/// the matched tool. Tools marked `local_only` will reject the peer routing
/// and surface a clear error.
const PEER_FLAG: &str = "__orca_peer";

/// Erased CLI dispatch closure: parses matches into the op's Args struct,
/// invokes `OrcaTool::run`, formats Output to stdout.
pub type CliRunFn =
    fn(&ArgMatches, Arc<ToolCtx>) -> Pin<Box<dyn Future<Output = Result<()>> + Send>>;

/// Erased clap-subcommand builder for a single op.
pub type CliBuildFn = fn() -> Command;

/// One entry per `register_op!`. The orca binary collects these via the
/// `inventory` crate (linker-time) and groups by `domain` to assemble the
/// `orca <domain>` subcommand tree.
pub struct CliOp {
    pub domain: &'static str,
    pub verb: &'static str,
    pub summary: &'static str,
    pub build: CliBuildFn,
    pub run: CliRunFn,
}

inventory::collect!(CliOp);

/// Iterate over every registered CLI op. Stable order is **not** guaranteed
/// (`inventory` is linker-order); callers that need stable order should sort
/// by `(domain, verb)`.
pub fn ops() -> impl Iterator<Item = &'static CliOp> {
    inventory::iter::<CliOp>()
}

/// Build the top-level `orca` clap command from every registered op.
/// Domains become subcommands; verbs become sub-subcommands. A dotted domain
/// (`"system.mesh"`) nests further: `orca system mesh list` rather than the
/// literal `orca system.mesh list`. The dotted form remains the canonical tool
/// NAME on REST/MCP/WASM (`system.mesh.list`); only the CLI splits on the dots.
/// CLI-ONLY top-level aliases: `(alias, target domain, target verb)`. An alias
/// is pure CLI ergonomics — it mints NO tool, endpoint, or OpenAPI tag, it just
/// re-renders an existing op's command at the root with a different default.
///
/// `orca update` is the aggregate "update all the things": the same
/// `system.update` tool. It needs no overridden default any more — updating
/// every system IS the default when no `--id` is given (#647) — so the alias is
/// pure spelling, exactly like `system update`.
const CLI_ALIASES: &[(&str, &str, &str)] = &[("update", "system", "update")];

/// Clap arg defaults an alias overrides, as `(alias, arg id, default value)`.
/// Empty: `orca update` and `orca system update` now mean exactly the same
/// thing. Kept because the mechanism is generic and the next alias may need it.
const ALIAS_ARG_DEFAULTS: &[(&str, &str, &str)] = &[];

/// Resolve a top-level command name to the aliased `(domain, verb)`.
pub fn alias_target(name: &str) -> Option<(&'static str, &'static str)> {
    CLI_ALIASES
        .iter()
        .find(|(alias, _, _)| *alias == name)
        .map(|(_, domain, verb)| (*domain, *verb))
}

pub fn build_root(mut root: Command) -> Command {
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Node {
        children: BTreeMap<&'static str, Node>,
        ops: Vec<&'static CliOp>,
    }

    let mut tree = Node::default();
    for op in ops() {
        // An EMPTY domain would be a bare TOP-LEVEL command — attach it
        // directly to the root's ops. Splitting "" on '.' would otherwise mint a
        // bogus ""-named subcommand. No op registers this way today (top-level
        // ergonomics come from CLI_ALIASES instead); the guard stays so a
        // stray empty domain can never corrupt the tree.
        if op.domain.is_empty() {
            tree.ops.push(op);
            continue;
        }
        let mut cur = &mut tree;
        for seg in op.domain.split('.') {
            cur = cur.children.entry(seg).or_default();
        }
        cur.ops.push(op);
    }

    fn materialize(name: &'static str, mut node: Node) -> Command {
        let mut cmd = Command::new(name)
            .about(format!("Manage {name}"))
            .subcommand_required(true)
            .arg_required_else_help(true);
        node.ops.sort_by_key(|o| o.verb);
        for op in node.ops {
            cmd = cmd.subcommand((op.build)());
        }
        for (child_name, child) in node.children {
            cmd = cmd.subcommand(materialize(child_name, child));
        }
        cmd
    }

    // Empty-domain ops would become bare top-level commands, rendered by their
    // verb directly on the root — no intervening domain subcommand.
    tree.ops.sort_by_key(|o| o.verb);
    for op in tree.ops {
        root = root.subcommand((op.build)());
    }
    for (name, node) in tree.children {
        root = root.subcommand(materialize(name, node));
    }
    // CLI-only aliases: re-render the target op's command at the root under the
    // alias name, with the alias's arg defaults applied. `try_dispatch` maps the
    // alias back to the same (domain, verb) op, so there is one implementation.
    for (alias, domain, verb) in CLI_ALIASES {
        let Some(op) = ops().find(|o| o.domain == *domain && o.verb == *verb) else {
            continue;
        };
        let mut cmd = (op.build)().name(*alias);
        for (_, arg, default) in ALIAS_ARG_DEFAULTS.iter().filter(|(a, _, _)| a == alias) {
            cmd = cmd.mut_arg(*arg, |a| a.default_value(*default));
        }
        root = root.subcommand(cmd);
    }
    root.arg(
        clap::Arg::new(PEER_FLAG)
            .long("peer")
            .value_name("HOSTNAME")
            .global(true)
            .help(
                "Run this command on a remote peer over the mesh. Any tool \
                 that isn't marked local-only can be peer-dispatched; the peer \
                 enforces the same role checks as a local call.",
            ),
    )
}

/// Pull `--peer` out of the matched args (top-level or any subcommand level,
/// since it's a clap global). `None` means run locally; a blank value is
/// refused like on every other surface.
fn extract_peer_flag(matches: &ArgMatches) -> Result<Option<String>> {
    let mut cur = matches;
    loop {
        if let Some(v) = cur.try_get_one::<String>(PEER_FLAG).ok().flatten() {
            let v = serde_json::Value::String(v.clone());
            return Ok(crate::registry::peer_selector(Some(&v))?);
        }
        match cur.subcommand() {
            Some((_, sub)) => cur = sub,
            None => return Ok(None),
        }
    }
}

use contract::RemoteExec;

/// Run an OrcaTool on a paired peer with end-to-end typed Args/Output. The
/// JSON serialization happens internally — the call site, the trait API, and
/// the rendered output all stay typed. JsonAny / Value never appear.
///
/// Peer dispatch goes through whatever `RemoteExec` the host registered on
/// the `ToolCtx`. The remote allowlist (`REMOTE_OK = true` on the tool) is
/// enforced on the peer side; calls to non-remote-ok tools surface here as
/// an error.
pub async fn exec_remote<T: contract::OrcaToolDef>(
    peer: &str,
    mut args: T::Args,
    ctx: &ToolCtx,
) -> Result<T::Output> {
    // A dry run must stay one across the hop; only tools that honour `dryRun`
    // get it, since any other tool refuses the field. The neutralized args
    // keep a peer that ignores `dryRun` probing.
    let dry_run = ctx.dry_run() && (T::EXECUTE_GATED || T::DRY_RUN_AWARE);
    if dry_run {
        T::neutralize_for_dry_run(&mut args);
    }
    // Wire-only serialization: Value lives entirely behind the
    // RemoteExec trait boundary, never on a public type.
    #[allow(clippy::disallowed_types)]
    let mut args_value =
        serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    if let Some(obj) = args_value.as_object_mut() {
        if dry_run {
            obj.insert(
                contract::plan::DRY_RUN_FIELD.into(),
                serde_json::Value::Bool(true),
            );
        } else if T::EXECUTE_GATED {
            // An older peer's gate plans unless told to execute.
            obj.insert(
                contract::plan::EXECUTE_FIELD.into(),
                serde_json::Value::Bool(true),
            );
        }
    }
    let svc = ctx.service::<Arc<dyn RemoteExec>>()?;
    // Local CLI/REST entrypoints reach this path after passing their own auth
    // gate (CLI has local DB/key access; REST has session middleware). The
    // ambient operator identity on ToolCtx is set at build_tool_ctx; the
    // transport mints a signed caller token from it so the recipient can verify
    // origin and derive the role from its replicated users table.
    let result = svc
        .exec(
            peer,
            T::NAME,
            args_value,
            ctx.relay_caller(),
            ctx.correlation_id().map(str::to_string),
        )
        .await?;
    #[allow(clippy::disallowed_types)]
    let out: T::Output = serde_json::from_value(result)
        .map_err(|e| anyhow::anyhow!("decode {} output from peer {peer}: {e}", T::NAME))?;
    Ok(out)
}

/// CLI spelling of [`contract::plan::DRY_RUN_FIELD`] on gated verbs.
pub const DRY_RUN_FLAG: &str = "dry-run";

/// Invoke an execute-gated verb, carrying the CLI's `--dry-run` at the JSON
/// layer.
///
/// Gated verbs answer with one of TWO shapes — an `ExecutionPlan` under
/// `dryRun`, the verb's own `Output` otherwise — so this returns raw JSON and
/// lets the caller decide which to decode.
///
/// `dryRun` is injected here rather than living on `T::Args`, because the gate
/// reads it off the raw args and a gated verb must never declare the field
/// itself.
// The gate's two-shape answer (plan OR output) is the wire itself; the caller
// decides which to decode. Same sanctioned seam as `RemoteExec::exec`.
#[allow(clippy::disallowed_types)]
pub async fn exec_gated<T: contract::OrcaToolDef>(
    mut args: T::Args,
    dry_run: bool,
    peer: Option<&str>,
    ctx: &ToolCtx,
) -> Result<serde_json::Value> {
    if dry_run && peer.is_some() {
        T::neutralize_for_dry_run(&mut args);
    }
    #[allow(clippy::disallowed_types)]
    let mut body =
        serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    if dry_run && let Some(obj) = body.as_object_mut() {
        #[allow(clippy::disallowed_types)]
        obj.insert(
            contract::plan::DRY_RUN_FIELD.to_string(),
            serde_json::Value::Bool(true),
        );
    }
    if let Some(peer) = peer {
        // An older peer's gate plans unless told to execute.
        if !dry_run
            && T::EXECUTE_GATED
            && let Some(obj) = body.as_object_mut()
        {
            #[allow(clippy::disallowed_types)]
            obj.insert(
                contract::plan::EXECUTE_FIELD.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        let svc = ctx.service::<Arc<dyn RemoteExec>>()?;
        return svc
            .exec(
                peer,
                T::NAME,
                body,
                ctx.relay_caller(),
                ctx.correlation_id().map(str::to_string),
            )
            .await;
    }
    // No daemon to round-trip through: go through `dispatch`, NOT
    // `OrcaTool::run`. The gate lives in `run_json`, so calling the body
    // directly would ignore `--dry-run` and apply the change.
    if T::LOCAL_ONLY || !local_daemon_reachable() {
        return crate::dispatch(T::NAME, body, ctx).await;
    }
    let client = daemon_client().ok_or_else(|| {
        anyhow::anyhow!(
            "no daemon client installed for local dispatch of {}",
            T::NAME
        )
    })?;
    client
        .post_tool(T::NAME, body, ctx.correlation_id().map(str::to_string))
        .await
}

/// HTTP base URL of the local daemon's REST surface. Each orca instance sets
/// its own HTTP port independently; the CLI must dial whatever port THIS
/// instance bound. Precedence (highest to lowest):
///   1. `ORCA_DAEMON_URL` — full URL override (non-default host/port).
///   2. `ORCA_HTTP_PORT` — process-scoped port override (matches the daemon).
///   3. `$ORCA_HOME/http.port` — the port the running daemon published at bind
///      time. This is how a DB-configured per-instance port reaches the CLI,
///      which can't depend on `db`/`files` (dependency cycle) to resolve it.
///   4. `APP_REST_HTTP_PORT` (12000) — compile-time default.
pub fn local_daemon_url() -> String {
    if let Ok(url) = std::env::var("ORCA_DAEMON_URL") {
        let trimmed = url.trim_end_matches('/').to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    format!("http://127.0.0.1:{}", local_http_port())
}

/// Resolve the local daemon's HTTP port: `ORCA_HTTP_PORT` env > the port the
/// daemon published to `$ORCA_HOME/http.port` at bind time > the compile-time
/// const. Mirrors the daemon's own `db::ports::http_port()` precedence for the
/// two inputs the CLI can see without a `db` dependency.
fn local_http_port() -> u16 {
    if let Ok(raw) = std::env::var("ORCA_HTTP_PORT")
        && let Ok(p) = raw.trim().parse::<u16>()
    {
        return p;
    }
    if let Some(dir) = contract::config::orca_home()
        && let Ok(raw) = std::fs::read_to_string(dir.join("http.port"))
        && let Ok(p) = raw.trim().parse::<u16>()
    {
        return p;
    }
    contract::config::APP_REST_HTTP_PORT
}

/// Quick TCP probe of the local daemon. Returns true if a connection succeeds
/// within ~200ms — fast enough to keep CLI startup snappy on hosts where the
/// daemon isn't running (`orca install`, `orca --version`, etc.).
pub fn local_daemon_reachable() -> bool {
    use std::net::ToSocketAddrs;
    use std::time::Duration;
    let url = local_daemon_url();
    let host_port = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(&url);
    let addr = match host_port
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
    {
        Some(a) => a,
        None => return false,
    };
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

/// Proxy a tool call through the local daemon's `POST /api/v1/<name>`. Same
/// HTTP route the UI hits, same session-cookie auth, same handler — so
/// CLI = REST = MCP = daemon. Tools that need to bring up the daemon (e.g.
/// `system install`, `daemon`) set `LOCAL_ONLY = true` and bypass this path.
pub async fn exec_local_daemon<T: contract::OrcaToolDef>(
    args: T::Args,
    ctx: &ToolCtx,
) -> Result<T::Output> {
    #[allow(clippy::disallowed_types)]
    let body = serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    let client = daemon_client().ok_or_else(|| {
        anyhow::anyhow!(
            "no daemon client installed for local dispatch of {}",
            T::NAME
        )
    })?;
    let cid = ctx.correlation_id().map(str::to_string);
    let started = std::time::SystemTime::now();
    // Narrate the roll while it runs (#608). Aborted the moment the call
    // returns, so it can never outlive the request or interleave with the
    // result printed to stdout.
    let _tail = spawn_progress_tail(T::NAME, started);
    let attempt = || async {
        match client.post_tool(T::NAME, body.clone(), cid.clone()).await {
            Ok(v) => Ok(v),
            // A severing verb's own last act kills the daemon answering us, so
            // the transport error IS the success path. Recover the outcome it
            // wrote before it went (#625).
            Err(e) => recover_severed_output(T::NAME, &e, started).ok_or(e),
        }
    };
    let routed_elsewhere =
        body.get(crate::registry::SYSTEM_ID_KEY).is_some() || ctx.peer().is_some();
    let out_value =
        retry_after_sign_in(attempt, !routed_elsewhere && interactive_terminal(), || {
            sign_in(ctx)
        })
        .await?;
    #[allow(clippy::disallowed_types)]
    let out: T::Output = serde_json::from_value(out_value)
        .map_err(|e| anyhow::anyhow!("decode {} output: {e}", T::NAME))?;
    Ok(out)
}

/// Verbs whose LAST act restarts the local daemon, mapped to the filename
/// prefix of the run record they flush immediately before doing it.
///
/// `system.update --execute` (every system) updates the local host last, on
/// purpose ([[orca-must-never-bring-down-host]]) — but the local host is the
/// controller, so the final apply restarts the very daemon this request is
/// addressed to. The socket dies, and the CLI reported that transport error as
/// the outcome of the whole roll: exit 1, and the entire report discarded,
/// after a roll in which every host had in fact been updated (#625).
///
/// Only `system.update` is listed, and only because the fan-out is written to
/// flush its record before the severing step. A verb added here without that
/// guarantee would report a stale run as its own.
const SEVERING_RUN_RECORDS: &[(&str, &str)] = &[("system.update", "fleet-update-")];

/// Recover a severed verb's outcome from the run record it flushed before it
/// cut the connection. `None` when this is not that situation, and the caller
/// must surface the original error.
///
/// Three conditions must all hold, because reporting a stale record as this
/// call's result would be a worse lie than the error it replaces:
///
/// 1. the verb is one whose last act severs the caller (`SEVERING_RUN_RECORDS`);
/// 2. the failure is a TRANSPORT failure — a daemon that answered with an HTTP
///    status was alive to answer, so its error is real and must stand;
/// 3. the record was written at or after this call started, so it belongs to
///    this run and not a previous one.
#[allow(clippy::disallowed_types)]
fn recover_severed_output(
    name: &str,
    err: &anyhow::Error,
    started: std::time::SystemTime,
) -> Option<serde_json::Value> {
    let (_, prefix) = SEVERING_RUN_RECORDS.iter().find(|(n, _)| *n == name)?;
    if !is_transport_error(&err.to_string()) {
        return None;
    }
    let path = newest_run_record(prefix, started)?;
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    eprintln!(
        "[orca] the local daemon restarted as the last step of this operation, as designed — \
         recovered the result from {}",
        path.display()
    );
    Some(value)
}

/// Stops the progress tail on scope exit, including the early `return Err(e)`
/// path. Without this a severed roll would leave the tailer narrating into a
/// process that is already printing its result.
///
/// A plain OS thread, not a task: `dispatch` deliberately carries no tokio, and
/// a one-off 2-second poll is not worth handing a runtime to every crate that
/// depends on the dispatcher.
struct StopOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Newest run record with `prefix` written at or after `started`.
///
/// Shared by the severed-output recovery and the live progress tail, so both
/// agree on which file is "this run" — the tail must never narrate a previous
/// roll, for the same reason recovery must never report one as its result.
fn newest_run_record(prefix: &str, started: std::time::SystemTime) -> Option<std::path::PathBuf> {
    let dir = contract::config::paths::orca_home()?.join(contract::config::APP_LOGS_SUBDIR);
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if !path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".json"))
        {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        // Tolerate a second of clock granularity either side of the start
        // instant — the record can legitimately be stamped as the call begins.
        if modified + std::time::Duration::from_secs(1) < started {
            continue;
        }
        if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
            newest = Some((modified, path));
        }
    }
    newest.map(|(_, p)| p)
}

/// How often the progress tail re-reads the run record.
const PROGRESS_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Rows already narrated, so each host is reported exactly once.
#[derive(Default)]
struct ProgressSeen {
    systems: usize,
    notes: usize,
}

/// Print whatever is new in `value` since the last call. Pure w.r.t. the
/// filesystem so the incremental logic is testable without a running roll.
#[allow(clippy::disallowed_types)]
fn emit_new_progress(value: &serde_json::Value, seen: &mut ProgressSeen) {
    // Notes carry the narration the fan-out already writes ("applied X,
    // health-gating…", "healthy on X"); systems carry the per-host outcome.
    if let Some(notes) = value.get("notes").and_then(|n| n.as_array()) {
        for n in notes.iter().skip(seen.notes).filter_map(|n| n.as_str()) {
            eprintln!("[orca] {n}");
        }
        seen.notes = seen.notes.max(notes.len());
    }
    if let Some(systems) = value.get("systems").and_then(|s| s.as_array()) {
        for row in systems.iter().skip(seen.systems) {
            eprintln!("[orca] {}", system_progress_line(row));
        }
        seen.systems = seen.systems.max(systems.len());
    }
}

/// One narration line for a fleet-update system row, from its `status` and
/// `reason`. A row with no `status` reads as `unknown`.
#[allow(clippy::disallowed_types)]
fn system_progress_line(row: &serde_json::Value) -> String {
    let field = |k: &str| row.get(k).and_then(|v| v.as_str());
    let host = field("host").unwrap_or("?");
    let reason = field("reason");
    match field("status").unwrap_or("unknown") {
        "updated" => format!("{host}: applied {}", field("applied").unwrap_or("?")),
        "failed" => format!("{host}: FAILED {}", reason.unwrap_or("?")),
        "blocked" => format!("{host}: BLOCKED {}", reason.unwrap_or("?")),
        "up_to_date" => format!("{host}: on {}", field("current").unwrap_or("?")),
        "update_available" => format!(
            "{host}: on {}, {} available",
            field("current").unwrap_or("?"),
            field("target").unwrap_or("?")
        ),
        status => match reason {
            Some(r) => format!("{host}: {status} ({r})"),
            None => format!("{host}: {status}"),
        },
    }
}

/// Narrate a long fan-out to stderr WHILE it runs.
///
/// The whole roll buffers its result until the end, so a ~21-minute fleet update
/// wrote one line of output for its entire duration and there was no way to tell
/// work from a hang (#608). The fan-out already flushes its run record after
/// every host (it must, for #625), so the progress signal exists on disk — this
/// reads it and reports each host as it lands, which is what operators were
/// otherwise reduced to grepping `daemon.jsonl` for.
///
/// stderr, never stdout: stdout carries the machine-readable result and must
/// stay parseable. Best-effort throughout — a tail that cannot read a record
/// prints nothing and never fails the call.
fn spawn_progress_tail(name: &str, started: std::time::SystemTime) -> Option<StopOnDrop> {
    let (_, prefix) = SEVERING_RUN_RECORDS.iter().find(|(n, _)| *n == name)?;
    // Only narrate for a human watching. Piped or redirected stderr belongs to a
    // script or a log, where a running commentary is noise.
    if !std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        return None;
    }
    let prefix = prefix.to_string();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        let mut seen = ProgressSeen::default();
        while !flag.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(PROGRESS_POLL);
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let Some(path) = newest_run_record(&prefix, started) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            #[allow(clippy::disallowed_types)]
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                // A half-written record is normal: the writer is not atomic and
                // we are reading it mid-roll. Try again on the next tick.
                continue;
            };
            emit_new_progress(&value, &mut seen);
        }
    });
    Some(StopOnDrop(stop))
}

/// Did the request fail because the connection died, rather than because the
/// daemon answered unsuccessfully?
///
/// A status response proves the daemon was alive and judged the call, so that
/// error is the true outcome and must never be replaced by a record. The two
/// shapes are distinguished by how the client reports them (see
/// `server::daemon_client`): a status failure names the status, a transport
/// failure does not.
fn is_transport_error(msg: &str) -> bool {
    !msg.contains("local daemon returned")
}

/// Try to dispatch one parsed clap match through the inventory.
/// Returns `Some(result)` if the (domain, verb) pair was found and ran;
/// `None` if no match — caller should fall through to legacy dispatch.
pub async fn try_dispatch(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Option<Result<()>> {
    let (domain, verb, op_matches) = walk_to_verb(matches)?;
    // A top-level alias (`orca update`) walks out as domain="" — map it back to
    // the op it aliases. The alias command was built from that same op, so its
    // matches parse identically.
    let (domain, verb): (&str, &str) = match alias_target(verb).filter(|_| domain.is_empty()) {
        Some((d, v)) => (d, v),
        None => (domain.as_str(), verb),
    };
    let op = ops().find(|o| o.domain == domain && o.verb == verb)?;
    let ctx = match ctx_with_peer(matches, ctx) {
        Ok(ctx) => ctx,
        Err(e) => return Some(Err(e)),
    };
    Some((op.run)(op_matches, ctx).await)
}

/// Lift the per-invocation `--peer` onto a fresh ctx clone so the shared base
/// ctx stays immutable (REST hot-path pattern).
fn ctx_with_peer(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Result<Arc<ToolCtx>> {
    Ok(match extract_peer_flag(matches)? {
        Some(peer) => {
            let mut owned = (*ctx).clone();
            owned.set_peer(Some(peer));
            Arc::new(owned)
        }
        None => ctx,
    })
}

/// Walk nested subcommands to the verb leaf. A node whose `.subcommand()` is
/// `Some` is treated as a domain segment (`system` → `mesh`); the first node
/// without a further subcommand is the verb. Returns `(domain, verb,
/// verb_matches)`, where `domain` is the dotted concat of the traversed
/// segments. `None` when no subcommand was selected.
fn walk_to_verb(matches: &ArgMatches) -> Option<(String, &str, &ArgMatches)> {
    let mut domain_parts: Vec<&str> = Vec::new();
    let mut cur = matches.subcommand()?;
    let (verb, op_matches) = loop {
        let (name, sub) = cur;
        if sub.subcommand().is_some() {
            domain_parts.push(name);
            cur = sub.subcommand()?;
        } else {
            break (name, sub);
        }
    };
    Some((domain_parts.join("."), verb, op_matches))
}

// ── Live unit surface (runtime service discovery) ───────────────────────────────
//
// The unit surface is not in the static `CliOp` inventory — its ops come from
// loaded plugins, known only at runtime. `unit` is internal: each kind is a
// top-level command (`orca vm …`, `orca lxc …`). The CLI process usually has no
// plugins loaded (the daemon does), so it fetches the live catalog from the
// daemon to build those commands + `--help`, and round-trips invocations through
// the same `POST /api/v1/<name>` path as REST/MCP. Falls back to the local
// catalog when the daemon isn't up (e.g. an embedded/in-process build).

/// Fetch the live managed-unit ops. Prefers the running daemon's
/// `GET /api/catalog` (so `--help` reflects what's actually loaded); falls back
/// to the in-process catalog when the daemon isn't reachable.
pub async fn fetch_unit_ops() -> Vec<crate::unit_surface::UnitOp> {
    if !local_daemon_reachable() {
        return crate::unit_surface::unit_ops();
    }
    let Some(client) = daemon_client() else {
        return crate::unit_surface::unit_ops();
    };
    match client.get_json("/api/catalog").await {
        #[allow(clippy::disallowed_types)]
        Ok(v) => serde_json::from_value::<Vec<crate::unit_surface::UnitOp>>(v)
            .unwrap_or_else(|_| crate::unit_surface::unit_ops()),
        Err(_) => crate::unit_surface::unit_ops(),
    }
}

/// Dispatch an `orca <kind> <op> [--json '{…}' | key=value …]` invocation, where
/// `<kind>` is a top-level command owned by the live unit surface (`vm`, `lxc`,
/// `container`, …). Returns `None` unless `<kind>.<op>` is one of `routes`
/// (caller falls through to the static op tree).
pub async fn dispatch_unit(
    matches: &ArgMatches,
    ctx: Arc<ToolCtx>,
    routes: &[String],
) -> Option<Result<()>> {
    let (kind, kind_sub) = matches.subcommand()?;
    let (op, op_sub) = kind_sub.subcommand()?;
    let name = format!("{kind}.{op}");
    if !routes.contains(&name) {
        return None;
    }
    let args = match build_unit_args(op_sub) {
        Ok(a) => a,
        Err(e) => return Some(Err(e)),
    };
    Some(run_unit(&name, args, &ctx).await)
}

/// Dispatch an `orca diagnostics <diagnose|repair> [flags]` invocation. Static
/// top-level command (unlike the dynamic unit kinds). Returns `None` if the top
/// subcommand isn't `diagnostics` (caller falls through to the static op tree).
#[allow(clippy::disallowed_types)]
pub async fn dispatch_diagnostics(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Option<Result<()>> {
    use serde_json::{Map, Value};
    let (top, sub) = matches.subcommand()?;
    if top != "diagnostics" {
        return None;
    }
    let ctx = match ctx_with_peer(matches, ctx) {
        Ok(ctx) => ctx,
        Err(e) => return Some(Err(e)),
    };
    let Some((op, op_sub)) = sub.subcommand() else {
        return Some(Err(anyhow::anyhow!(
            "usage: orca diagnostics <diagnose|repair> [flags]"
        )));
    };
    let mut map = Map::new();
    let (name, ok) = match op {
        "diagnose" => {
            if let Some(p) = op_sub.get_one::<String>("provider") {
                map.insert("provider".into(), Value::String(p.clone()));
            }
            ("diagnostics.diagnose", true)
        }
        "repair" => {
            for k in ["provider", "repair_id"] {
                // clap arg id is repair_id; flag is --repair-id
                if let Some(v) = op_sub.get_one::<String>(k) {
                    map.insert(k.into(), Value::String(v.clone()));
                }
            }
            ("diagnostics.repair", true)
        }
        other => ("", {
            let _ = other;
            false
        }),
    };
    if !ok {
        return Some(Err(anyhow::anyhow!("unknown diagnostics op: {op}")));
    }
    Some(run_diag(name, Value::Object(map), &ctx).await)
}

/// Dispatch an `orca ups <state|config|configure> [flags]` invocation. Static
/// top-level command mirroring [`dispatch_diagnostics`]. Returns `None` if the
/// top subcommand isn't `ups`.
#[allow(clippy::disallowed_types)]
pub async fn dispatch_ups(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Option<Result<()>> {
    use serde_json::{Map, Value};
    let (top, sub) = matches.subcommand()?;
    if top != "ups" {
        return None;
    }
    let ctx = match ctx_with_peer(matches, ctx) {
        Ok(ctx) => ctx,
        Err(e) => return Some(Err(e)),
    };
    let Some((op, op_sub)) = sub.subcommand() else {
        return Some(Err(anyhow::anyhow!(
            "usage: orca ups <state|config|configure> [flags]"
        )));
    };
    let mut map = Map::new();
    let name = match op {
        "state" | "config" => {
            for k in ["provider", "id"] {
                if let Some(v) = op_sub.get_one::<String>(k) {
                    map.insert(k.into(), Value::String(v.clone()));
                }
            }
            if op == "state" {
                "ups.state"
            } else {
                "ups.config"
            }
        }
        "configure" => {
            if let Some(p) = op_sub.get_one::<String>("provider") {
                map.insert("provider".into(), Value::String(p.clone()));
            }
            if let Some(c) = op_sub.get_one::<String>("config") {
                let cfg: Value =
                    serde_json::from_str(c).unwrap_or_else(|_| Value::String(c.clone()));
                map.insert("config".into(), cfg);
            }
            "ups.configure"
        }
        other => return Some(Err(anyhow::anyhow!("unknown ups op: {other}"))),
    };
    Some(run_diag(name, Value::Object(map), &ctx).await)
}

/// Dispatch `orca tunnel <list|apply|port-alias-set>` and
/// `orca vpn <session|port-forward>`. Mutating ops take their typed
/// body as `--args JSON`. Returns `None` for any other top subcommand.
#[allow(clippy::disallowed_types)]
pub async fn dispatch_tunnel(matches: &ArgMatches, ctx: Arc<ToolCtx>) -> Option<Result<()>> {
    use serde_json::{Map, Value};
    let (top, sub) = matches.subcommand()?;
    if top != "tunnel" && top != "vpn" {
        return None;
    }
    let ctx = match ctx_with_peer(matches, ctx) {
        Ok(ctx) => ctx,
        Err(e) => return Some(Err(e)),
    };
    let Some((op, op_sub)) = sub.subcommand() else {
        return Some(Err(anyhow::anyhow!("usage: orca {top} <op> [flags]")));
    };
    let name = match (top, op) {
        ("tunnel", "list") => "tunnel.list",
        ("tunnel", "apply") => "tunnel.apply",
        ("tunnel", "port-alias-set") => "tunnel.port_alias_set",
        ("vpn", "session") => "vpn.session",
        ("vpn", "port-forward") => "vpn.port_forward",
        _ => return Some(Err(anyhow::anyhow!("unknown {top} op: {op}"))),
    };
    let mut map = Map::new();
    if let Ok(Some(body)) = op_sub.try_get_one::<String>("args") {
        match serde_json::from_str::<Value>(body) {
            Ok(Value::Object(m)) => map = m,
            _ => return Some(Err(anyhow::anyhow!("--args must be a JSON object"))),
        }
    }
    if let Ok(Some(id)) = op_sub.try_get_one::<String>("id") {
        map.insert("id".into(), Value::String(id.clone()));
    }
    if let Ok(Some(true)) = op_sub.try_get_one::<bool>("dry-run") {
        map.insert(contract::plan::DRY_RUN_FIELD.into(), Value::Bool(true));
    }
    Some(run_diag(name, Value::Object(map), &ctx).await)
}

// ── Live plugin-verb surface (runtime registry projection) ──────────────────────
//
// Loaded-plugin tools (`agents.install`, `dockge.<verb>`, …) aren't in the static
// `CliOp` inventory — they register only in the running daemon. This mirrors the
// unit surface: fetch the live MCP catalog, project each `<domain>.<verb>` tool as
// `orca <domain> <verb>`, and round-trip invocations through `POST /api/v1/<name>`.
// Empty when the daemon isn't reachable (the CLI process loads no plugins), so the
// commands simply don't appear — the CLI is a projection of the live registry.

/// One loaded-plugin verb projected from the live MCP catalog.
#[derive(Clone)]
pub struct PluginVerbOp {
    /// Top-level command name (`orca <domain> …`), e.g. `agents`.
    pub domain: String,
    /// Verb leaf (`orca <domain> <verb>`), e.g. `install`.
    pub verb: String,
    /// One-line help sourced from the tool's description.
    pub description: String,
    /// The tool's declared input schema (shown in `--help`).
    #[allow(clippy::disallowed_types)]
    pub input_schema: serde_json::Value,
    /// Mutating verb: the CLI offers `--dry-run` to preview it.
    pub execute_gated: bool,
}

/// Fetch loaded-plugin verbs from the running daemon's `GET /api/mcp/catalog`.
/// Keeps any dotted tool name and splits it at the LAST dot: everything before
/// is the (possibly multi-segment, dotted) domain, the final segment is the
/// verb — so `systems.backups.schedules.runs.list` nests to arbitrary depth on
/// the CLI (`orca systems backups schedules runs list`) while the dotted form
/// stays the canonical NAME on REST/MCP. Bare names (no dot) are skipped.
/// Returns empty on any failure or when the daemon isn't reachable: plugin
/// verbs live in the daemon, so without it there is nothing to project.
#[allow(clippy::disallowed_types)]
pub async fn fetch_plugin_verb_ops() -> Vec<PluginVerbOp> {
    if !local_daemon_reachable() {
        return Vec::new();
    }
    let Some(client) = daemon_client() else {
        return Vec::new();
    };
    let Ok(v) = client.get_json("/api/mcp/catalog").await else {
        return Vec::new();
    };
    let Some(tools) = v.get("tools").and_then(|t| t.as_array()) else {
        return Vec::new();
    };
    let mut ops = Vec::new();
    for t in tools {
        let Some(name) = t.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        // Split at the LAST dot: the verb is the final segment, the domain is
        // the dotted prefix. `rsplit_once` returns None only for bare names
        // (no dot), which have no domain to nest under and are skipped.
        let Some((domain, verb)) = name.rsplit_once('.') else {
            continue;
        };
        let description = t
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or_default()
            .to_string();
        let input_schema = t
            .get("inputSchema")
            .or_else(|| t.get("input_schema"))
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let execute_gated = t
            .get("execute_gated")
            .and_then(|g| g.as_bool())
            .unwrap_or(false);
        ops.push(PluginVerbOp {
            domain: domain.to_string(),
            verb: verb.to_string(),
            description,
            input_schema,
            execute_gated,
        });
    }
    ops
}

/// True if `domain` is a live dynamic top-level command — a loaded-plugin verb
/// domain (`agents`, `dockge`, …) or a managed-unit kind (`vm`, `lxc`, …). The
/// pre-clap short-circuit uses this so `orca <domain> <verb>` routes to the
/// dynamic op tree before the derive `Cli`'s `project` positional swallows the
/// domain name. Callers must exclude built-in command names first (this returns
/// `true` for any catalog domain, including static-core ones, which dispatch_op
/// then resolves through the static tree). Returns `false` when the daemon isn't
/// reachable — nothing dynamic to route to.
pub async fn is_dynamic_domain(domain: &str) -> bool {
    // A dotted domain (`systems.backups.schedules`) is projected as a top-level
    // `orca systems …` command, so the routable top-level token is its FIRST
    // segment — match on that, not the whole dotted domain.
    if fetch_plugin_verb_ops()
        .await
        .iter()
        .any(|o| o.domain.split('.').next() == Some(domain))
    {
        return true;
    }
    crate::unit_surface::unit_kinds_from(&fetch_unit_ops().await)
        .iter()
        .any(|k| k == domain)
}

/// Unique top-level plugin domains from a set of verb ops — the FIRST segment of
/// each (possibly dotted) domain, since that is the `orca <domain>` command a
/// dotted domain nests beneath.
pub fn plugin_verb_domains_from(ops: &[PluginVerbOp]) -> Vec<String> {
    let mut domains: Vec<String> = Vec::new();
    for op in ops {
        let top = op.domain.split('.').next().unwrap_or(&op.domain);
        if !domains.iter().any(|d| d == top) {
            domains.push(top.to_string());
        }
    }
    domains
}

/// Build `orca <domain…> <verb>` clap commands from live plugin verbs. A dotted
/// domain nests to arbitrary depth: `systems.backups.schedules` projects as
/// `orca systems backups schedules <verb>`, mirroring the static [`build_root`]
/// dot-trie. Each verb leaf accepts the same generic args as the unit surface
/// (`--json '{…}'` or trailing `key=value` pairs), consumed by [`build_unit_args`].
pub fn plugin_verb_cli_commands_from(ops: Vec<PluginVerbOp>) -> Vec<clap::Command> {
    use std::collections::BTreeMap;

    // clap interns command names as `&'static str`. The CLI tree is built once per
    // short-lived `orca` invocation, so leaking the handful of dynamic domain/verb
    // names is bounded — the same accepted pattern as `unit_cli_commands_from`.
    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    // A node in the dotted-domain trie: intermediate domain segments become
    // nested subcommands; `ops` are the verb leaves that terminate at this node.
    #[derive(Default)]
    struct Node {
        children: BTreeMap<String, Node>,
        ops: Vec<PluginVerbOp>,
    }

    let mut tree = Node::default();
    for op in ops {
        let mut cur = &mut tree;
        for seg in op.domain.split('.') {
            cur = cur.children.entry(seg.to_string()).or_default();
        }
        cur.ops.push(op);
    }

    fn verb_leaf(op: &PluginVerbOp) -> clap::Command {
        let help = format!(
            "{}\n\nInput schema:\n{}",
            op.description,
            serde_json::to_string_pretty(&op.input_schema).unwrap_or_default()
        );
        let mut leaf = clap::Command::new(leak(op.verb.clone()))
            .about(op.description.clone())
            .long_about(help);
        if op.execute_gated {
            leaf = leaf.arg(
                clap::Arg::new(contract::plan::DRY_RUN_FIELD)
                    .long(DRY_RUN_FLAG)
                    .action(clap::ArgAction::SetTrue)
                    .help(
                        "Report what WOULD change and change nothing. Omitted, the \
                         change is applied.",
                    ),
            );
        }
        leaf.arg(
            clap::Arg::new("json")
                .long("json")
                .value_name("JSON")
                .help("Args as a JSON object matching the input schema"),
        )
        .arg(
            clap::Arg::new("pairs")
                .value_name("KEY=VALUE")
                .num_args(0..)
                .help("Args as key=value pairs (values parsed as JSON, else string)"),
        )
        .arg(system_id_flag())
    }

    fn materialize(name: String, mut node: Node) -> clap::Command {
        let mut cmd = clap::Command::new(leak(name.clone()))
            .about(format!("{name} plugin verbs (live, plugin-driven)"))
            .subcommand_required(true)
            .arg_required_else_help(true);
        node.ops.sort_by(|a, b| a.verb.cmp(&b.verb));
        for op in &node.ops {
            cmd = cmd.subcommand(verb_leaf(op));
        }
        for (child_name, child) in node.children {
            cmd = cmd.subcommand(materialize(child_name, child));
        }
        cmd
    }

    tree.children
        .into_iter()
        .map(|(name, node)| materialize(name, node))
        .collect()
}

#[allow(clippy::disallowed_types)]
fn plugin_verb_args(verb_sub: &ArgMatches) -> Result<serde_json::Value> {
    let mut args = build_unit_args(verb_sub)?;
    let dry_run = verb_sub
        .try_get_one::<bool>(contract::plan::DRY_RUN_FIELD)
        .ok()
        .flatten()
        .copied()
        .unwrap_or(false);
    if dry_run {
        let obj = args
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("--dry-run needs a JSON object payload"))?;
        obj.insert(contract::plan::DRY_RUN_FIELD.to_string(), true.into());
    }
    Ok(args)
}

/// Dispatch an `orca <domain> <verb> [--json '{…}' | key=value …]` invocation,
/// where `<domain>` is a live plugin domain. Mirrors [`dispatch_unit`]; the
/// `<domain>.<verb>` call round-trips through the daemon's REST path. Returns
/// `None` if the top subcommand isn't a plugin domain (caller falls through to the
/// static op tree).
pub async fn dispatch_plugin_verb(
    matches: &ArgMatches,
    ctx: Arc<ToolCtx>,
    domains: &[String],
) -> Option<Result<()>> {
    // Gate on the top-level segment: a dotted domain nests beneath its first
    // segment (`orca systems …`), so that is the token `domains` carries.
    let top = matches.subcommand().map(|(name, _)| name)?;
    if !domains.iter().any(|d| d == top) {
        return None;
    }
    // Reuse the shared walker so nested plugin verbs reconstruct the same dotted
    // NAME the static tree uses (`systems.backups.schedules.runs.list`).
    let Some((domain, verb, verb_sub)) = walk_to_verb(matches) else {
        return Some(Err(anyhow::anyhow!(
            "usage: orca {top} <verb> [--json '{{…}}' | key=value …]"
        )));
    };
    let name = format!("{domain}.{verb}");
    let args = match plugin_verb_args(verb_sub) {
        Ok(a) => a,
        Err(e) => return Some(Err(e)),
    };
    Some(run_unit(&name, args, &ctx).await)
}

// Diagnostics op payload/response across the daemon boundary — same opaque seam
// as unit ops (typed at the contract layer; forwarded as JSON here).
#[allow(clippy::disallowed_types)]
async fn run_diag(name: &str, args: serde_json::Value, ctx: &ToolCtx) -> Result<()> {
    let out = if let Some(peer) = ctx.peer() {
        ctx.service::<Arc<dyn RemoteExec>>()?
            .exec(
                peer,
                name,
                args,
                ctx.relay_caller(),
                ctx.correlation_id().map(str::to_string),
            )
            .await?
    } else if local_daemon_reachable() {
        post_daemon_raw(name, &args, ctx).await?
    } else {
        match crate::diagnostics_surface::diagnostics_dispatch(name, &args, None).await {
            Some(r) => r?,
            None => anyhow::bail!("unknown op: {name}"),
        }
    };
    println!("{}", crate::value_to_text(&out));
    Ok(())
}

/// The `--system-id <uuid>` flag on unit and plugin verb leaves; carried to
/// the daemon as the `systemId` arg, which routes the call to that system.
pub(crate) fn system_id_flag() -> clap::Arg {
    clap::Arg::new(crate::registry::SYSTEM_ID_KEY)
        .long("system-id")
        .value_name("UUID")
        .help("UUID of the system to run this on (default: this system)")
}

/// Parse a unit leaf's args: `--json '{…}'` wins; otherwise `key=value` pairs
/// (each value parsed as JSON, falling back to a string).
///
/// Unit-op args cross the CLI→daemon boundary as opaque JSON: each op's payload
/// is typed per-plugin (declared in its schema), but at this generic dispatch
/// layer the CLI only forwards the free-form object to the daemon's REST
/// surface — the designated opaque seam, like plugin-loader's file-level allow.
#[allow(clippy::disallowed_types)]
fn build_unit_args(m: &ArgMatches) -> Result<serde_json::Value> {
    use serde_json::Value;
    let mut args = build_unit_payload(m)?;
    let system_id = m
        .try_get_one::<String>(crate::registry::SYSTEM_ID_KEY)
        .ok()
        .flatten();
    if let Some(id) = system_id {
        let obj = args
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("--system-id needs a JSON object payload"))?;
        obj.insert(
            crate::registry::SYSTEM_ID_KEY.to_string(),
            Value::String(id.clone()),
        );
    }
    Ok(args)
}

#[allow(clippy::disallowed_types)]
fn build_unit_payload(m: &ArgMatches) -> Result<serde_json::Value> {
    use serde_json::{Map, Value};
    if let Some(js) = m.get_one::<String>("json") {
        return serde_json::from_str(js).map_err(|e| anyhow::anyhow!("invalid --json: {e}"));
    }
    let mut map = Map::new();
    if let Some(pairs) = m.get_many::<String>("pairs") {
        for pair in pairs {
            let (k, v) = pair
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("expected key=value, got: {pair}"))?;
            let val: Value =
                serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string()));
            map.insert(k.to_string(), val);
        }
    }
    Ok(Value::Object(map))
}

// Opaque unit-op payload forwarded to the daemon — see [`build_unit_args`].
#[allow(clippy::disallowed_types)]
async fn run_unit(name: &str, args: serde_json::Value, ctx: &ToolCtx) -> Result<()> {
    let routed = args.get(crate::registry::SYSTEM_ID_KEY).is_some()
        && !crate::registry::declares_system(name);
    if routed && ctx.peer().is_some() {
        anyhow::bail!("conflicting routing target: use --system-id alone");
    }
    let out = if local_daemon_reachable() {
        // A sign-in error from another system is that system's, not this
        // terminal's session, so only a call answered here may prompt.
        retry_after_sign_in(
            || post_daemon_raw(name, &args, ctx),
            !routed && ctx.peer().is_none() && interactive_terminal(),
            || sign_in(ctx),
        )
        .await?
    } else if routed {
        anyhow::bail!("--system-id needs the local daemon, which is not reachable");
    } else {
        match crate::unit_surface::unit_dispatch(name, &args, None).await {
            Some(r) => r?,
            None => anyhow::bail!("unknown unit op: {name}"),
        }
    };
    println!("{}", crate::value_to_text(&out));
    Ok(())
}

/// Both stdin and stdout are a terminal: an operator is there to sign in.
fn interactive_terminal() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Run `attempt`; if it fails only because there is no signed-in session and
/// `may_prompt`, run `sign_in` and retry once. Otherwise the error returns
/// as is, carrying its sign-in remediation.
async fn retry_after_sign_in<T, A, AF, S, SF>(attempt: A, may_prompt: bool, sign_in: S) -> Result<T>
where
    A: Fn() -> AF,
    AF: Future<Output = Result<T>>,
    S: FnOnce() -> SF,
    SF: Future<Output = Result<()>>,
{
    match attempt().await {
        Err(e) if may_prompt && contract::container_lifecycle::is_sign_in_required(&e) => {
            sign_in().await?;
            attempt().await
        }
        r => r,
    }
}

/// The interactive `orca auth login` flow (terminal form first, browser
/// second), run as if the operator had typed it, with everything it prints
/// on stderr so the retried call's output alone reaches stdout.
async fn sign_in(ctx: &ToolCtx) -> Result<()> {
    let op = ops()
        .find(|o| o.domain == "auth" && o.verb == "login")
        .ok_or_else(|| {
            anyhow::anyhow!("sign in required, and `orca auth login` is not available")
        })?;
    let matches = (op.build)().try_get_matches_from(["login", SIGN_IN_ONLY_FLAG])?;
    (op.run)(&matches, Arc::new(ctx.clone())).await
}

/// The hidden `orca auth login` flag [`sign_in`] passes: print to stderr only.
pub const SIGN_IN_ONLY_FLAG: &str = "--sign-in-only";

/// POST a raw `(name, body)` through the daemon's `/api/v1/<name>` — the same
/// route REST/MCP use. Mirrors [`exec_local_daemon`] but for a dynamic name
/// (unit ops have no static `OrcaToolDef`).
///
/// Opaque unit-op payload/response across the daemon boundary — see
/// [`build_unit_args`].
#[allow(clippy::disallowed_types)]
async fn post_daemon_raw(
    name: &str,
    body: &serde_json::Value,
    ctx: &ToolCtx,
) -> Result<serde_json::Value> {
    let client =
        daemon_client().ok_or_else(|| anyhow::anyhow!("no daemon client installed for {name}"))?;
    let cid = ctx.correlation_id().map(str::to_string);
    client.post_tool(name, body.clone(), cid).await
}

/// Register one op with the unified CLI surface.
///
/// ```
/// # extern crate self as plugin_toolkit;
/// # pub extern crate dispatch;
/// # pub use ::{anyhow, clap, contract, inventory, serde_json};
/// # use contract::{OrcaTool, OrcaToolDef, ToolCtx};
/// # use dispatch::register_op;
/// # use schemars::JsonSchema;
/// # use serde::{Deserialize, Serialize};
/// # #[derive(Serialize, Deserialize, JsonSchema)]
/// # pub struct Engine { name: String, url: String }
/// # #[derive(Serialize, Deserialize, JsonSchema)]
/// # pub struct Engines(Vec<Engine>);
/// # #[derive(Serialize, Deserialize, JsonSchema, clap::Args)]
/// # pub struct NoArgs {}
/// # pub struct EngineList;
/// # impl OrcaToolDef for EngineList {
/// #     const NAME: &'static str = "engine_list";
/// #     const DESCRIPTION: &'static str = "List engines.";
/// #     type Args = NoArgs;
/// #     type Output = Engines;
/// # }
/// # #[async_trait::async_trait]
/// # impl OrcaTool for EngineList {
/// #     async fn run(_: NoArgs, _: &ToolCtx) -> anyhow::Result<Engines> { Ok(Engines(vec![])) }
/// # }
/// register_op! {
///     tool: EngineList,
///     domain: "engine",
///     verb: "list",
///     summary: "List registered LLM backends",
///     render: |out| {
///         for p in out.0 { println!("{} {}", p.name, p.url); }
///     }
/// }
/// # fn main() {}
/// ```
///
/// Requires `Tool::Args: clap::Args` so the macro can auto-derive the
/// subcommand's flags from the same struct that MCP/REST already serialize.
#[macro_export]
macro_rules! register_op {
    // Default form: pretty-print the output as JSON. Use this during the
    // mechanical sweep and override per-tool when human-friendly output
    // matters (e.g. `engine list` colored table).
    (
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr $(,)?
    ) => {
        $crate::register_op! {
            crate_path: ::plugin_toolkit,
            tool: $tool,
            domain: $domain,
            verb: $verb,
            summary: $summary,
        }
    };
    (
        crate_path: $cp:path,
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr $(,)?
    ) => {
        $crate::register_op! {
            crate_path: $cp,
            tool: $tool,
            domain: $domain,
            verb: $verb,
            summary: $summary,
            render: |out| {
                let s = __cp::serde_json::to_string_pretty(&out)
                    .unwrap_or_else(|e| format!("<unserializable output: {e}>"));
                println!("{s}");
            }
        }
    };
    (
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr,
        render: |$out:ident| $render:block $(,)?
    ) => {
        $crate::register_op! {
            crate_path: ::plugin_toolkit,
            tool: $tool,
            domain: $domain,
            verb: $verb,
            summary: $summary,
            render: |$out| $render
        }
    };
    (
        crate_path: $cp:path,
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr,
        render: |$out:ident| $render:block $(,)?
    ) => {
        const _: () = {
            use $cp as __cp;
            use __cp::dispatch::cli::{CliOp, CliBuildFn, CliRunFn};
            use __cp::contract::{OrcaTool, OrcaToolDef};

            fn build() -> __cp::clap::Command {
                let mut cmd = __cp::clap::Command::new($verb).about($summary);
                // Added here rather than on `T::Args` because the gate reads
                // `dryRun` off the raw args, and a gated verb must never
                // declare the field itself.
                if <$tool as OrcaToolDef>::EXECUTE_GATED || <$tool as OrcaToolDef>::DRY_RUN_AWARE {
                    cmd = cmd.arg(
                        __cp::clap::Arg::new(__cp::contract::plan::DRY_RUN_FIELD)
                            .long(__cp::dispatch::cli::DRY_RUN_FLAG)
                            .action(__cp::clap::ArgAction::SetTrue)
                            .help(
                                "Report what WOULD change and change nothing. Omitted, the \
                                 change is applied.",
                            ),
                    );
                }
                if <$tool as OrcaToolDef>::EXECUTE_GATED {
                    cmd = cmd
                        .arg(
                            __cp::clap::Arg::new(__cp::contract::plan::EXECUTE_FIELD)
                                .long(__cp::contract::plan::EXECUTE_FIELD)
                                .action(__cp::clap::ArgAction::SetTrue)
                                .hide(true),
                        );
                }
                // Cross-cutting `--peer <PEER>` is registered as a global flag
                // on the root command (see `build_root`) and propagates to
                // every subcommand automatically. Don't redeclare it here —
                // clap rejects duplicate `long` names on globals.
                <<$tool as OrcaToolDef>::Args as __cp::clap::Args>::augment_args(cmd)
            }

            fn run(
                m: &__cp::clap::ArgMatches,
                ctx: ::std::sync::Arc<__cp::contract::ToolCtx>,
            ) -> ::std::pin::Pin<Box<dyn ::std::future::Future<Output = __cp::anyhow::Result<()>> + Send>> {
                let m = m.clone();
                Box::pin(async move {
                    // `try_dispatch` already lifted the global `--peer` value
                    // onto the ctx clone before invoking us; read it there.
                    let peer = ctx.peer().map(|s| s.to_string());
                    let args = <<$tool as OrcaToolDef>::Args as __cp::clap::FromArgMatches>::from_arg_matches(&m)
                        .map_err(|e| __cp::anyhow::anyhow!("{e}"))?;
                    // A gated verb returns a plan under `--dry-run` and its
                    // `Output` otherwise; decode only the shape asked for.
                    let dry_run = (<$tool as OrcaToolDef>::EXECUTE_GATED
                        || <$tool as OrcaToolDef>::DRY_RUN_AWARE)
                        && m.get_flag(__cp::contract::plan::DRY_RUN_FIELD);
                    if <$tool as OrcaToolDef>::EXECUTE_GATED || dry_run {
                        let value = __cp::dispatch::cli::exec_gated::<$tool>(
                            args,
                            dry_run,
                            peer.as_deref(),
                            &ctx,
                        )
                        .await?;
                        if dry_run && <$tool as OrcaToolDef>::EXECUTE_GATED {
                            // The plan IS the answer here — print it as-is.
                            println!(
                                "{}",
                                __cp::serde_json::to_string_pretty(&value)
                                    .unwrap_or_else(|_| value.to_string())
                            );
                            return Ok(());
                        }
                        let $out: <$tool as OrcaToolDef>::Output =
                            __cp::serde_json::from_value(value).map_err(|e| {
                                __cp::anyhow::anyhow!(
                                    "decode {} output: {e}",
                                    <$tool as OrcaToolDef>::NAME
                                )
                            })?;
                        { $render }
                        return Ok(());
                    }
                    let $out: <$tool as OrcaToolDef>::Output = if let Some(peer) = peer {
                        __cp::dispatch::cli::exec_remote::<$tool>(&peer, args, &ctx).await?
                    } else if <$tool as OrcaToolDef>::LOCAL_ONLY
                        || !__cp::dispatch::cli::local_daemon_reachable()
                    {
                        // Pre-daemon ops (install, daemon start, --version) and
                        // every CLI invocation on a host that isn't running orca
                        // execute in-process. Once the daemon is up, every other
                        // tool round-trips through its HTTP surface so CLI = REST
                        // = MCP — see [[feedback-cli-api-mcp-one-path]].
                        <$tool as OrcaTool>::run(args, &ctx).await?
                    } else {
                        __cp::dispatch::cli::exec_local_daemon::<$tool>(args, &ctx).await?
                    };
                    { $render }
                    Ok(())
                })
            }

            __cp::inventory::submit! {
                CliOp {
                    domain: $domain,
                    verb: $verb,
                    summary: $summary,
                    build: build as CliBuildFn,
                    run: run as CliRunFn,
                }
            }
        };
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Command;

    fn flat_root() -> Command {
        Command::new("orca").subcommand(
            Command::new("engine")
                .subcommand_required(true)
                .subcommand(Command::new("list")),
        )
    }

    fn nested_root() -> Command {
        Command::new("orca").subcommand(
            Command::new("system")
                .subcommand_required(true)
                .subcommand(
                    Command::new("mesh")
                        .subcommand_required(true)
                        .subcommand(Command::new("list")),
                )
                .subcommand(Command::new("list")), // system.list lives alongside system.mesh.*
        )
    }

    #[test]
    fn walk_to_verb_flat_domain() {
        let m = flat_root().get_matches_from(["orca", "engine", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "engine");
        assert_eq!(verb, "list");
    }

    #[test]
    fn walk_to_verb_nested_domain() {
        let m = nested_root().get_matches_from(["orca", "system", "mesh", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "system.mesh");
        assert_eq!(verb, "list");
    }

    #[test]
    fn walk_to_verb_mixed_tree_resolves_shallow_verb() {
        // `system.list` must still resolve when `system.mesh.*` exists as a
        // sibling branch under the same `system` segment.
        let m = nested_root().get_matches_from(["orca", "system", "list"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "system");
        assert_eq!(verb, "list");
    }

    #[test]
    fn walk_to_verb_bare_top_level_command_has_empty_domain() {
        // A bare top-level command (`orca update`) — the empty-domain surface —
        // resolves to (domain="", verb) so `ops().find(domain=="" && verb)` hits
        // the first-class fan-out op.
        let root = Command::new("orca").subcommand(Command::new("update"));
        let m = root.get_matches_from(["orca", "update"]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "");
        assert_eq!(verb, "update");
    }

    #[test]
    fn walk_to_verb_no_subcommand_returns_none() {
        let m = Command::new("orca")
            .subcommand(Command::new("engine"))
            .get_matches_from(["orca"]);
        assert!(walk_to_verb(&m).is_none());
    }

    fn plugin_op(domain: &str, verb: &str) -> PluginVerbOp {
        PluginVerbOp {
            domain: domain.to_string(),
            verb: verb.to_string(),
            description: format!("{domain}.{verb}"),
            input_schema: serde_json::json!({}),
            execute_gated: false,
        }
    }

    #[test]
    fn plugin_verbs_nest_dotted_domains_to_arbitrary_depth() {
        let ops = vec![
            plugin_op("agents", "install"),
            plugin_op("systems.backups.schedules.runs", "list"),
            plugin_op("systems", "list"),
        ];
        // Top-level domains collapse to first segments (systems appears once).
        let mut tops = plugin_verb_domains_from(&ops);
        tops.sort();
        assert_eq!(tops, vec!["agents".to_string(), "systems".to_string()]);

        let cmds = plugin_verb_cli_commands_from(ops);
        let mut root = Command::new("orca");
        for c in cmds {
            root = root.subcommand(c);
        }
        // The deep path parses as nested subcommands and walk_to_verb rebuilds
        // the canonical dotted NAME.
        let m = root.clone().get_matches_from([
            "orca",
            "systems",
            "backups",
            "schedules",
            "runs",
            "list",
        ]);
        let (domain, verb, _) = walk_to_verb(&m).unwrap();
        assert_eq!(domain, "systems.backups.schedules.runs");
        assert_eq!(verb, "list");

        // A verb leaf living alongside the nested branch still resolves.
        let m2 = root.get_matches_from(["orca", "systems", "list"]);
        let (domain2, verb2, _) = walk_to_verb(&m2).unwrap();
        assert_eq!(domain2, "systems");
        assert_eq!(verb2, "list");
    }

    #[test]
    fn ops_iterator_returns_inventory_entries() {
        // Smoke: just ensure the iterator can be exhausted without panicking.
        let count = ops().count();
        // dispatch's own test binary has no registered ops, but inventory
        // may carry entries pulled in from upstream crates — either is fine.
        let _ = count;
    }

    #[test]
    fn alias_target_maps_bare_update_to_system_update() {
        assert_eq!(alias_target("update"), Some(("system", "update")));
        assert!(alias_target("system").is_none());
        assert!(alias_target("nope").is_none());
    }

    #[test]
    fn build_root_adds_global_peer_flag_even_with_empty_inventory() {
        let cmd = build_root(Command::new("orca"));
        // The global --peer flag is always present.
        let m = cmd
            .clone()
            .try_get_matches_from(["orca", "--peer", "host-e"]);
        assert!(m.is_ok(), "global --peer must parse: {m:?}");
    }

    #[test]
    fn extract_peer_flag_reads_top_level_then_subcommand_and_refuses_blank() {
        let root = || {
            Command::new("orca")
                .arg(clap::Arg::new(PEER_FLAG).long("peer").global(true))
                .subcommand(
                    Command::new("engine")
                        .subcommand_required(true)
                        .subcommand(Command::new("list")),
                )
        };
        let peer = |args: &[&str]| extract_peer_flag(&root().get_matches_from(args));

        assert_eq!(
            peer(&["orca", "--peer", "host-a", "engine", "list"])
                .unwrap()
                .as_deref(),
            Some("host-a")
        );
        // Subcommand-level set (clap globals attach there too).
        assert_eq!(
            peer(&["orca", "engine", "list", "--peer", "host-b"])
                .unwrap()
                .as_deref(),
            Some("host-b")
        );
        for blank in ["", "   "] {
            let err = peer(&["orca", "--peer", blank, "engine", "list"]).unwrap_err();
            assert!(err.to_string().contains("peer: "), "{err}");
        }
        assert!(peer(&["orca", "engine", "list"]).unwrap().is_none());
    }

    #[tokio::test]
    async fn try_dispatch_returns_none_for_unregistered_domain() {
        // Construct a synthetic root containing a subcommand whose
        // (domain, verb) pair is guaranteed not to match any registered op.
        let cmd = Command::new("orca").subcommand(
            Command::new("__orca_unregistered_domain_xyz")
                .subcommand_required(true)
                .subcommand(Command::new("nope")),
        );
        let m = cmd.get_matches_from(["orca", "__orca_unregistered_domain_xyz", "nope"]);
        let cfg = std::sync::Arc::new(contract::config::Config::load().unwrap());
        let ctx = std::sync::Arc::new(contract::ToolCtx::new(cfg));
        assert!(try_dispatch(&m, ctx).await.is_none());
    }

    #[tokio::test]
    async fn try_dispatch_returns_none_when_no_subcommand_selected() {
        let m = Command::new("orca").get_matches_from(["orca"]);
        let cfg = std::sync::Arc::new(contract::config::Config::load().unwrap());
        let ctx = std::sync::Arc::new(contract::ToolCtx::new(cfg));
        assert!(try_dispatch(&m, ctx).await.is_none());
    }

    #[tokio::test]
    async fn exec_remote_propagates_through_registered_remote_exec_service() {
        use contract::{CallerIdentity, OrcaToolDef, RemoteExec};
        use schemars::JsonSchema;
        use serde::{Deserialize, Serialize};
        use std::sync::Arc;

        // Minimal tool definition.
        #[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
        struct Args {
            x: u32,
        }
        #[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
        struct Out {
            y: u32,
        }
        struct ExampleTool;
        impl OrcaToolDef for ExampleTool {
            type Args = Args;
            type Output = Out;
            const NAME: &'static str = "example.echo";
            const DESCRIPTION: &'static str = "echo";
        }

        struct DoubleExec;
        #[async_trait::async_trait]
        impl RemoteExec for DoubleExec {
            #[allow(clippy::disallowed_types)]
            async fn exec(
                &self,
                peer: &str,
                tool: &str,
                args: serde_json::Value,
                _caller: Option<CallerIdentity>,
                _correlation_id: Option<String>,
            ) -> anyhow::Result<serde_json::Value> {
                assert_eq!(peer, "host-x");
                assert_eq!(tool, "example.echo");
                let x = args["x"].as_u64().unwrap() as u32;
                Ok(serde_json::json!({ "y": x * 2 }))
            }
        }

        let cfg = Arc::new(contract::config::Config::load().unwrap());
        let mut ctx = contract::ToolCtx::new(cfg);
        let svc: Arc<dyn RemoteExec> = Arc::new(DoubleExec);
        ctx.register_service(svc);
        let out = exec_remote::<ExampleTool>("host-x", Args { x: 21 }, &ctx)
            .await
            .unwrap();
        assert_eq!(out, Out { y: 42 });
    }

    #[tokio::test]
    async fn exec_gated_to_a_peer_sends_execute_or_a_neutralized_dry_run() {
        use contract::{CallerIdentity, OrcaToolDef, RemoteExec};
        use schemars::JsonSchema;
        use serde::{Deserialize, Serialize};
        use std::sync::{Arc, Mutex};

        #[derive(Serialize, Deserialize, JsonSchema)]
        struct Args {
            apply: bool,
        }
        struct Gated;
        impl OrcaToolDef for Gated {
            type Args = Args;
            type Output = ();
            const NAME: &'static str = "ex.gated";
            const DESCRIPTION: &'static str = "gated";
            const EXECUTE_GATED: bool = true;
            fn neutralize_for_dry_run(args: &mut Args) {
                args.apply = false;
            }
        }

        #[allow(clippy::disallowed_types)]
        struct Spy(Mutex<Vec<serde_json::Value>>);
        #[async_trait::async_trait]
        impl RemoteExec for Spy {
            #[allow(clippy::disallowed_types)]
            async fn exec(
                &self,
                _peer: &str,
                _tool: &str,
                args: serde_json::Value,
                _caller: Option<CallerIdentity>,
                _correlation_id: Option<String>,
            ) -> anyhow::Result<serde_json::Value> {
                self.0.lock().unwrap().push(args);
                Ok(serde_json::Value::Null)
            }
        }

        let cfg = Arc::new(contract::config::Config::load().unwrap());
        let mut ctx = contract::ToolCtx::new(cfg);
        let spy = Arc::new(Spy(Mutex::new(Vec::new())));
        let svc: Arc<dyn RemoteExec> = spy.clone();
        ctx.register_service(svc);

        exec_gated::<Gated>(Args { apply: true }, false, Some("host-x"), &ctx)
            .await
            .unwrap();
        exec_gated::<Gated>(Args { apply: true }, true, Some("host-x"), &ctx)
            .await
            .unwrap();
        let calls = spy.0.lock().unwrap().clone();
        assert_eq!(
            calls[0],
            serde_json::json!({ "apply": true, "execute": true })
        );
        assert_eq!(
            calls[1],
            serde_json::json!({ "apply": false, "dryRun": true })
        );

        exec_remote::<Gated>("host-x", Args { apply: true }, &ctx)
            .await
            .unwrap();
        let mut dry_ctx = ctx.clone();
        dry_ctx.set_dry_run(true);
        exec_remote::<Gated>("host-x", Args { apply: true }, &dry_ctx)
            .await
            .unwrap();
        let calls = spy.0.lock().unwrap();
        assert_eq!(
            calls[2],
            serde_json::json!({ "apply": true, "execute": true })
        );
        assert_eq!(
            calls[3],
            serde_json::json!({ "apply": false, "dryRun": true })
        );
    }

    #[tokio::test]
    async fn exec_remote_errors_when_no_remote_exec_service_registered() {
        use contract::OrcaToolDef;
        use schemars::JsonSchema;
        use serde::{Deserialize, Serialize};

        #[derive(Serialize, Deserialize, JsonSchema)]
        struct A;
        #[derive(Serialize, Deserialize, JsonSchema)]
        struct B;
        struct T2;
        impl OrcaToolDef for T2 {
            type Args = A;
            type Output = B;
            const NAME: &'static str = "ex.t2";
            const DESCRIPTION: &'static str = "t2";
        }

        let cfg = std::sync::Arc::new(contract::config::Config::load().unwrap());
        let ctx = contract::ToolCtx::new(cfg);
        assert!(exec_remote::<T2>("h", A, &ctx).await.is_err());
    }

    // ── build_unit_args ─────────────────────────────────────────────────────

    fn unit_leaf() -> Command {
        Command::new("op")
            .arg(clap::Arg::new("json").long("json"))
            .arg(
                clap::Arg::new("pairs")
                    .num_args(0..)
                    .action(clap::ArgAction::Append),
            )
    }

    #[test]
    fn build_unit_args_json_flag_wins() {
        let m = unit_leaf().get_matches_from(["op", "--json", r#"{"a":1,"b":"x"}"#]);
        let v = build_unit_args(&m).unwrap();
        assert_eq!(v["a"], serde_json::json!(1));
        assert_eq!(v["b"], serde_json::json!("x"));
    }

    #[test]
    fn build_unit_args_invalid_json_errors() {
        let m = unit_leaf().get_matches_from(["op", "--json", "{not json"]);
        let err = build_unit_args(&m).unwrap_err();
        assert!(err.to_string().contains("invalid --json"), "{err}");
    }

    #[test]
    fn build_unit_args_key_value_pairs_parse_as_json_then_string() {
        let m = unit_leaf().get_matches_from(["op", "n=5", "flag=true", "name=vm1"]);
        let v = build_unit_args(&m).unwrap();
        // Numbers/bools parse as JSON scalars.
        assert_eq!(v["n"], serde_json::json!(5));
        assert_eq!(v["flag"], serde_json::json!(true));
        // Bare word isn't valid JSON → falls back to a string.
        assert_eq!(v["name"], serde_json::json!("vm1"));
    }

    #[test]
    fn build_unit_args_value_with_equals_splits_on_first() {
        let m = unit_leaf().get_matches_from(["op", "kv=a=b"]);
        let v = build_unit_args(&m).unwrap();
        assert_eq!(v["kv"], serde_json::json!("a=b"));
    }

    #[test]
    fn build_unit_args_missing_equals_errors() {
        let m = unit_leaf().get_matches_from(["op", "bogus"]);
        let err = build_unit_args(&m).unwrap_err();
        assert!(err.to_string().contains("expected key=value"), "{err}");
    }

    #[test]
    fn build_unit_args_empty_is_empty_object() {
        let m = unit_leaf().get_matches_from(["op"]);
        let v = build_unit_args(&m).unwrap();
        assert_eq!(v, serde_json::json!({}));
    }

    #[test]
    fn build_unit_args_system_id_flag_lands_in_args() {
        let leaf = || unit_leaf().arg(system_id_flag());
        let id = "0190a1b2-0000-7000-8000-000000000002";
        let m = leaf().get_matches_from(["op", "--system-id", id, "n=1"]);
        assert_eq!(
            build_unit_args(&m).unwrap(),
            serde_json::json!({ "n": 1, "systemId": id })
        );
        let m = leaf().get_matches_from(["op", "--system-id", id, "--json", r#"{"a":1}"#]);
        assert_eq!(build_unit_args(&m).unwrap()["systemId"], id);
    }

    #[test]
    fn build_unit_args_system_id_rejects_non_object_payload() {
        let m = unit_leaf().arg(system_id_flag()).get_matches_from([
            "op",
            "--system-id",
            "0190a1b2-0000-7000-8000-000000000002",
            "--json",
            "[1]",
        ]);
        let err = build_unit_args(&m).unwrap_err();
        assert!(err.to_string().contains("JSON object"), "got: {err}");
    }

    #[test]
    fn plugin_verb_leaf_system_id_reaches_body() {
        let mut root = Command::new("orca");
        for c in plugin_verb_cli_commands_from(vec![plugin_op("docker", "ps")]) {
            root = root.subcommand(c);
        }
        let id = "0190a1b2-0000-7000-8000-000000000002";
        let m = root.get_matches_from(["orca", "docker", "ps", "--system-id", id, "all=true"]);
        let (_, _, leaf) = walk_to_verb(&m).unwrap();
        assert_eq!(
            build_unit_args(leaf).unwrap(),
            serde_json::json!({ "all": true, "systemId": id })
        );
    }

    #[tokio::test]
    async fn run_unit_system_id_with_peer_errors() {
        let cfg = Arc::new(contract::config::Config::load().unwrap());
        let mut ctx = ToolCtx::new(cfg);
        ctx.set_peer(Some("there".into()));
        let args = serde_json::json!({ "systemId": "0190a1b2-0000-7000-8000-000000000002" });
        let err = run_unit("docker.ps", args, &ctx).await.unwrap_err();
        assert!(
            err.to_string().contains("conflicting routing target"),
            "got: {err}"
        );
    }

    #[test]
    fn run_unit_system_id_without_daemon_errors() {
        with_env_lock(|| {
            let saved = std::env::var("ORCA_DAEMON_URL").ok();
            unsafe {
                std::env::set_var("ORCA_DAEMON_URL", "http://127.0.0.1:1");
            }
            let ctx = ToolCtx::new(Arc::new(contract::config::Config::load().unwrap()));
            let args = serde_json::json!({ "systemId": "0190a1b2-0000-7000-8000-000000000002" });
            let res = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(run_unit("docker.ps", args, &ctx));
            match saved {
                Some(v) => unsafe { std::env::set_var("ORCA_DAEMON_URL", v) },
                None => unsafe { std::env::remove_var("ORCA_DAEMON_URL") },
            }
            let err = res.unwrap_err();
            assert!(
                err.to_string().contains("needs the local daemon"),
                "got: {err}"
            );
        });
    }

    // ── build_root: dotted-domain nesting ───────────────────────────────────

    #[test]
    fn build_root_adds_global_peer_to_nested_subcommands() {
        // With an empty inventory there are no domains, but the global --peer is
        // still attached and must be accepted anywhere on the line.
        let cmd = build_root(Command::new("orca"));
        assert!(
            cmd.clone()
                .try_get_matches_from(["orca", "--peer", "h"])
                .is_ok()
        );
    }

    // ── env-driven URL/port resolution (serialized: mutates process env) ─────

    #[test]
    fn daemon_url_and_port_precedence() {
        // These share process env, so run them in one test serialized behind the
        // crate-wide ENV_LOCK — this test transiently resolves to the DEFAULT
        // port, where a real dev daemon may be listening, so a concurrent
        // reachability probe would flip true and break its caller.
        let _lock = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved: Vec<(&str, Option<String>)> = ["ORCA_DAEMON_URL", "ORCA_HTTP_PORT", "ORCA_HOME"]
            .iter()
            .map(|k| (*k, std::env::var(k).ok()))
            .collect();
        let restore = || {
            for (k, v) in &saved {
                match v {
                    Some(val) => unsafe { std::env::set_var(k, val) },
                    None => unsafe { std::env::remove_var(k) },
                }
            }
        };

        // 1. ORCA_DAEMON_URL full override wins, trailing slash trimmed.
        unsafe {
            std::env::set_var("ORCA_DAEMON_URL", "http://example.test:9999/");
        }
        assert_eq!(local_daemon_url(), "http://example.test:9999");

        // Empty ORCA_DAEMON_URL is ignored → falls to port path.
        unsafe {
            std::env::set_var("ORCA_DAEMON_URL", "");
            std::env::set_var("ORCA_HTTP_PORT", "13579");
            std::env::remove_var("ORCA_HOME");
        }
        assert_eq!(local_http_port(), 13579);
        assert_eq!(local_daemon_url(), "http://127.0.0.1:13579");

        // Non-numeric port env + an ORCA_HOME without an http.port file →
        // falls back to the compile-time default.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let empty_home =
            std::env::temp_dir().join(format!("orca-cli-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&empty_home).unwrap();
        unsafe {
            std::env::remove_var("ORCA_DAEMON_URL");
            std::env::set_var("ORCA_HTTP_PORT", "not-a-port");
            std::env::set_var("ORCA_HOME", &empty_home);
        }
        assert_eq!(local_http_port(), contract::config::APP_REST_HTTP_PORT);

        std::fs::remove_dir_all(&empty_home).ok();
        restore();
    }

    // ── shared ctx helper for the async dispatch tests ──────────────────────

    fn test_ctx() -> std::sync::Arc<contract::ToolCtx> {
        let cfg = std::sync::Arc::new(contract::config::Config::load().unwrap());
        std::sync::Arc::new(contract::ToolCtx::new(cfg))
    }

    // ── dispatch_unit ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn dispatch_unit_returns_none_when_kind_not_in_kinds() {
        let cmd = Command::new("orca").subcommand(
            Command::new("vm")
                .subcommand_required(true)
                .subcommand(Command::new("create")),
        );
        let m = cmd.get_matches_from(["orca", "vm", "create"]);
        // routes do not include "vm.create" → fall through to the static tree.
        let out = dispatch_unit(&m, test_ctx(), &["lxc.create".to_string()]).await;
        assert!(out.is_none());
    }

    #[tokio::test]
    async fn dispatch_unit_returns_none_when_no_top_subcommand() {
        let m = Command::new("orca").get_matches_from(["orca"]);
        let out = dispatch_unit(&m, test_ctx(), &["vm.create".to_string()]).await;
        assert!(out.is_none());
    }

    #[tokio::test]
    async fn dispatch_unit_missing_op_falls_through() {
        let cmd = Command::new("orca").subcommand(Command::new("vm"));
        let m = cmd.get_matches_from(["orca", "vm"]);
        let out = dispatch_unit(&m, test_ctx(), &["vm.create".to_string()]).await;
        assert!(out.is_none());
    }

    #[tokio::test]
    async fn dispatch_unit_leaves_unrouted_leaves_of_a_routed_kind_to_the_static_tree() {
        let cmd = Command::new("orca").subcommand(
            Command::new("container")
                .subcommand(Command::new("update"))
                .subcommand(Command::new("start")),
        );
        let m = cmd.get_matches_from(["orca", "container", "update"]);
        let routes = ["container.start".to_string()];
        assert!(dispatch_unit(&m, test_ctx(), &routes).await.is_none());
    }

    #[tokio::test]
    async fn dispatch_unit_invalid_json_args_error_before_daemon() {
        // op present with a bad --json → build_unit_args fails before run_unit,
        // so no daemon round-trip is attempted.
        let cmd = Command::new("orca").subcommand(
            Command::new("vm")
                .subcommand_required(true)
                .subcommand(Command::new("create").arg(clap::Arg::new("json").long("json"))),
        );
        let m = cmd.get_matches_from(["orca", "vm", "create", "--json", "{not json"]);
        let out = dispatch_unit(&m, test_ctx(), &["vm.create".to_string()])
            .await
            .expect("kind matched → Some")
            .unwrap_err();
        assert!(out.to_string().contains("invalid --json"), "{out}");
    }

    // ── dispatch_diagnostics ────────────────────────────────────────────────

    #[tokio::test]
    async fn dispatch_diagnostics_returns_none_for_other_top() {
        let cmd = Command::new("orca").subcommand(
            Command::new("engine")
                .subcommand_required(true)
                .subcommand(Command::new("list")),
        );
        let m = cmd.get_matches_from(["orca", "engine", "list"]);
        assert!(dispatch_diagnostics(&m, test_ctx()).await.is_none());
    }

    #[tokio::test]
    async fn dispatch_diagnostics_missing_op_yields_usage_error() {
        let cmd = Command::new("orca").subcommand(Command::new("diagnostics"));
        let m = cmd.get_matches_from(["orca", "diagnostics"]);
        let out = dispatch_diagnostics(&m, test_ctx())
            .await
            .expect("top matched → Some")
            .unwrap_err();
        assert!(out.to_string().contains("usage: orca diagnostics"), "{out}");
    }

    #[tokio::test]
    async fn dispatch_diagnostics_unknown_op_errors() {
        let cmd = Command::new("orca").subcommand(
            Command::new("diagnostics")
                .subcommand_required(true)
                .subcommand(Command::new("bogus")),
        );
        let m = cmd.get_matches_from(["orca", "diagnostics", "bogus"]);
        let out = dispatch_diagnostics(&m, test_ctx())
            .await
            .expect("top matched → Some")
            .unwrap_err();
        assert!(
            out.to_string().contains("unknown diagnostics op: bogus"),
            "{out}"
        );
    }

    // ── dispatch_ups ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn dispatch_ups_returns_none_for_other_top() {
        let cmd = Command::new("orca").subcommand(
            Command::new("engine")
                .subcommand_required(true)
                .subcommand(Command::new("list")),
        );
        let m = cmd.get_matches_from(["orca", "engine", "list"]);
        assert!(dispatch_ups(&m, test_ctx()).await.is_none());
    }

    #[tokio::test]
    async fn dispatch_ups_missing_op_yields_usage_error() {
        let cmd = Command::new("orca").subcommand(Command::new("ups"));
        let m = cmd.get_matches_from(["orca", "ups"]);
        let out = dispatch_ups(&m, test_ctx())
            .await
            .expect("top matched → Some")
            .unwrap_err();
        assert!(out.to_string().contains("usage: orca ups"), "{out}");
    }

    #[tokio::test]
    async fn dispatch_ups_unknown_op_errors() {
        let cmd = Command::new("orca").subcommand(
            Command::new("ups")
                .subcommand_required(true)
                .subcommand(Command::new("bogus")),
        );
        let m = cmd.get_matches_from(["orca", "ups", "bogus"]);
        let out = dispatch_ups(&m, test_ctx())
            .await
            .expect("top matched → Some")
            .unwrap_err();
        assert!(out.to_string().contains("unknown ups op: bogus"), "{out}");
    }

    // ── dispatch_plugin_verb ────────────────────────────────────────────────

    #[tokio::test]
    async fn dispatch_plugin_verb_returns_none_when_domain_not_registered() {
        let cmd = Command::new("orca").subcommand(
            Command::new("agents")
                .subcommand_required(true)
                .subcommand(Command::new("install")),
        );
        let m = cmd.get_matches_from(["orca", "agents", "install"]);
        // domains list doesn't include "agents".
        let out = dispatch_plugin_verb(&m, test_ctx(), &["dockge".to_string()]).await;
        assert!(out.is_none());
    }

    #[tokio::test]
    async fn dispatch_plugin_verb_returns_none_when_no_top_subcommand() {
        let m = Command::new("orca").get_matches_from(["orca"]);
        let out = dispatch_plugin_verb(&m, test_ctx(), &["agents".to_string()]).await;
        assert!(out.is_none());
    }

    #[tokio::test]
    async fn dispatch_plugin_verb_invalid_json_args_error_before_daemon() {
        // matching domain + nested verb, but a bad --json aborts in
        // build_unit_args before any daemon round-trip.
        let cmd = Command::new("orca").subcommand(
            Command::new("agents")
                .subcommand_required(true)
                .subcommand(Command::new("install").arg(clap::Arg::new("json").long("json"))),
        );
        let m = cmd.get_matches_from(["orca", "agents", "install", "--json", "{bad"]);
        let out = dispatch_plugin_verb(&m, test_ctx(), &["agents".to_string()])
            .await
            .expect("domain matched → Some")
            .unwrap_err();
        assert!(out.to_string().contains("invalid --json"), "{out}");
    }

    // ── local_daemon_reachable ──────────────────────────────────────────────

    #[test]
    fn local_daemon_reachable_false_for_closed_port() {
        // Port 1 on loopback is not bound in test → the probe fails fast.
        with_env_lock(|| {
            let saved = std::env::var("ORCA_DAEMON_URL").ok();
            unsafe {
                std::env::set_var("ORCA_DAEMON_URL", "http://127.0.0.1:1");
            }
            assert!(!local_daemon_reachable());
            match saved {
                Some(v) => unsafe { std::env::set_var("ORCA_DAEMON_URL", v) },
                None => unsafe { std::env::remove_var("ORCA_DAEMON_URL") },
            }
        });
    }

    // ── plugin_verb_domains_from edge cases ─────────────────────────────────

    #[test]
    fn plugin_verb_domains_from_empty_is_empty() {
        assert!(plugin_verb_domains_from(&[]).is_empty());
    }

    #[test]
    fn plugin_verb_domains_from_preserves_first_seen_order_and_dedups() {
        let ops = vec![
            plugin_op("dockge", "up"),
            plugin_op("agents", "install"),
            plugin_op("dockge", "down"), // duplicate top → collapsed
        ];
        assert_eq!(
            plugin_verb_domains_from(&ops),
            vec!["dockge".to_string(), "agents".to_string()]
        );
    }

    // ── installed DaemonClient path: exec_local_daemon + post_daemon_raw ─────────
    //
    // A mock `DaemonClient` lets us drive the CLI→daemon round-trip without a live
    // daemon. `set_daemon_client` is a process-global `OnceLock` (first install
    // wins), so each test installs the same mock — later installs are harmless
    // no-ops and every test sees the one mock. `exec_local_daemon` and
    // `post_daemon_raw` reach the client directly (they don't gate on
    // reachability), so THOSE two are deterministic regardless of any live
    // daemon. `run_unit` is NOT: it gates on `local_daemon_reachable()` first,
    // so any test asserting its in-process fallback must pin ORCA_DAEMON_URL at
    // a closed port under `ENV_LOCK` (see `with_unreachable_daemon`) — otherwise
    // a real dev daemon on the default port makes reachability true and the mock
    // answers `Ok` where the test expected an error.

    struct MockDaemon;
    impl DaemonClient for MockDaemon {
        #[allow(clippy::disallowed_types)]
        fn post_tool<'a>(
            &'a self,
            name: &'a str,
            args: serde_json::Value,
            _correlation_id: Option<String>,
        ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>> {
            Box::pin(async move {
                if name == "example.echo" {
                    // Echo-double so the caller can assert the payload flowed both
                    // ways through serialize → post → deserialize.
                    let x = args["x"].as_u64().unwrap_or(0);
                    Ok(serde_json::json!({ "y": x * 2 }))
                } else {
                    // A shape that cannot decode into the caller's Output type,
                    // to exercise the decode-error branch.
                    Ok(serde_json::json!({ "unexpected": true }))
                }
            })
        }

        #[allow(clippy::disallowed_types)]
        fn get_json<'a>(
            &'a self,
            _path: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>> {
            Box::pin(async move { anyhow::bail!("mock get_json is unused") })
        }
    }

    #[tokio::test]
    async fn exec_local_daemon_round_trips_typed_args_and_output() {
        use contract::OrcaToolDef;
        use schemars::JsonSchema;
        use serde::{Deserialize, Serialize};

        #[derive(Serialize, Deserialize, JsonSchema)]
        struct Args {
            x: u32,
        }
        #[derive(Serialize, Deserialize, JsonSchema, PartialEq, Debug)]
        struct Out {
            y: u32,
        }
        struct EchoTool;
        impl OrcaToolDef for EchoTool {
            type Args = Args;
            type Output = Out;
            const NAME: &'static str = "example.echo";
            const DESCRIPTION: &'static str = "echo";
        }

        set_daemon_client(Box::new(MockDaemon));
        let out = exec_local_daemon::<EchoTool>(Args { x: 21 }, &test_ctx())
            .await
            .expect("mock round-trip must succeed");
        assert_eq!(out, Out { y: 42 });
    }

    #[tokio::test]
    async fn exec_local_daemon_errors_when_output_shape_mismatches() {
        use contract::OrcaToolDef;
        use schemars::JsonSchema;
        use serde::{Deserialize, Serialize};

        #[derive(Serialize, Deserialize, JsonSchema)]
        struct Args {
            x: u32,
        }
        #[derive(Serialize, Deserialize, JsonSchema, Debug)]
        struct Out {
            y: u32,
        }
        struct OtherTool;
        impl OrcaToolDef for OtherTool {
            type Args = Args;
            type Output = Out;
            // NAME != "example.echo" → the mock returns an undecodable shape.
            const NAME: &'static str = "other.mismatch";
            const DESCRIPTION: &'static str = "mismatch";
        }

        set_daemon_client(Box::new(MockDaemon));
        let err = exec_local_daemon::<OtherTool>(Args { x: 1 }, &test_ctx())
            .await
            .expect_err("undecodable output must error");
        assert!(
            err.to_string().contains("decode other.mismatch output"),
            "error must name the failing decode: {err}"
        );
    }

    #[tokio::test]
    async fn a_sign_in_required_call_signs_in_and_retries_once() {
        use contract::container_lifecycle::{LifecycleOp, Principal, authorize};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let signed_in = AtomicBool::new(false);
        let attempts = AtomicUsize::new(0);
        let attempt = || async {
            attempts.fetch_add(1, Ordering::SeqCst);
            if signed_in.load(Ordering::SeqCst) {
                Ok("stopped")
            } else {
                Err(
                    authorize(&LifecycleOp::Stop, &Principal::Unknown, "docker", "web")
                        .unwrap_err()
                        .into(),
                )
            }
        };
        let out = retry_after_sign_in(attempt, true, || async {
            signed_in.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
        .expect("retried after sign-in");
        assert_eq!(out, "stopped");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        let forbidden = retry_after_sign_in(
            || async { Err::<(), _>(anyhow::Error::from(contract::OrcaError::forbidden("no"))) },
            true,
            || async { panic!("a signed-in refusal never prompts a sign-in") },
        )
        .await;
        assert!(forbidden.is_err());
    }

    #[tokio::test]
    async fn without_a_terminal_the_sign_in_error_returns_at_once() {
        use contract::container_lifecycle::{LifecycleOp, Principal, authorize};
        let err = retry_after_sign_in(
            || async {
                Err::<(), _>(
                    authorize(&LifecycleOp::Stop, &Principal::Unknown, "docker", "web")
                        .unwrap_err()
                        .into(),
                )
            },
            false,
            || async { panic!("no terminal: never prompt or open a browser") },
        )
        .await
        .unwrap_err();
        assert!(contract::container_lifecycle::is_sign_in_required(&err));
        let oe = err.downcast_ref::<contract::OrcaError>().expect("typed");
        assert!(oe.remediation.is_some(), "the remediation rides the error");
    }

    #[tokio::test]
    async fn a_remote_sign_in_error_never_prompts_a_local_sign_in() {
        // The mesh relays a peer's 401 as Forbidden, keeping its code.
        let relayed = || {
            anyhow::Error::new(contract::PeerAnswered {
                peer_id: Some("mid-freyr".into()),
                addr: "freyr".into(),
            })
            .context(
                contract::OrcaError::forbidden("sign in required")
                    .with_code(contract::container_lifecycle::SIGN_IN_CODE),
            )
        };
        assert!(!contract::container_lifecycle::is_sign_in_required(
            &relayed()
        ));
        retry_after_sign_in(
            || async { Err::<(), _>(relayed()) },
            true,
            || async { panic!("a remote system's sign-in error is not this terminal's") },
        )
        .await
        .unwrap_err();
    }

    #[test]
    fn the_in_process_path_never_prompts_a_sign_in() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        let calls = crate::unit_surface::tests::every_verb("cli-inproc", "ctl_inproc", false);
        let err = with_unreachable_daemon(|| async {
            let ctx = ToolCtx::new(Arc::new(contract::config::Config::load().unwrap()));
            run_unit("ctl_inproc.delete", serde_json::json!({ "id": "w1" }), &ctx)
                .await
                .unwrap_err()
        });
        assert!(
            contract::container_lifecycle::is_sign_in_required(&err),
            "the refusal returns as is, with no login attempted: {err}"
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(contract::unit::deregister_provider("cli-inproc"));
    }

    #[tokio::test]
    async fn post_daemon_raw_forwards_through_installed_client() {
        set_daemon_client(Box::new(MockDaemon));
        let out = post_daemon_raw("example.echo", &serde_json::json!({ "x": 5 }), &test_ctx())
            .await
            .expect("mock post must succeed");
        // The dynamic (unit-op) path returns the raw daemon Value verbatim.
        assert_eq!(out["y"], serde_json::json!(10));
    }

    // ── daemon-unreachable dispatch paths (env-scoped) ───────────────────────
    //
    // These force `local_daemon_reachable()` false by pointing ORCA_DAEMON_URL
    // at a closed loopback port, so the dispatchers take the in-process
    // fallback (`run_diag` → `diagnostics_dispatch`, `is_dynamic_domain` →
    // empty catalogs). nextest runs each test in its own process; under a plain
    // `cargo test` they share one process, so the override must be both
    // serialized (ENV_LOCK) and restored — hence the sync `block_on` helpers
    // below rather than a `#[tokio::test]` + RAII guard, which raced.

    /// Run `body`'s future with `ORCA_DAEMON_URL` pointed at a closed loopback
    /// port, serialized behind the crate-wide `ENV_LOCK` and restored after.
    /// Deliberately SYNCHRONOUS: it holds the lock across a `block_on` of the
    /// whole body, so the env override can't be clobbered by a concurrent test
    /// mid-`await` — and the guard is never held across an `.await` inside an
    /// `async fn` (which `clippy::await_holding_lock` rejects).
    fn with_unreachable_daemon<F, Fut>(body: F) -> Fut::Output
    where
        F: FnOnce() -> Fut,
        Fut: Future,
    {
        with_daemon_url("http://127.0.0.1:1".to_string(), body)
    }

    /// Same serialization as `with_unreachable_daemon`, for an arbitrary URL.
    fn with_daemon_url<F, Fut>(url: String, body: F) -> Fut::Output
    where
        F: FnOnce() -> Fut,
        Fut: Future,
    {
        with_env_lock(|| {
            let saved = std::env::var("ORCA_DAEMON_URL").ok();
            // SAFETY: serialized behind ENV_LOCK and restored below.
            unsafe { std::env::set_var("ORCA_DAEMON_URL", url) };
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let out = rt.block_on(body());
            match saved {
                Some(v) => unsafe { std::env::set_var("ORCA_DAEMON_URL", v) },
                None => unsafe { std::env::remove_var("ORCA_DAEMON_URL") },
            }
            out
        })
    }

    /// Take the crate-wide env lock for `body`. Poison is ignored so one failing
    /// test can't cascade into failures in every other env-touching test.
    fn with_env_lock<T>(body: impl FnOnce() -> T) -> T {
        let _guard = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        body()
    }

    fn ups_root() -> Command {
        Command::new("orca").subcommand(
            Command::new("ups")
                .subcommand_required(true)
                .subcommand(
                    Command::new("state")
                        .arg(clap::Arg::new("provider").long("provider"))
                        .arg(clap::Arg::new("id").long("id")),
                )
                .subcommand(
                    Command::new("config")
                        .arg(clap::Arg::new("provider").long("provider"))
                        .arg(clap::Arg::new("id").long("id")),
                )
                .subcommand(
                    Command::new("configure")
                        .arg(clap::Arg::new("provider").long("provider"))
                        .arg(clap::Arg::new("config").long("config")),
                ),
        )
    }

    #[test]
    fn dispatch_ups_state_routes_provider_id_to_ups_state_op() {
        // provider + id are lifted into the payload and the op resolves to
        // `ups.state`; with no daemon, the in-process diagnostics dispatch
        // doesn't own that name → a clear "unknown op" error.
        let m = ups_root().get_matches_from([
            "orca",
            "ups",
            "state",
            "--provider",
            "nut",
            "--id",
            "ups0",
        ]);
        let err = with_unreachable_daemon(|| dispatch_ups(&m, test_ctx()))
            .expect("top matched → Some")
            .unwrap_err();
        assert!(err.to_string().contains("unknown op: ups.state"), "{err}");
    }

    #[test]
    fn dispatch_ups_config_routes_to_ups_config_op() {
        let m = ups_root().get_matches_from(["orca", "ups", "config", "--provider", "nut"]);
        let err = with_unreachable_daemon(|| dispatch_ups(&m, test_ctx()))
            .expect("Some")
            .unwrap_err();
        assert!(err.to_string().contains("unknown op: ups.config"), "{err}");
    }

    #[test]
    fn dispatch_ups_configure_parses_config_json_and_routes() {
        // A valid JSON --config is parsed into an object payload; the op name
        // resolves to `ups.configure`.
        let m = ups_root().get_matches_from([
            "orca",
            "ups",
            "configure",
            "--provider",
            "nut",
            "--config",
            r#"{"host":"h"}"#,
        ]);
        let err = with_unreachable_daemon(|| dispatch_ups(&m, test_ctx()))
            .expect("Some")
            .unwrap_err();
        assert!(
            err.to_string().contains("unknown op: ups.configure"),
            "{err}"
        );
    }

    #[test]
    fn dispatch_ups_configure_non_json_config_falls_back_to_string() {
        // A non-JSON --config still routes (stored as a string scalar).
        let m =
            ups_root().get_matches_from(["orca", "ups", "configure", "--config", "plain-string"]);
        let err = with_unreachable_daemon(|| dispatch_ups(&m, test_ctx()))
            .expect("Some")
            .unwrap_err();
        assert!(
            err.to_string().contains("unknown op: ups.configure"),
            "{err}"
        );
    }

    #[test]
    fn dispatch_diagnostics_diagnose_runs_in_process_with_provider_filter() {
        // The `diagnose` branch lifts --provider into the payload and runs the
        // in-process diagnostics dispatch. Filtering on a provider that isn't
        // registered yields no findings and a successful run.
        let cmd = Command::new("orca").subcommand(
            Command::new("diagnostics")
                .subcommand_required(true)
                .subcommand(
                    Command::new("diagnose").arg(clap::Arg::new("provider").long("provider")),
                ),
        );
        let m = cmd.get_matches_from([
            "orca",
            "diagnostics",
            "diagnose",
            "--provider",
            "no-such-provider",
        ]);
        with_unreachable_daemon(|| dispatch_diagnostics(&m, test_ctx()))
            .expect("top matched → Some")
            .expect("diagnose with no matching provider succeeds with empty findings");
    }

    #[test]
    fn dispatch_diagnostics_repair_extracts_provider_and_repair_id() {
        // The `repair` branch lifts both --provider and --repair-id into the
        // payload; an unknown provider surfaces the contract-layer error,
        // proving the args reached `diagnostics::repair`.
        let cmd = Command::new("orca").subcommand(
            Command::new("diagnostics")
                .subcommand_required(true)
                .subcommand(
                    Command::new("repair")
                        .arg(clap::Arg::new("provider").long("provider"))
                        .arg(clap::Arg::new("repair_id").long("repair-id")),
                ),
        );
        let m = cmd.get_matches_from([
            "orca",
            "diagnostics",
            "repair",
            "--provider",
            "no-such-provider",
            "--repair-id",
            "r1",
        ]);
        let err = with_unreachable_daemon(|| dispatch_diagnostics(&m, test_ctx()))
            .expect("Some")
            .unwrap_err();
        // Authorization runs before the provider is resolved, so an unsigned
        // caller learns nothing about which providers exist.
        assert!(
            err.to_string()
                .contains("diagnostics.repair: sign in required"),
            "{err}"
        );
        assert!(!err.to_string().contains("no-such-provider"), "{err}");
    }

    struct RecordingExec(std::sync::Mutex<Vec<(String, String)>>);
    #[async_trait::async_trait]
    impl contract::RemoteExec for RecordingExec {
        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            _args: serde_json::Value,
            _caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            self.0
                .lock()
                .unwrap()
                .push((peer.to_string(), tool.to_string()));
            Ok(serde_json::json!({}))
        }
    }

    fn peer_ctx() -> (Arc<RecordingExec>, Arc<ToolCtx>) {
        let rec = Arc::new(RecordingExec(std::sync::Mutex::new(Vec::new())));
        let mut ctx = ToolCtx::new(Arc::new(contract::config::Config::load().unwrap()));
        let svc: Arc<dyn contract::RemoteExec> = rec.clone();
        ctx.register_service(svc);
        (rec, Arc::new(ctx))
    }

    fn with_peer_flag(cmd: Command) -> Command {
        cmd.arg(clap::Arg::new(PEER_FLAG).long("peer").global(true))
    }

    #[test]
    fn dispatch_diagnostics_repair_with_peer_routes_remote() {
        let cmd = with_peer_flag(
            Command::new("orca").subcommand(
                Command::new("diagnostics")
                    .subcommand_required(true)
                    .subcommand(
                        Command::new("repair")
                            .arg(clap::Arg::new("provider").long("provider"))
                            .arg(clap::Arg::new("repair_id").long("repair-id")),
                    ),
            ),
        );
        let m = cmd.get_matches_from([
            "orca",
            "diagnostics",
            "repair",
            "--provider",
            "p",
            "--repair-id",
            "r1",
            "--peer",
            "host-x",
        ]);
        let (rec, ctx) = peer_ctx();
        with_unreachable_daemon(|| dispatch_diagnostics(&m, ctx))
            .expect("Some")
            .unwrap();
        assert_eq!(
            *rec.0.lock().unwrap(),
            vec![("host-x".to_string(), "diagnostics.repair".to_string())]
        );
    }

    #[test]
    fn dispatch_ups_state_with_peer_routes_remote() {
        let m = with_peer_flag(ups_root())
            .get_matches_from(["orca", "ups", "state", "--peer", "host-y"]);
        let (rec, ctx) = peer_ctx();
        with_unreachable_daemon(|| dispatch_ups(&m, ctx))
            .expect("Some")
            .unwrap();
        assert_eq!(
            *rec.0.lock().unwrap(),
            vec![("host-y".to_string(), "ups.state".to_string())]
        );
    }

    // ── dynamic-domain / live-catalog fallbacks when daemon unreachable ──────

    #[test]
    fn is_dynamic_domain_false_when_daemon_unreachable() {
        // With no reachable daemon there are no live plugin verbs and the unit
        // kinds come only from the in-process catalog, so an arbitrary name is
        // never a dynamic domain.
        assert!(!with_unreachable_daemon(|| is_dynamic_domain(
            "definitely-not-a-live-domain-xyz"
        )));
    }

    #[test]
    fn fetch_plugin_verb_ops_empty_when_daemon_unreachable() {
        assert!(with_unreachable_daemon(fetch_plugin_verb_ops).is_empty());
    }

    // A uniquely-named provider exposing a uniquely-named kind, so asserting on
    // the in-process catalog is containment-based: the provider registry is
    // process-global and other tests register/deregister into it concurrently,
    // so comparing catalog SIZES across two reads is inherently racy.
    struct CatalogProbe;
    impl contract::unit::UnitProvider for CatalogProbe {
        fn name(&self) -> &str {
            "cli-fetch-unit-ops-probe"
        }
        fn declarations(&self) -> Vec<contract::unit::KindDeclaration> {
            vec![contract::unit::KindDeclaration {
                kind: "zzz_fetchprobe".into(),
                verbs: vec![contract::unit::VerbDecl::list()],
                backup_spec: None,
                data_kind: false,
            }]
        }
        fn units(&self) -> contract::BoxFuture<'_, Result<Vec<contract::unit::UnitDescriptor>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn invoke(
            &self,
            _args: contract::unit::VerbArgs,
            _principal: &contract::container_lifecycle::Principal,
        ) -> contract::BoxFuture<'_, Result<contract::unit::VerbOutcome>> {
            Box::pin(async { anyhow::bail!("probe provider is never invoked") })
        }
    }

    #[test]
    fn fetch_unit_ops_falls_back_to_in_process_catalog_when_unreachable() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        // Unreachable daemon → the in-process unit catalog is returned, so this
        // provider's op must appear without any daemon round-trip.
        contract::unit::register_provider(std::sync::Arc::new(CatalogProbe));
        let fetched = with_unreachable_daemon(fetch_unit_ops);
        let names: Vec<&str> = fetched.iter().map(|o| o.name.as_str()).collect();
        let found = names.contains(&"zzz_fetchprobe.list");
        let listed = names.join(", ");
        assert!(contract::unit::deregister_provider(
            "cli-fetch-unit-ops-probe"
        ));
        assert!(found, "in-process catalog op missing from [{listed}]");
    }

    // ── plugin_verb_cli_commands_from: leaf accepts --json and key=value ─────

    #[test]
    fn plugin_verb_leaf_accepts_json_and_pairs_args() {
        let ops = vec![plugin_op("dockge", "deploy")];
        let cmds = plugin_verb_cli_commands_from(ops);
        let mut root = Command::new("orca");
        for c in cmds {
            root = root.subcommand(c);
        }
        // The leaf's --json flag and trailing key=value pairs both parse and
        // feed build_unit_args to the same object.
        let m = root
            .clone()
            .get_matches_from(["orca", "dockge", "deploy", "--json", r#"{"a":1}"#]);
        let (_d, _v, leaf) = walk_to_verb(&m).unwrap();
        assert_eq!(build_unit_args(leaf).unwrap()["a"], serde_json::json!(1));

        let m2 = root.get_matches_from(["orca", "dockge", "deploy", "k=2"]);
        let (_d2, _v2, leaf2) = walk_to_verb(&m2).unwrap();
        assert_eq!(build_unit_args(leaf2).unwrap()["k"], serde_json::json!(2));
    }

    #[test]
    fn plugin_verb_args_dry_run_fails_closed_on_non_object_body() {
        let mut gated = plugin_op("garage", "update");
        gated.execute_gated = true;
        let mut root = Command::new("orca");
        for c in plugin_verb_cli_commands_from(vec![gated]) {
            root = root.subcommand(c);
        }
        let run = |json: &str| {
            let m = root.clone().get_matches_from([
                "orca",
                "garage",
                "update",
                "--dry-run",
                "--json",
                json,
            ]);
            let (_d, _v, leaf) = walk_to_verb(&m).unwrap();
            plugin_verb_args(leaf)
        };
        assert!(run("null").is_err());
        assert!(run("[]").is_err());
        assert_eq!(run("{}").unwrap()["dryRun"], true);
        assert_eq!(run(r#"{"dryRun":false}"#).unwrap()["dryRun"], true);
    }

    #[test]
    fn plugin_verb_leaf_dry_run_flag_only_when_gated() {
        let mut gated = plugin_op("garage", "update");
        gated.execute_gated = true;
        let ungated = plugin_op("garage", "list");
        let mut root = Command::new("orca");
        for c in plugin_verb_cli_commands_from(vec![gated, ungated]) {
            root = root.subcommand(c);
        }
        let m = root
            .clone()
            .get_matches_from(["orca", "garage", "update", "--dry-run"]);
        let (_d, _v, leaf) = walk_to_verb(&m).unwrap();
        assert!(leaf.get_flag(contract::plan::DRY_RUN_FIELD));
        assert_eq!(plugin_verb_args(leaf).unwrap()["dryRun"], true);
        let m = root.clone().get_matches_from(["orca", "garage", "update"]);
        let (_d, _v, leaf) = walk_to_verb(&m).unwrap();
        assert!(!leaf.get_flag(contract::plan::DRY_RUN_FIELD));
        assert!(plugin_verb_args(leaf).unwrap().get("dryRun").is_none());
        assert!(
            root.try_get_matches_from(["orca", "garage", "list", "--dry-run"])
                .is_err()
        );
    }

    // ── run_unit: reachable-daemon vs in-process fallback ───────────────────
    //
    // A bound-but-unaccepted loopback listener makes `local_daemon_reachable()`
    // succeed (the connect completes against the accept queue), so `run_unit`
    // takes the `post_daemon_raw` branch through the installed mock client. This
    // is the unit-op counterpart to the `exec_local_daemon` mock tests.

    // A unit-op leaf carries the same generic `--json` / `key=value` args that
    // the live surface builds, so `build_unit_args` can query them.
    fn unit_op_leaf(name: &'static str) -> Command {
        Command::new(name)
            .arg(clap::Arg::new("json").long("json"))
            .arg(clap::Arg::new("pairs").num_args(0..))
    }

    /// Point `ORCA_DAEMON_URL` at a bound-but-unaccepted loopback listener for
    /// the duration of `body`, under the same `ENV_LOCK` serialization.
    fn with_reachable_daemon<F, Fut>(body: F) -> Fut::Output
    where
        F: FnOnce() -> Fut,
        Fut: Future,
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let out = with_daemon_url(format!("http://127.0.0.1:{port}"), body);
        drop(listener);
        out
    }

    #[test]
    fn dispatch_unit_routes_through_reachable_daemon_client() {
        // kind matches + op present + daemon reachable → run_unit posts the
        // built args through the mock client and prints its response (Ok).
        let cmd = Command::new("orca").subcommand(
            Command::new("vm")
                .subcommand_required(true)
                .subcommand(unit_op_leaf("create")),
        );
        let m = cmd.get_matches_from(["orca", "vm", "create"]);
        set_daemon_client(Box::new(MockDaemon));
        let kinds = ["vm.create".to_string()];
        with_reachable_daemon(|| dispatch_unit(&m, test_ctx(), &kinds))
            .expect("kind matched → Some")
            .expect("reachable mock daemon round-trip succeeds");
    }

    #[test]
    fn dispatch_unit_unknown_op_falls_back_to_in_process_error() {
        // kind matches but the daemon is unreachable and the in-process unit
        // catalog owns no such op → `run_unit` surfaces "unknown unit op".
        let cmd = Command::new("orca").subcommand(
            Command::new("zzznotreal")
                .subcommand_required(true)
                .subcommand(unit_op_leaf("create")),
        );
        let m = cmd.get_matches_from(["orca", "zzznotreal", "create"]);
        let kinds = ["zzznotreal.create".to_string()];
        let err = with_unreachable_daemon(|| dispatch_unit(&m, test_ctx(), &kinds))
            .expect("kind matched → Some")
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("unknown unit op: zzznotreal.create"),
            "{err}"
        );
    }

    #[test]
    fn dispatch_plugin_verb_routes_to_run_unit_and_falls_back_when_unreachable() {
        // A matching plugin domain with a nested verb walks to the dotted NAME
        // and reaches `run_unit`; unreachable daemon → in-process "unknown unit
        // op" for a name no local surface owns. Exercises the full
        // dispatch_plugin_verb → run_unit path (beyond the invalid-json guard).
        let cmd = Command::new("orca").subcommand(
            Command::new("zzzplugin")
                .subcommand_required(true)
                .subcommand(unit_op_leaf("go")),
        );
        let m = cmd.get_matches_from(["orca", "zzzplugin", "go"]);
        let domains = ["zzzplugin".to_string()];
        let err = with_unreachable_daemon(|| dispatch_plugin_verb(&m, test_ctx(), &domains))
            .expect("domain matched → Some")
            .unwrap_err();
        assert!(
            err.to_string().contains("unknown unit op: zzzplugin.go"),
            "{err}"
        );
    }

    // ── #608 live progress ─────────────────────────────────────────────────

    #[test]
    fn progress_reports_each_host_exactly_once_as_the_record_grows() {
        // The record is rewritten in full after every host, so the tail must
        // emit only the delta — otherwise a 10-host roll reprints host 1 ten
        // times and the narration is unreadable.
        let mut seen = ProgressSeen::default();
        let first = serde_json::json!({
            "notes": ["run record: /tmp/x.json"],
            "systems": [{"host": "a", "applied": "0.2.1", "status": "updated"}],
        });
        emit_new_progress(&first, &mut seen);
        assert_eq!(seen.systems, 1);
        assert_eq!(seen.notes, 1);

        let grown = serde_json::json!({
            "notes": ["run record: /tmp/x.json", "a: healthy on 0.2.1"],
            "systems": [
                {"host": "a", "applied": "0.2.1", "status": "updated"},
                {"host": "b", "status": "failed", "reason": "No route to host"},
            ],
        });
        emit_new_progress(&grown, &mut seen);
        assert_eq!(seen.systems, 2);
        assert_eq!(seen.notes, 2);

        // Re-reading an unchanged record emits nothing new.
        emit_new_progress(&grown, &mut seen);
        assert_eq!(seen.systems, 2);
        assert_eq!(seen.notes, 2);
    }

    #[test]
    fn progress_narrates_each_row_from_its_status_and_reason() {
        let cases = [
            (
                serde_json::json!({"host": "a", "status": "updated", "applied": "0.2.1"}),
                "a: applied 0.2.1",
            ),
            (
                serde_json::json!({"host": "b", "status": "failed", "reason": "No route to host",
                    "current": "0.2.0"}),
                "b: FAILED No route to host",
            ),
            (
                serde_json::json!({"host": "c", "status": "blocked",
                    "reason": "no github_token and no trusted peer", "current": "0.2.0"}),
                "c: BLOCKED no github_token and no trusted peer",
            ),
            (
                serde_json::json!({"host": "d", "status": "unknown",
                    "reason": "host reported no channel-latest version to compare against"}),
                "d: unknown (host reported no channel-latest version to compare against)",
            ),
            (
                serde_json::json!({"host": "e", "status": "up_to_date", "current": "0.2.1"}),
                "e: on 0.2.1",
            ),
            (
                serde_json::json!({"host": "f", "current": "0.2.0", "error": "boom"}),
                "f: unknown",
            ),
        ];
        for (row, want) in cases {
            assert_eq!(system_progress_line(&row), want);
        }
    }

    #[test]
    fn progress_tolerates_a_record_missing_the_arrays_entirely() {
        // The first flush happens before any host has run, and a half-written
        // record can parse with fields absent. Neither may panic.
        let mut seen = ProgressSeen::default();
        emit_new_progress(&serde_json::json!({}), &mut seen);
        assert_eq!(seen.systems, 0);
        assert_eq!(seen.notes, 0);
    }

    #[test]
    fn a_shrinking_record_never_rewinds_the_cursor() {
        // Defensive: if the newest-record scan ever crossed to a different
        // file mid-roll, a smaller array must not replay rows as "new".
        let mut seen = ProgressSeen {
            systems: 5,
            notes: 5,
        };
        emit_new_progress(
            &serde_json::json!({"systems": [{"host": "a"}], "notes": ["x"]}),
            &mut seen,
        );
        assert_eq!(seen.systems, 5);
        assert_eq!(seen.notes, 5);
    }
}
