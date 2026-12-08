//! Out-of-process plugin supervisor — the counterpart to `plugin_toolkit::serve`
//! on the plugin side.
//!
//! The supervisor **spawns the plugin as a child process** (crash-isolated,
//! libc/ABI-independent) and talks to it over a Unix-domain socket using the
//! [`plugin_proto`] wire protocol:
//!
//! 1. bind a per-plugin UDS, hand its path to the child via `ORCA_PLUGIN_SOCKET`,
//!    spawn the executable, and `accept()` its connection;
//! 2. read the child's [`Hello`](Frame::Hello) (identity + tool/backend/schema
//!    surface), reply [`Welcome`](Frame::Welcome) advertising the daemon's
//!    [capabilities](crate::capability::CAPABILITIES) — or refuse on a
//!    wire-protocol major mismatch;
//! 3. [`invoke`](PluginProcess::invoke) a tool as a synchronous round-trip:
//!    write [`Invoke`](Frame::Invoke), then pump the socket — servicing the
//!    plugin's [`Cap`](Frame::Cap) requests through
//!    [`capability::handle_cap`](crate::capability::handle_cap) and forwarding
//!    [`Log`](Frame::Log) lines — until the matching [`Result`](Frame::Result).
//!
//! ## Serial contract
//!
//! Exactly one `Invoke` is in flight per plugin at a time (a `Mutex` around the
//! stream enforces it), so the mid-invoke exchange is a simple synchronous loop:
//! the only frames expected while a tool runs are that tool's `Cap` requests and
//! `Log` lines. This matches the plugin-side contract in `plugin_proto::session`
//! — no per-plugin read multiplexing.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use plugin_proto::{
    ApiSurfaceRef, Frame, HEARTBEAT_MSG, PROTOCOL_VERSION, ProtoError, ToolDef,
    protocol_compatible, read_frame, write_frame,
};
use serde_json::Value;

use crate::capability::{self, CAPABILITIES};

/// Env var naming the UDS path a plugin connects back on. Mirrors
/// `plugin_toolkit::serve::SOCKET_ENV`.
pub const SOCKET_ENV: &str = "ORCA_PLUGIN_SOCKET";

/// Env var naming the orca binary that launched the plugin. Lets toolkit helpers
/// invoke a privileged admin round-trip (`sudo -n <orca> admin …`) without the
/// plugin guessing the daemon's path. Mirrors `plugin_toolkit::process::ORCA_BIN_ENV`.
pub const ORCA_BIN_ENV: &str = "ORCA_BIN";

/// Daemon env vars a plugin inherits; everything else (API keys, tokens, OAuth
/// secrets) is withheld. Process basics, locale, proxy/CA trust, log filters,
/// and the per-plugin config knobs plugins read (`ORCA_OP_BIN` for onepassword,
/// `DOCKER_*` for docker, `NUT_UPSD_HOST` for nut, …). `LC_*` is matched by
/// prefix in [`inherited_env`].
const INHERITED_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "USER",
    "LOGNAME",
    "LANG",
    "TZ",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "ORCA_LOG",
    "RUST_LOG",
    "RUST_BACKTRACE",
    "ORCA_HOME",
    "ORCA_DB_PATH",
    "ORCA_OP_BIN",
    "ORCA_RCLONE_BIN",
    "ORCA_PBS_IMAGE",
    "ORCA_PBS_VOLUME_ROOT",
    "ORCA_DOCKER_BACKUP_ROOTS",
    "ORCA_DOCKER_MANAGED_ROOTS",
    "ORCA_GITEA_RUNNER_RELEASE_SOURCE",
    "ORCA_GITEA_RUNNER_RELEASE_HOSTS",
    "ORCA_GITEA_RUNNER_PLAINTEXT_ORIGINS",
    "ORCA_UNRAID_ICON_HOSTS",
    "DOCKER_CONFIG",
    "DOCKER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_TLS_VERIFY",
    "DOCKER_CERT_PATH",
    "NUT_UPSD_HOST",
];

/// Filter `vars` down to the [`INHERITED_ENV`] allowlist plus `LC_*`.
fn inherited_env(
    vars: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    vars.into_iter()
        .filter(|(k, _)| {
            k.to_str()
                .is_some_and(|k| INHERITED_ENV.contains(&k) || k.starts_with("LC_"))
        })
        .collect()
}

/// The plugin surface learned from the handshake `Hello`.
#[derive(Debug, Clone)]
pub struct Handshake {
    pub software: String,
    pub semver: String,
    pub manifest: Vec<ToolDef>,
    pub backends: Vec<Value>,
    /// Declared SQL schema, verbatim (applied by the caller that owns the db).
    pub schema: Value,
    pub api_surfaces: Vec<ApiSurfaceRef>,
}

/// Read the child's `Hello`, reply `Welcome` (advertising `capabilities`), and
/// return the declared surface. Refuses on a wire-protocol major mismatch.
pub fn handshake<S: Read + Write>(stream: &mut S, capabilities: &[&str]) -> Result<Handshake> {
    let hello = read_frame(stream)
        .context("reading plugin Hello")?
        .ok_or_else(|| {
            crate::HandshakeReason::CrashedOnStart
                .tag(anyhow!("plugin closed the socket before Hello"))
        })?;
    let Frame::Hello {
        protocol,
        plugin,
        version,
        manifest,
        backends,
        schema,
        api_surfaces,
        inventory_count,
    } = hello
    else {
        return Err(crate::HandshakeReason::ProtocolMismatch
            .tag(anyhow!("first plugin frame was not Hello")));
    };
    if !protocol_compatible(&protocol, PROTOCOL_VERSION) {
        return Err(crate::HandshakeReason::ProtocolMismatch.tag(anyhow!(
            "plugin '{plugin}' speaks protocol {protocol}, daemon speaks {PROTOCOL_VERSION} (incompatible major)"
        )));
    }
    if let Some(linked) = inventory_count
        && linked != manifest.len()
    {
        bail!(
            "plugin '{plugin}' links {linked} tools but advertises {}; refusing to load",
            manifest.len()
        );
    }
    write_frame(
        stream,
        &Frame::Welcome {
            protocol: PROTOCOL_VERSION.to_string(),
            capabilities: capabilities.iter().map(|c| c.to_string()).collect(),
        },
    )
    .context("sending Welcome")?;
    Ok(Handshake {
        software: plugin,
        semver: version,
        manifest,
        backends,
        schema,
        api_surfaces,
    })
}

/// A tool's own error, delivered in a well-formed `Result` frame — the
/// session is still in sync, unlike an I/O or protocol failure.
/// Carries the plugin's structured `OrcaError` as its source, when it sent one.
#[derive(Debug)]
pub(crate) struct ToolFailed {
    pub(crate) message: String,
    pub(crate) kind: Option<contract::ErrorKind>,
    pub(crate) error: Option<contract::OrcaError>,
}

impl std::fmt::Display for ToolFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ToolFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.as_ref().map(|e| e as _)
    }
}

/// Drive one tool invocation to completion over `stream`. Writes `Invoke{id}`,
/// then services `Cap`/`Log` frames until the `Result` with the matching `id`.
/// A `Cap` is executed via [`capability::handle_cap`] and answered with a
/// `CapResult`; a tool error becomes an `Err`.
pub fn invoke_on<S: Read + Write>(
    stream: &mut S,
    id: u64,
    tool: &str,
    args: Value,
    inv: Option<&spec::surfaces::Invocation>,
    principal: &str,
) -> Result<Value> {
    write_frame(
        stream,
        &Frame::Invoke {
            id,
            tool: tool.to_string(),
            args,
            caller: inv
                .filter(|i| !i.is_system())
                .map(|i| crate::wire_caller(i.caller())),
            call_chain: inv.map(|i| i.call_chain().to_vec()).unwrap_or_default(),
            system: inv.is_some_and(|i| i.is_system()),
        },
    )
    .with_context(|| format!("sending Invoke for '{tool}'"))?;

    let mut audit_frames = 0usize;
    loop {
        let frame = read_frame(stream)
            .with_context(|| format!("awaiting Result for '{tool}'"))?
            .ok_or_else(|| anyhow!("plugin closed the socket during '{tool}'"))?;
        match frame {
            Frame::Result {
                id: rid,
                ok,
                value,
                error,
                error_kind,
            } if rid == id => {
                return if ok {
                    Ok(value)
                } else {
                    Err(ToolFailed {
                        message: error.unwrap_or_else(|| "unknown error".into()),
                        kind: error_kind
                            .and_then(|k| serde_json::from_value(Value::String(k)).ok()),
                        error: serde_json::from_value(value).ok(),
                    }
                    .into())
                };
            }
            Frame::Cap {
                invoke: Some(other),
                cap,
                ..
            } if other != id => {
                bail!("capability '{cap}' for invoke {other} arrived during invoke {id}");
            }
            Frame::Cap {
                id: cap_id,
                cap,
                args,
                ..
            } if capability::is_streaming_cap(&cap) => {
                // Streaming capability: relay each chunk as a CapStreamChunk as it
                // is produced, then terminate with a CapStreamEnd. The chunk sink
                // writes directly to the socket, so a write failure aborts the
                // stream (propagated out of handle_cap_stream as an Err).
                let mut sink_err: Option<anyhow::Error> = None;
                let result = {
                    let sink_err = &mut sink_err;
                    capability::handle_cap_stream(&cap, args, principal, &mut |seq, data| {
                        write_frame(
                            stream,
                            &Frame::CapStreamChunk {
                                id: cap_id,
                                seq,
                                data,
                            },
                        )
                        .map_err(|e| {
                            let msg = anyhow!("streaming capability '{cap}': write chunk: {e}");
                            *sink_err = Some(anyhow::Error::from(e).context("write chunk"));
                            msg
                        })
                    })
                };
                // A socket-write failure in the sink means we cannot signal the
                // end either — surface it as the invoke error.
                if let Some(e) = sink_err {
                    return Err(e).with_context(|| format!("streaming capability '{cap}'"));
                }
                let end = match result {
                    // The ceiling ends the invoke itself, so the supervisor kills
                    // the plugin rather than relaying it as a cap failure.
                    Err(e) if is_ceiling(&e) => {
                        return Err(e).with_context(|| format!("streaming capability '{cap}'"));
                    }
                    Ok(()) => Frame::CapStreamEnd {
                        id: cap_id,
                        ok: true,
                        error: None,
                    },
                    Err(e) => Frame::CapStreamEnd {
                        id: cap_id,
                        ok: false,
                        error: Some(e.to_string()),
                    },
                };
                write_frame(stream, &end)
                    .with_context(|| format!("ending streaming capability '{cap}'"))?;
            }
            Frame::Cap {
                id: cap_id,
                cap,
                args,
                ..
            } => {
                let result = if cap == capability::API_CALL {
                    capability::handle_api_call(args, principal, inv)
                } else if cap == plugin_toolkit::abi::TOOL_CALL {
                    crate::tool_call::handle(args, principal, inv)
                } else if crate::privileged::is_privileged_cap(&cap) {
                    crate::privileged::handle_privileged(&cap, args, principal, inv)
                } else {
                    capability::handle_cap(&cap, args, principal)
                };
                let reply = match result {
                    Ok(value) => Frame::CapResult {
                        id: cap_id,
                        ok: true,
                        value,
                        error: None,
                        error_kind: None,
                    },
                    Err(e) => match e.downcast::<capability::PlannedCall>() {
                        Ok(planned) => Frame::CapResult {
                            id: cap_id,
                            ok: false,
                            value: serde_json::to_value(&planned.0)?,
                            error: Some(planned.to_string()),
                            error_kind: Some(plugin_proto::API_CALL_PLANNED.into()),
                        },
                        Err(e) => Frame::CapResult {
                            id: cap_id,
                            ok: false,
                            value: Value::Null,
                            error: Some(e.to_string()),
                            error_kind: e
                                .downcast_ref::<capability::HttpCapError>()
                                .and_then(|h| h.kind)
                                .map(Into::into),
                        },
                    },
                };
                write_frame(stream, &reply)
                    .with_context(|| format!("answering capability '{cap}'"))?;
            }
            Frame::Log { msg, .. } if msg == HEARTBEAT_MSG => {}
            Frame::Log { msg, fields, .. } if is_audit(&fields) => {
                audit_frames += 1;
                if audit_frames <= MAX_AUDIT_FRAMES_PER_INVOKE {
                    let record = plugin_record(fields);
                    let caller = inv.map_or("-", |i| i.caller().username.as_str());
                    tracing::info!(
                        target: "audit",
                        plugin = %principal,
                        caller = %caller,
                        tool = %tool,
                        invoke_id = id,
                        plugin_record = %record,
                        "{msg}"
                    );
                } else if audit_frames == MAX_AUDIT_FRAMES_PER_INVOKE + 1 {
                    tracing::warn!(
                        target: "audit",
                        plugin = %principal,
                        tool = %tool,
                        invoke_id = id,
                        "plugin sent more than {MAX_AUDIT_FRAMES_PER_INVOKE} audit records for one invoke; dropping the rest"
                    );
                }
            }
            Frame::Log { level, msg, .. } => match level.as_str() {
                "error" => tracing::error!(target: "plugin", "{msg}"),
                "warn" => tracing::warn!(target: "plugin", "{msg}"),
                "debug" | "trace" => tracing::debug!(target: "plugin", "{msg}"),
                _ => tracing::info!(target: "plugin", "{msg}"),
            },
            // Serial contract: a stray Result for another id, or any other frame,
            // shouldn't arrive mid-invoke. Ignore defensively rather than wedge.
            _ => {}
        }
    }
}

fn is_audit(fields: &Value) -> bool {
    fields.get("target").and_then(Value::as_str) == Some("audit")
}

/// A plugin's audit records per invoke past this are dropped, with one warning.
const MAX_AUDIT_FRAMES_PER_INVOKE: usize = 64;

/// What a plugin sent with an audit record, minus the keys the host sets: who
/// the record is attributed to is never the plugin's to say.
fn plugin_record(mut fields: Value) -> Value {
    if let Some(map) = fields.as_object_mut() {
        for key in [
            "plugin",
            "caller",
            "caller_id",
            "tool",
            "invoke_id",
            "target",
        ] {
            map.remove(key);
        }
    }
    fields
}

pub fn surface_get_on<S: Read + Write>(stream: &mut S, id: u64, name: &str) -> Result<String> {
    write_frame(
        stream,
        &Frame::SurfaceGet {
            id,
            name: name.to_string(),
        },
    )
    .with_context(|| format!("requesting api surface '{name}'"))?;
    loop {
        match read_frame(stream)
            .with_context(|| format!("awaiting api surface '{name}'"))?
            .ok_or_else(|| anyhow!("plugin closed the socket during api surface '{name}'"))?
        {
            Frame::Surface {
                id: rid,
                ok,
                body,
                error,
            } if rid == id => {
                return if ok {
                    Ok(body)
                } else {
                    Err(anyhow!(
                        "api surface '{name}': {}",
                        error.unwrap_or_else(|| "unknown error".into())
                    ))
                };
            }
            Frame::Log { .. } => {}
            other => bail!("api surface '{name}': unexpected frame {other:?}"),
        }
    }
}

/// Bind the session principal to the id orca launched the plugin under. The
/// self-declared `Hello` id is never trusted: a mismatch is refused so a plugin
/// cannot claim another plugin's namespace. An empty or reserved
/// ([`crate::is_reserved_plugin_id`]) id is refused, since a principal owns
/// every secret named `<id>` / `<id>.…`.
fn resolve_principal(expected_id: &str, declared: &str) -> Result<String> {
    if !crate::is_valid_plugin_id(expected_id) {
        bail!(
            "refusing to load plugin as '{expected_id}': id must match ^[a-z][a-z0-9-]{{0,63}}$ without trailing or doubled `-`"
        );
    }
    if crate::is_reserved_plugin_id(expected_id) {
        bail!("refusing to load plugin as '{expected_id}': id is reserved for orca core");
    }
    if declared != expected_id {
        return Err(crate::HandshakeReason::IdMismatch.tag(anyhow!(
            "plugin declared id '{declared}' but orca is loading it as '{expected_id}' \
             — refusing (id mismatch or tampering)"
        )));
    }
    Ok(expected_id.to_string())
}

/// A spawned plugin subprocess and its session socket.
///
/// Drops send `Shutdown` (best-effort) and reap the child; a plugin crash is
/// isolated to this process — the daemon logs it and can respawn, never dies
/// with the plugin.
pub struct PluginProcess {
    pub software: String,
    pub semver: String,
    pub manifest: Vec<ToolDef>,
    pub backends: Vec<Value>,
    pub schema: Value,
    pub api_surfaces: Vec<ApiSurfaceRef>,
    exe: PathBuf,
    session: Mutex<Session>,
    idle_timeout: Duration,
    max_invoke: Duration,
    session_wait: Duration,
    drain_grace: Duration,
    next_id: AtomicU64,
}

/// How long the next invoke waits for an idle-timed-out call's late `Result`
/// before giving up on the session.
const DRAIN_GRACE: Duration = Duration::from_secs(10);

/// The live child + its socket.
struct Session {
    child: Child,
    stream: std::os::unix::net::UnixStream,
    state: SessionState,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SessionState {
    Healthy,
    /// The invoke with this id went silent past the idle timeout; its `Result`
    /// may still arrive and is drained before the session is reused.
    Stale(u64),
    /// The stream may hold a partial frame (failed exchange, panic): respawn.
    Broken,
}

impl Session {
    fn stop(&mut self) {
        _ = write_frame(&mut self.stream, &Frame::Shutdown);
        _ = self.child.kill();
        _ = self.child.wait();
    }
}

impl PluginProcess {
    /// Spawn `exe`, connect its session socket, complete the handshake, and
    /// return a live process advertising the daemon's capabilities.
    ///
    /// `expected_id` is the authoritative plugin id orca is loading this binary
    /// as (the install-dir filename, or the operator-supplied sideload id). The
    /// self-declared `Hello` id is validated against it (mismatch is refused)
    /// and it becomes the session **principal** for capability namespace
    /// scoping — so a plugin cannot widen its reach by lying in `Hello`.
    pub fn spawn(exe: &Path, expected_id: &str) -> Result<Self> {
        let (child, stream, hs, principal) = start(exe, expected_id)?;
        tracing::info!(
            plugin = %principal,
            version = %hs.semver,
            tools = hs.manifest.len(),
            backends = hs.backends.len(),
            "spawned out-of-process plugin"
        );

        Ok(Self {
            // Authoritative identity is the expected id (validated equal above).
            software: principal,
            semver: hs.semver,
            manifest: hs.manifest,
            backends: hs.backends,
            schema: hs.schema,
            api_surfaces: hs.api_surfaces,
            exe: exe.to_path_buf(),
            session: Mutex::new(Session {
                child,
                stream,
                state: SessionState::Healthy,
            }),
            idle_timeout: dispatch::plugin_idle_timeout(),
            max_invoke: dispatch::plugin_max_invoke(),
            session_wait: dispatch::plugin_permit_wait(),
            drain_grace: DRAIN_GRACE,
            next_id: AtomicU64::new(1),
        })
    }

    /// Invoke a tool. Serialized by the session `Mutex` — one `Invoke` in
    /// flight per plugin, per the serial contract — and a queued call waits at
    /// most `session_wait` for it, so callers stuck behind a wedged plugin give
    /// back their invoke threads. Each socket read and write is bounded by
    /// `idle_timeout`; any frame (including a heartbeat) resets the read wait,
    /// so only a silent plugin times out. Every socket read and write is also
    /// capped by `max_invoke`, which heartbeats and streamed chunks don't
    /// reset; hitting it kills the plugin. A `Cap` (plain or streaming) runs
    /// host-side between socket operations and is bounded only by its own
    /// timeouts, so it can overrun `max_invoke` by that much. A stale session is drained first, and
    /// a broken one (failed exchange, poisoned by a panic) respawned.
    pub fn invoke(
        &self,
        tool: &str,
        args: Value,
        inv: Option<spec::surfaces::Invocation>,
    ) -> Result<Value> {
        let mut session = self.lock_session()?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let SessionState::Stale(stale) = session.state {
            session.state = match drain(&mut session.stream, stale, self.drain_grace) {
                Ok(()) => SessionState::Healthy,
                Err(e) => {
                    tracing::warn!(plugin = %self.software, "stale invoke never finished: {e:#}");
                    SessionState::Broken
                }
            };
        }
        if session.state != SessionState::Healthy {
            self.respawn(&mut session)?;
        }
        session.stream.set_read_timeout(Some(self.idle_timeout))?;
        session.stream.set_write_timeout(Some(self.idle_timeout))?;
        // Broken until the exchange completes, so an unwind leaves it broken.
        session.state = SessionState::Broken;
        let mut stream = Ceiling {
            stream: &mut session.stream,
            idle: self.idle_timeout,
            deadline: Instant::now() + self.max_invoke,
        };
        let deadline = stream.deadline;
        let result = crate::ws::with_invoke_deadline(deadline, || {
            invoke_on(&mut stream, id, tool, args, inv.as_ref(), &self.software)
        });
        // A tool error arrives as a well-formed `Result` frame; an idle timeout
        // may still be followed by one; anything else (including the ceiling)
        // means the stream is mid-frame or the plugin is gone or wedged.
        session.state = match &result {
            Ok(_) => SessionState::Healthy,
            Err(e) if e.is::<ToolFailed>() => SessionState::Healthy,
            Err(e) if is_ceiling(e) => {
                tracing::warn!(plugin = %self.software, "invoke hit its ceiling; killing the plugin");
                // Keep stop()'s Shutdown write from blocking up to `idle`.
                session
                    .stream
                    .set_write_timeout(Some(Duration::from_millis(1)))
                    .ok();
                session.stop();
                crate::ws::drop_sessions(&self.software);
                SessionState::Broken
            }
            Err(e) if is_idle_timeout(e) => SessionState::Stale(id),
            Err(_) => SessionState::Broken,
        };
        result
    }

    pub fn fetch_surface(&self, name: &str) -> Result<String> {
        let mut session = self.lock_session()?;
        if session.state != SessionState::Healthy {
            self.respawn(&mut session)?;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        session.stream.set_read_timeout(Some(self.idle_timeout))?;
        session.stream.set_write_timeout(Some(self.idle_timeout))?;
        session.state = SessionState::Broken;
        let result = surface_get_on(&mut session.stream, id, name);
        if result.is_ok() {
            session.state = SessionState::Healthy;
        }
        result
    }

    /// Take the session lock, polling for at most `session_wait`. A poisoned
    /// lock is recovered with the session marked broken.
    fn lock_session(&self) -> Result<std::sync::MutexGuard<'_, Session>> {
        let deadline = Instant::now() + self.session_wait;
        loop {
            match self.session.try_lock() {
                Ok(session) => return Ok(session),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    self.session.clear_poison();
                    let mut session = poisoned.into_inner();
                    session.state = SessionState::Broken;
                    return Ok(session);
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        bail!(
                            "plugin '{}' busy: timed out after {:?} waiting for its session",
                            self.software,
                            self.session_wait
                        );
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    fn respawn(&self, session: &mut Session) -> Result<()> {
        tracing::warn!(plugin = %self.software, "respawning plugin after a broken session");
        session.stop();
        crate::ws::drop_sessions(&self.software);
        let (child, stream, hs, _) = start(&self.exe, &self.software)
            .with_context(|| format!("respawning plugin '{}'", self.software))?;
        let mut fresh = Session {
            child,
            stream,
            state: SessionState::Broken,
        };
        // The registered tools, roles, and backends describe the binary loaded
        // at spawn; a different binary on disk must be reloaded, not served.
        if hs.semver != self.semver
            || hs.manifest != self.manifest
            || hs.api_surfaces != self.api_surfaces
        {
            fresh.stop();
            tracing::error!(
                plugin = %self.software,
                registered = %self.semver,
                on_disk = %hs.semver,
                "plugin binary changed since load; reload the plugin"
            );
            // Every later invoke would fail the same way: unload so the plugin's
            // backend names and claims are released. On its own thread because
            // this invoke can run under the registry lock (a backend constructor
            // calling into the plugin during load).
            let software = self.software.clone();
            let addr = std::ptr::from_ref(self) as usize;
            std::thread::spawn(move || crate::unload_if_backed_by(&software, addr));
            bail!(
                "plugin '{}' binary changed since load ({} -> {}); reload the plugin",
                self.software,
                self.semver,
                hs.semver
            );
        }
        fresh.state = SessionState::Healthy;
        *session = fresh;
        Ok(())
    }

    /// Best-effort graceful shutdown: send `Shutdown`, then terminate + reap.
    pub fn shutdown(&mut self) {
        self.session
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .stop();
        crate::ws::drop_sessions(&self.software);
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The plugin socket with each read and write capped at `idle` and at the time
/// left before `deadline`, which no frame extends.
struct Ceiling<'a> {
    stream: &'a mut std::os::unix::net::UnixStream,
    idle: Duration,
    deadline: Instant,
}

#[derive(Debug)]
pub(crate) struct CeilingHit;

impl std::fmt::Display for CeilingHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("plugin invoke exceeded its maximum run time")
    }
}

impl std::error::Error for CeilingHit {}

impl Read for Ceiling<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::other(CeilingHit));
        }
        self.stream.set_read_timeout(Some(self.idle.min(left)))?;
        match self.stream.read(buf) {
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) && Instant::now() >= self.deadline =>
            {
                Err(std::io::Error::other(CeilingHit))
            }
            r => r,
        }
    }
}

impl Write for Ceiling<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::other(CeilingHit));
        }
        self.stream.set_write_timeout(Some(self.idle.min(left)))?;
        match self.stream.write(buf) {
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) && Instant::now() >= self.deadline =>
            {
                Err(std::io::Error::other(CeilingHit))
            }
            r => r,
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

/// Whether `e` came from the invoke ceiling.
fn is_ceiling(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        let io = match c.downcast_ref::<ProtoError>() {
            Some(ProtoError::Io(io)) => Some(io),
            _ => c.downcast_ref::<std::io::Error>(),
        };
        io.and_then(|io| io.get_ref())
            .is_some_and(|inner| inner.is::<CeilingHit>())
    })
}

/// Whether `e` is a socket read/write that hit its timeout.
fn is_idle_timeout(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        let io = match c.downcast_ref::<ProtoError>() {
            Some(ProtoError::Io(io)) => Some(io),
            _ => c.downcast_ref::<std::io::Error>(),
        };
        io.is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        })
    })
}

/// Read until the `Result` for invoke `stale`, skipping `Log` frames and other
/// ids, within `grace`. A `Cap` cannot be answered for an abandoned call.
fn drain(stream: &mut std::os::unix::net::UnixStream, stale: u64, grace: Duration) -> Result<()> {
    let deadline = std::time::Instant::now() + grace;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            bail!("no Result for invoke {stale} within {grace:?}");
        }
        stream.set_read_timeout(Some(left))?;
        match read_frame(stream)?.ok_or_else(|| anyhow!("plugin closed the socket"))? {
            Frame::Result { id, .. } if id == stale => return Ok(()),
            Frame::Cap { cap, .. } => bail!("abandoned invoke {stale} requested '{cap}'"),
            _ => {}
        }
    }
}

/// Launch `exe` and complete the handshake, returning the child, its socket,
/// the handshake, and the validated principal.
fn start(
    exe: &Path,
    expected_id: &str,
) -> Result<(Child, std::os::unix::net::UnixStream, Handshake, String)> {
    let (mut child, mut stream) = launch(exe, |cmd| {
        // Tell the plugin which orca binary the sudoers grants name, so
        // toolkit helpers that need a privileged round-trip (e.g. `sudo -n
        // <orca> admin lxc-exec`) can reach it — a plugin never guesses it.
        // Best-effort: absent ORCA_BIN, the toolkit falls back to a direct
        // (non-orca) path where one exists.
        if let Ok(orca_bin) = utils::path::privileged_exe() {
            cmd.env(ORCA_BIN_ENV, orca_bin);
        }
        // Opt-in instrumentation: when the daemon has enabled profiling for
        // this plugin, inject MALLOC_CONF + ORCA_PLUGIN_INSTRUMENT so the
        // respawned process activates jemalloc heap profiling and its
        // auto-diagnostics provider. Empty (no-op) for every plugin that is
        // not enabled.
        for (k, v) in contract::plugin_instrument::env_for(expected_id) {
            cmd.env(k, v);
        }
    })?;

    let bound = handshake(&mut stream, CAPABILITIES).and_then(|hs| {
        let principal = resolve_principal(expected_id, &hs.software)
            .with_context(|| format!("plugin binary {exe:?} handshake identity"))?;
        Ok((hs, principal))
    });
    let (hs, principal) = match bound {
        Ok(b) => b,
        Err(e) => {
            _ = child.kill();
            _ = child.wait();
            return Err(e);
        }
    };
    Ok((child, stream, hs, principal))
}

/// Read a plugin binary's declared id + version WITHOUT granting it anything:
/// the `Welcome` advertises no capabilities, no tool is ever invoked (so no
/// `Cap` request is serviced), neither `ORCA_BIN` nor instrumentation env is
/// passed, and the child is killed as soon as `Hello` is read. The binary still
/// runs as the daemon user for the duration of the handshake.
pub fn probe(exe: &Path) -> Result<Handshake> {
    let (mut child, mut stream) = launch(exe, |_| {})?;
    let hs = handshake(&mut stream, &[]);
    _ = write_frame(&mut stream, &Frame::Shutdown);
    _ = child.kill();
    _ = child.wait();
    hs
}

/// Bind a private rendezvous socket, spawn `exe` with the scrubbed env plus
/// whatever `configure` adds, and accept its peer-verified session connection.
/// The child is killed and reaped on any failure.
fn launch(
    exe: &Path,
    configure: impl FnOnce(&mut Command),
) -> Result<(Child, std::os::unix::net::UnixStream)> {
    // Bind BEFORE spawn so the child's connect() can't race an unbound path.
    let (rendezvous, listener) = bind_rendezvous(private_socket_dir()?, "s.sock")?;
    let sock_path = rendezvous.sock.clone();

    // Trust model: the env is scrubbed so daemon secrets don't leak by
    // default, but the plugin runs as the daemon's uid — it can still read
    // anything the daemon can (e.g. `~/.orca/.db_key`, mode 0600). That is
    // not an isolation boundary; installed plugins are trusted code.
    let mut cmd = Command::new(exe);
    cmd.env_clear();
    cmd.envs(inherited_env(std::env::vars_os()));
    cmd.env(SOCKET_ENV, &sock_path);
    configure(&mut cmd);
    let spawned = cmd
        .spawn()
        .with_context(|| format!("spawning plugin executable {exe:?}"));
    let accepted = spawned.and_then(|mut child| {
        // The child connects back; accept its single session connection.
        let stream = listener
            .accept()
            .map(|(stream, _addr)| stream)
            .with_context(|| format!("accepting connection from plugin {exe:?}"))
            .and_then(|stream| {
                verify_peer(&stream, child.id())
                    .with_context(|| format!("plugin {exe:?} session peer"))?;
                Ok(stream)
            });
        match stream {
            Ok(stream) => Ok((child, stream)),
            Err(e) => {
                _ = child.kill();
                _ = child.wait();
                Err(e)
            }
        }
    });
    // The dir is only needed for the connect rendezvous; remove it now so a
    // crash can't leave a stale socket blocking a respawn.
    drop(rendezvous);
    accepted
}

/// Create a fresh 0700 directory under the temp dir to hold one plugin's
/// rendezvous socket, so no other uid can connect to (or pre-plant) it.
///
/// `mkdir` with the mode is atomic (umask only narrows it). The name is
/// predictable, so an existing entry is adopted only if it is a real directory
/// (not a symlink) owned by us with mode 0700 — e.g. left by a crashed spawn.
///
/// Names stay short: macOS `$TMPDIR` is long and `sun_path` caps at 104 bytes.
fn private_socket_dir() -> Result<std::path::PathBuf> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "orca-plugin-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    ensure_private_dir(&dir)?;
    Ok(dir)
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).with_context(|| format!("creating plugin socket dir {dir:?}")),
    }
    let meta = std::fs::symlink_metadata(dir)
        .with_context(|| format!("inspecting plugin socket dir {dir:?}"))?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    if !meta.file_type().is_dir()
        || meta.uid() != euid
        || meta.permissions().mode() & 0o777 != 0o700
    {
        bail!("plugin socket dir {dir:?} is not a 0700 directory owned by uid {euid} — refusing");
    }
    Ok(())
}

/// A plugin's private socket dir and socket path, removed on drop so every
/// exit path from [`PluginProcess::spawn`] cleans up.
struct Rendezvous {
    dir: std::path::PathBuf,
    sock: std::path::PathBuf,
}

impl Drop for Rendezvous {
    fn drop(&mut self) {
        _ = std::fs::remove_file(&self.sock);
        _ = std::fs::remove_dir(&self.dir);
    }
}

/// Bind `name` inside `dir`, which the returned guard (or a failed bind)
/// removes.
fn bind_rendezvous(
    dir: std::path::PathBuf,
    name: &str,
) -> Result<(Rendezvous, std::os::unix::net::UnixListener)> {
    let rendezvous = Rendezvous {
        sock: dir.join(name),
        dir,
    };
    _ = std::fs::remove_file(&rendezvous.sock);
    let listener = std::os::unix::net::UnixListener::bind(&rendezvous.sock)
        .with_context(|| format!("binding plugin socket {:?}", rendezvous.sock))?;
    Ok((rendezvous, listener))
}

/// Refuse a session connection that did not come from the spawned child.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn verify_peer(stream: &std::os::unix::net::UnixStream, child_pid: u32) -> Result<()> {
    use std::os::fd::AsRawFd;

    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred`/`len` are valid for the ucred-sized write SO_PEERCRED does.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()).context("SO_PEERCRED");
    }
    check_peer_pid(cred.pid as u32, child_pid)
}

/// Refuse a session connection that did not come from the spawned child.
#[cfg(target_vendor = "apple")]
fn verify_peer(stream: &std::os::unix::net::UnixStream, child_pid: u32) -> Result<()> {
    use std::os::fd::AsRawFd;

    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `pid`/`len` are valid for the pid_t-sized write LOCAL_PEERPID does.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &raw mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()).context("LOCAL_PEERPID");
    }
    check_peer_pid(pid as u32, child_pid)
}

/// Platforms without a peer-pid query rely on the 0700 socket dir alone.
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn verify_peer(_stream: &std::os::unix::net::UnixStream, _child_pid: u32) -> Result<()> {
    Ok(())
}

#[cfg_attr(
    not(any(target_os = "linux", target_os = "android", target_vendor = "apple")),
    allow(dead_code)
)]
fn check_peer_pid(peer_pid: u32, child_pid: u32) -> Result<()> {
    if peer_pid != child_pid {
        bail!("connection came from pid {peer_pid}, not the spawned plugin pid {child_pid}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_proto::session::serve;
    use serde_json::json;
    use std::os::unix::net::UnixStream;
    use std::thread;

    fn fake_hello() -> Frame {
        Frame::Hello {
            protocol: PROTOCOL_VERSION.into(),
            plugin: "fake".into(),
            version: "0.1.0".into(),
            manifest: vec![],
            backends: vec![],
            schema: Value::Null,
            api_surfaces: Vec::new(),
            inventory_count: None,
        }
    }

    #[test]
    fn private_socket_dir_is_owner_only() {
        // Skip inside the spawned plugin child: it is killed mid-run and
        // would leak the dir.
        if std::env::var_os(SOCKET_ENV).is_some() {
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let dir = private_socket_dir().unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        std::fs::remove_dir(&dir).unwrap();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn bind_failure_removes_socket_dir() {
        // Skip inside the spawned plugin child: it is killed mid-run and
        // would leak the dir.
        if std::env::var_os(SOCKET_ENV).is_some() {
            return;
        }
        let dir = private_socket_dir().unwrap();
        // Longer than any platform's sun_path, so bind() must fail.
        let res = bind_rendezvous(dir.clone(), &"s".repeat(200));
        assert!(res.is_err());
        assert!(!dir.exists(), "socket dir left behind: {dir:?}");
    }

    #[test]
    fn rendezvous_drop_removes_socket_and_dir() {
        // Skip inside the spawned plugin child: it is killed mid-run and
        // would leak the dir.
        if std::env::var_os(SOCKET_ENV).is_some() {
            return;
        }
        let dir = private_socket_dir().unwrap();
        let (rendezvous, _listener) = bind_rendezvous(dir.clone(), "s.sock").unwrap();
        assert!(rendezvous.sock.exists());
        drop(rendezvous);
        assert!(!dir.exists(), "socket dir left behind: {dir:?}");
    }

    #[test]
    fn ensure_private_dir_refuses_loose_or_symlinked_dir() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let loose = tmp.path().join("loose");
        std::fs::create_dir(&loose).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(ensure_private_dir(&loose).is_err());

        let target = tmp.path().join("target");
        ensure_private_dir(&target).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(ensure_private_dir(&link).is_err());

        // A leftover dir that is already ours and 0700 is adopted.
        ensure_private_dir(&target).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    #[test]
    fn verify_peer_matches_connecting_pid_only() {
        let (a, _b) = UnixStream::pair().unwrap();
        verify_peer(&a, std::process::id()).unwrap();
        assert!(verify_peer(&a, std::process::id() + 1).is_err());
    }

    #[test]
    fn inherited_env_withholds_secrets() {
        let vars = [
            ("PATH", "/usr/bin"),
            ("LC_ALL", "C.UTF-8"),
            ("https_proxy", "http://p"),
            ("ORCA_OP_BIN", "/opt/op"),
            ("ANTHROPIC_API_KEY", "sk"),
            ("GITHUB_TOKEN", "gh"),
            ("ORCA_TOKEN", "t"),
            ("ORCA_MCP_TOKEN", "t"),
            ("ORCA_OAUTH_CLIENT_SECRET", "s"),
        ]
        .map(|(k, v)| (k.into(), v.into()));
        let mut kept: Vec<String> = inherited_env(vars)
            .into_iter()
            .map(|(k, _)| k.into_string().unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, ["LC_ALL", "ORCA_OP_BIN", "PATH", "https_proxy"]);
    }

    #[test]
    fn handshake_reads_surface_and_sends_welcome() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        // Plugin side: just send Hello, then read the Welcome back.
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            write_frame(&mut s, &fake_hello()).unwrap();
            read_frame(&mut s).unwrap().unwrap()
        });

        let hs = handshake(&mut orca_end, CAPABILITIES).unwrap();
        assert_eq!(hs.software, "fake");
        assert_eq!(hs.semver, "0.1.0");

        match plugin.join().unwrap() {
            Frame::Welcome {
                protocol,
                capabilities,
            } => {
                assert_eq!(protocol, PROTOCOL_VERSION);
                assert!(capabilities.contains(&"db.op".to_string()));
            }
            f => panic!("expected Welcome, got {f:?}"),
        }
    }

    #[test]
    fn surface_get_returns_body_error_or_refuses_stray_frames() {
        let (mut orca_end, plugin_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            for reply in [
                |id| Frame::Surface {
                    id,
                    ok: true,
                    body: "{}".into(),
                    error: None,
                },
                |id| Frame::Surface {
                    id,
                    ok: false,
                    body: String::new(),
                    error: Some("nope".into()),
                },
                |_| Frame::Shutdown,
            ] {
                let Some(Frame::SurfaceGet { id, .. }) = read_frame(&mut s).unwrap() else {
                    panic!("expected SurfaceGet")
                };
                write_frame(&mut s, &Frame::heartbeat()).unwrap();
                write_frame(&mut s, &reply(id)).unwrap();
            }
        });
        assert_eq!(surface_get_on(&mut orca_end, 1, "a").unwrap(), "{}");
        let err = surface_get_on(&mut orca_end, 2, "b")
            .unwrap_err()
            .to_string();
        assert!(err.contains("nope"), "{err}");
        assert!(surface_get_on(&mut orca_end, 3, "c").is_err());
        plugin.join().unwrap();
    }

    #[test]
    fn handshake_reads_declared_api_surfaces() {
        let (mut orca_end, plugin_end) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            let mut s = plugin_end;
            let Frame::Hello {
                protocol,
                plugin,
                version,
                manifest,
                backends,
                schema,
                ..
            } = fake_hello()
            else {
                unreachable!()
            };
            let refs = vec![plugin_proto::ApiSurfaceRef {
                name: "main".into(),
                sha256: "ab".into(),
                format: "f".into(),
            }];
            write_frame(
                &mut s,
                &Frame::Hello {
                    protocol,
                    plugin,
                    version,
                    manifest,
                    backends,
                    schema,
                    api_surfaces: refs,
                    inventory_count: None,
                },
            )
            .unwrap();
            read_frame(&mut s).unwrap();
        });
        let hs = handshake(&mut orca_end, CAPABILITIES).unwrap();
        assert_eq!(hs.api_surfaces.len(), 1);
        assert_eq!(hs.api_surfaces[0].name, "main");
    }

    #[test]
    fn handshake_rejects_incompatible_protocol() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            let mut s = plugin_end;
            write_frame(
                &mut s,
                &Frame::Hello {
                    protocol: "2.0".into(),
                    plugin: "fake".into(),
                    version: "0.1.0".into(),
                    manifest: vec![],
                    backends: vec![],
                    schema: Value::Null,
                    api_surfaces: Vec::new(),
                    inventory_count: None,
                },
            )
            .unwrap();
        });
        let err = handshake(&mut orca_end, CAPABILITIES)
            .unwrap_err()
            .to_string();
        assert!(err.contains("incompatible major"), "got: {err}");
    }

    fn handshake_with_inventory(inventory_count: Option<usize>) -> Result<Handshake> {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            let mut s = plugin_end;
            let mut hello = fake_hello();
            if let Frame::Hello {
                inventory_count: count,
                ..
            } = &mut hello
            {
                *count = inventory_count;
            }
            write_frame(&mut s, &hello).unwrap();
            read_frame(&mut s).unwrap();
        });
        handshake(&mut orca_end, CAPABILITIES)
    }

    #[test]
    fn handshake_refuses_linked_tools_missing_from_manifest() {
        let err = handshake_with_inventory(Some(5)).unwrap_err().to_string();
        assert!(err.contains("links 5 tools but advertises 0"), "got: {err}");
    }

    #[test]
    fn handshake_accepts_matching_or_absent_inventory_count() {
        handshake_with_inventory(Some(0)).unwrap();
        handshake_with_inventory(None).unwrap();
    }

    #[test]
    fn invoke_echoes_tool_result() {
        // A fake plugin running the real plugin-side serve loop; the daemon side
        // drives it through handshake + invoke_on. `db.op`/`secret.op` caps are
        // not exercised here (they'd need a live db) — routing is covered in the
        // `capability` module's tests.
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            serve(plugin_end, fake_hello(), |tool, args, _caps| {
                if tool == "echo" {
                    Ok(args)
                } else {
                    Err(format!("no such tool: {tool}"))
                }
            })
        });

        let hs = handshake(&mut orca_end, CAPABILITIES).unwrap();
        assert_eq!(hs.software, "fake");

        let out = invoke_on(&mut orca_end, 1, "echo", json!({"n": 7}), None, "fake").unwrap();
        assert_eq!(out, json!({"n": 7}));

        let err = invoke_on(&mut orca_end, 2, "missing", Value::Null, None, "fake")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no such tool"), "got: {err}");

        write_frame(&mut orca_end, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[derive(Clone, Default)]
    struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_plugins_audit_log_is_re_emitted_at_the_audit_target() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let Some(Frame::Invoke { id, .. }) = read_frame(&mut s).unwrap() else {
                panic!("expected Invoke")
            };
            for _ in 0..MAX_AUDIT_FRAMES_PER_INVOKE + 5 {
                write_frame(
                    &mut s,
                    &Frame::Log {
                        level: "info".into(),
                        msg: "container lifecycle".into(),
                        fields: json!({
                            "target": "audit",
                            "container": "101",
                            "plugin": "forged-plugin",
                            "caller": "forged-caller",
                        }),
                    },
                )
                .unwrap();
            }
            write_frame(
                &mut s,
                &Frame::Result {
                    id,
                    ok: true,
                    value: Value::Null,
                    error: None,
                    error_kind: None,
                },
            )
            .unwrap();
        });
        let sink = Sink::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            invoke_on(&mut orca_end, 3, "work", Value::Null, None, "p").unwrap();
        });
        plugin.join().unwrap();
        let log = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        let records: Vec<&str> = log
            .lines()
            .filter(|l| l.contains("container lifecycle"))
            .collect();
        assert_eq!(records.len(), MAX_AUDIT_FRAMES_PER_INVOKE, "{log}");
        let line = records[0];
        assert!(line.contains(" audit:") && line.contains("101"), "{line}");
        assert!(
            line.contains("plugin=p") && line.contains("tool=work") && line.contains("invoke_id=3"),
            "{line}"
        );
        assert!(
            !line.contains("forged-plugin") && !line.contains("forged-caller"),
            "{line}"
        );
        let warnings = log
            .lines()
            .filter(|l| l.contains("dropping the rest"))
            .count();
        assert_eq!(warnings, 1, "{log}");
    }

    #[test]
    fn invoke_services_log_and_cap_before_result() {
        // Drive invoke_on against a hand-rolled "plugin" that, mid-invoke, emits
        // a Log line and an (unknown) Cap request before the Result. This
        // exercises the Log branch and the non-streaming Cap branch — the Cap is
        // answered with a failing CapResult (unknown capability), which the fake
        // plugin verifies, and the invoke still completes with the tool value.
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            // Read the Invoke the supervisor writes.
            let inv = read_frame(&mut s).unwrap().unwrap();
            let inv_id = match inv {
                Frame::Invoke { id, tool, .. } => {
                    assert_eq!(tool, "work");
                    id
                }
                f => panic!("expected Invoke, got {f:?}"),
            };
            // Log lines at each level exercise all match arms.
            for level in ["error", "warn", "debug", "trace", "info", "other"] {
                write_frame(
                    &mut s,
                    &Frame::Log {
                        level: level.into(),
                        msg: format!("hello from {level}"),
                        fields: Value::Null,
                    },
                )
                .unwrap();
            }
            // A capability request; handle_cap rejects the unknown cap, so the
            // supervisor answers with a failing CapResult.
            write_frame(
                &mut s,
                &Frame::Cap {
                    id: 99,
                    cap: "does.not.exist".into(),
                    args: Value::Null,
                    invoke: None,
                },
            )
            .unwrap();
            let reply = read_frame(&mut s).unwrap().unwrap();
            match reply {
                Frame::CapResult { id, ok, error, .. } => {
                    assert_eq!(id, 99);
                    assert!(!ok);
                    assert!(error.unwrap().contains("unknown capability"));
                }
                f => panic!("expected CapResult, got {f:?}"),
            }
            // Finally the tool Result.
            write_frame(
                &mut s,
                &Frame::Result {
                    id: inv_id,
                    ok: true,
                    value: json!({"done": true}),
                    error: None,
                    error_kind: None,
                },
            )
            .unwrap();
        });

        let out = invoke_on(&mut orca_end, 42, "work", Value::Null, None, "p").unwrap();
        assert_eq!(out, json!({"done": true}));
        plugin.join().unwrap();
    }

    #[test]
    fn a_cap_for_another_invoke_is_rejected() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let _ = read_frame(&mut s).unwrap().unwrap();
            write_frame(
                &mut s,
                &Frame::Cap {
                    id: 0,
                    cap: "db.op".into(),
                    args: Value::Null,
                    invoke: Some(41),
                },
            )
            .unwrap();
            s
        });
        let err = invoke_on(&mut orca_end, 42, "work", Value::Null, None, "p").unwrap_err();
        assert!(!err.is::<ToolFailed>(), "session must not stay healthy");
        assert!(err.to_string().contains("for invoke 41"), "{err:#}");
        drop(plugin.join().unwrap());
        assert_eq!(
            read_frame(&mut orca_end).unwrap(),
            None,
            "no CapResult written"
        );
    }

    #[test]
    fn invoke_carries_the_verified_caller_on_the_wire() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let (id, caller) = match read_frame(&mut s).unwrap().unwrap() {
                Frame::Invoke { id, caller, .. } => (id, caller),
                f => panic!("expected Invoke, got {f:?}"),
            };
            write_frame(
                &mut s,
                &Frame::Result {
                    id,
                    ok: true,
                    value: serde_json::to_value(&caller).unwrap(),
                    error: None,
                    error_kind: None,
                },
            )
            .unwrap();
        });
        let alice = invocation("alice", "admin");
        let out = invoke_on(&mut orca_end, 1, "who", Value::Null, Some(&alice), "p").unwrap();
        assert_eq!(out["username"], "alice");
        plugin.join().unwrap();
    }

    fn invocation(username: &str, role: &str) -> spec::surfaces::Invocation {
        let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(
            contract::config::Config::load().unwrap(),
        ));
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: format!("u-{username}"),
            username: username.into(),
            role: role.into(),
            can_mutate: true,
        }));
        spec::surfaces::Invocation::from_ctx(&ctx).unwrap()
    }

    fn api_call_reply(inv: Option<&spec::surfaces::Invocation>, call: Value) -> (bool, String) {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let Some(Frame::Invoke { id, .. }) = read_frame(&mut s).unwrap() else {
                panic!("expected Invoke")
            };
            write_frame(
                &mut s,
                &Frame::Cap {
                    id: 9,
                    cap: capability::API_CALL.into(),
                    args: call,
                    invoke: None,
                },
            )
            .unwrap();
            let Some(Frame::CapResult { ok, error, .. }) = read_frame(&mut s).unwrap() else {
                panic!("expected CapResult")
            };
            write_frame(
                &mut s,
                &Frame::Result {
                    id,
                    ok: true,
                    value: Value::Null,
                    error: None,
                    error_kind: None,
                },
            )
            .unwrap();
            (ok, error.unwrap_or_default())
        });
        invoke_on(&mut orca_end, 1, "apip.tool", Value::Null, inv, "apip").unwrap();
        plugin.join().unwrap()
    }

    #[test]
    fn api_call_needs_a_caller_the_floor_and_its_own_surface() {
        let surface = openapi::surface::ApiSurface::parse(
            &json!({
                "format": openapi::surface::FORMAT,
                "surface": "main",
                "kind": "openapi",
                "ops": [{
                    "tool": "apip.make",
                    "method": "GET",
                    "path": "/x",
                    "policy": {"role": "admin"},
                    "internal": true
                }]
            })
            .to_string(),
        )
        .unwrap();
        spec::surfaces::register("apip", surface).unwrap();
        let call = json!({"op": "apip.make", "endpoint": "main", "args": {}});

        let (ok, err) = api_call_reply(None, call.clone());
        assert!(!ok && err.contains("authenticated caller"), "{err}");

        let reader = invocation("bob", "read");
        let (ok, err) = api_call_reply(Some(&reader), call);
        assert!(!ok && err.contains("permission denied (ref "), "{err}");

        let admin = invocation("ann", "admin");
        let foreign = json!({"op": "other.get", "endpoint": "main", "args": {}});
        let (ok, err) = api_call_reply(Some(&admin), foreign);
        assert!(!ok && err.contains("no api-surface tool"), "{err}");

        let wrong_surface =
            json!({"surface": "nope", "op": "apip.make", "endpoint": "main", "args": {}});
        let (ok, _) = api_call_reply(Some(&admin), wrong_surface);
        assert!(!ok);
        spec::surfaces::deregister("apip");
    }

    #[test]
    fn invoke_services_streaming_cap_then_result() {
        // A streaming Cap ("http.stream") with a bad payload: handle_cap_stream
        // fails to parse, so the supervisor writes CapStreamEnd{ok:false} and
        // then continues until the Result.
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let inv_id = match read_frame(&mut s).unwrap().unwrap() {
                Frame::Invoke { id, .. } => id,
                f => panic!("expected Invoke, got {f:?}"),
            };
            write_frame(
                &mut s,
                &Frame::Cap {
                    id: 7,
                    cap: "http.stream".into(),
                    // Not a valid HttpStreamRequest -> parse error.
                    args: json!("not an object"),
                    invoke: None,
                },
            )
            .unwrap();
            match read_frame(&mut s).unwrap().unwrap() {
                Frame::CapStreamEnd { id, ok, error } => {
                    assert_eq!(id, 7);
                    assert!(!ok);
                    assert!(error.unwrap().contains("http.stream"));
                }
                f => panic!("expected CapStreamEnd, got {f:?}"),
            }
            write_frame(
                &mut s,
                &Frame::Result {
                    id: inv_id,
                    ok: false,
                    value: Value::Null,
                    error: Some("boom".into()),
                    error_kind: None,
                },
            )
            .unwrap();
        });

        let err = invoke_on(&mut orca_end, 1, "streamy", Value::Null, None, "p")
            .unwrap_err()
            .to_string();
        assert!(err.contains("boom"), "got: {err}");
        plugin.join().unwrap();
    }

    #[test]
    fn invoke_carries_structured_tool_error_as_source() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let oe = contract::OrcaError::blocked(
            "x.off",
            "service off",
            contract::ManualSteps::new("no API").step("Enable", "in the UI"),
        );
        let value = serde_json::to_value(&oe).unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let _ = read_frame(&mut s).unwrap();
            write_frame(
                &mut s,
                &Frame::Result {
                    id: 3,
                    ok: false,
                    value,
                    error: Some("unavailable: service off".into()),
                    error_kind: Some("unavailable".into()),
                },
            )
            .unwrap();
        });
        let err = invoke_on(&mut orca_end, 3, "work", Value::Null, None, "p").unwrap_err();
        assert!(err.is::<ToolFailed>(), "session stays healthy");
        let back = err
            .chain()
            .find_map(|c| c.downcast_ref::<contract::OrcaError>())
            .expect("structured error reaches the host");
        assert_eq!(back.code.as_deref(), Some("x.off"));
        assert!(back.remediation.is_some());
        plugin.join().unwrap();
    }

    #[test]
    fn invoke_errors_when_plugin_closes_before_result() {
        // Plugin reads the Invoke, then drops the socket without a Result.
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let _ = read_frame(&mut s).unwrap();
            // drop `s` -> EOF on the orca side.
        });
        let err = invoke_on(&mut orca_end, 5, "work", Value::Null, None, "p")
            .unwrap_err()
            .to_string();
        assert!(err.contains("closed the socket"), "got: {err}");
        plugin.join().unwrap();
    }

    #[test]
    fn handshake_errors_when_closed_before_hello() {
        // Empty stream: no Hello ever arrives.
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        drop(plugin_end);
        let err = handshake(&mut orca_end, CAPABILITIES)
            .unwrap_err()
            .to_string();
        assert!(err.contains("before Hello"), "got: {err}");
    }

    #[test]
    fn handshake_rejects_non_hello_first_frame() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            let mut s = plugin_end;
            write_frame(&mut s, &Frame::Shutdown).unwrap();
        });
        let err = handshake(&mut orca_end, CAPABILITIES)
            .unwrap_err()
            .to_string();
        assert!(err.contains("not Hello"), "got: {err}");
    }

    #[test]
    fn private_socket_dir_names_by_pid() {
        // Skip inside the spawned plugin child: it is killed mid-run and
        // would leak the dir.
        if std::env::var_os(SOCKET_ENV).is_some() {
            return;
        }
        let p = private_socket_dir().unwrap();
        std::fs::remove_dir(&p).unwrap();
        let name = p.file_name().unwrap().to_str().unwrap();
        let prefix = format!("orca-plugin-{}-", std::process::id());
        assert!(name.starts_with(&prefix), "got: {name}");
    }

    #[test]
    fn resolve_principal_binds_to_expected_id() {
        assert_eq!(
            resolve_principal("jellyfin", "jellyfin").unwrap(),
            "jellyfin"
        );
        let err = resolve_principal("jellyfin", "evil")
            .unwrap_err()
            .to_string();
        assert!(err.contains("id mismatch or tampering"), "got: {err}");
        assert_eq!(
            resolve_principal("jellyfin", "evil")
                .unwrap_err()
                .downcast_ref::<crate::HandshakeReason>(),
            Some(&crate::HandshakeReason::IdMismatch)
        );
        assert!(resolve_principal("", "jellyfin").is_err());
    }

    #[test]
    fn resolve_principal_refuses_reserved_ids() {
        for id in ["orca", "secrets", "mesh"] {
            let err = resolve_principal(id, id).unwrap_err().to_string();
            assert!(err.contains("reserved"), "{id}: {err}");
        }
    }

    #[test]
    fn resolve_principal_refuses_malformed_ids() {
        for id in [
            "model.0190f2c4-7b1e-7c3a-9a8e-1d2c3b4a5f6e",
            "../x",
            "Jellyfin",
        ] {
            let err = resolve_principal(id, id).unwrap_err().to_string();
            assert!(err.contains("must match"), "{id}: {err}");
        }
        assert_eq!(
            resolve_principal("calibre-web", "calibre-web").unwrap(),
            "calibre-web"
        );
    }

    /// Spawn this test binary as the `loaderfakeplugin` subprocess (see
    /// `plugin_child_serve_entrypoint` in lib.rs). `None` only inside that
    /// child, which re-runs every test; in the parent a failed spawn panics.
    fn spawn_fake_plugin() -> Option<PluginProcess> {
        if std::env::var(SOCKET_ENV).is_ok() {
            return None;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let proc = PluginProcess::spawn(&exe, "loaderfakeplugin")
            .unwrap_or_else(|e| panic!("fake plugin failed to spawn from {exe:?}: {e:#}"));
        assert_eq!(proc.software, "loaderfakeplugin");
        Some(proc)
    }

    fn child_pid(proc: &PluginProcess) -> u32 {
        proc.session.lock().unwrap().child.id()
    }

    #[test]
    fn invoke_respawns_after_a_panic_poisons_the_session() {
        let Some(proc) = spawn_fake_plugin() else {
            return;
        };
        let before = child_pid(&proc);
        let mut ws = crate::ws::insert_idle_session("loaderfakeplugin");
        thread::scope(|s| {
            s.spawn(|| {
                let _session = proc.session.lock().unwrap();
                panic!("poison the session");
            })
            .join()
            .unwrap_err();
        });
        assert!(proc.session.is_poisoned());

        let out = proc
            .invoke("loaderfakeplugin.ping", json!({ "n": 1 }), None)
            .unwrap();
        assert_eq!(out, json!({ "n": 1 }));
        assert!(!proc.session.is_poisoned());
        assert_ne!(child_pid(&proc), before, "a fresh child serves the invoke");
        assert!(ws.dropped(), "ws sessions dropped");
    }

    #[test]
    fn shutdown_drops_the_plugins_ws_sessions() {
        let Some(mut proc) = spawn_fake_plugin() else {
            return;
        };
        let mut ws = crate::ws::insert_idle_session("loaderfakeplugin");
        proc.shutdown();
        assert!(ws.dropped(), "ws sessions dropped");
    }

    #[test]
    fn invoke_times_out_on_a_hung_plugin_then_respawns() {
        let Some(mut proc) = spawn_fake_plugin() else {
            return;
        };
        proc.idle_timeout = Duration::from_millis(200);
        proc.drain_grace = Duration::from_millis(200);
        let before = child_pid(&proc);

        let err = proc
            .invoke("loaderfakeplugin.hang", json!({}), None)
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("awaiting Result"),
            "got: {err:#}"
        );

        let out = proc
            .invoke("loaderfakeplugin.ping", json!({ "n": 2 }), None)
            .unwrap();
        assert_eq!(out, json!({ "n": 2 }));
        assert_ne!(child_pid(&proc), before);
    }

    #[test]
    fn a_long_call_that_heartbeats_outlives_the_idle_timeout() {
        let Some(mut proc) = spawn_fake_plugin() else {
            return;
        };
        proc.idle_timeout = Duration::from_millis(250);
        let out = proc
            .invoke("loaderfakeplugin.beat", json!({ "n": 3 }), None)
            .unwrap();
        assert_eq!(out, json!({ "n": 3 }));
    }

    #[test]
    fn a_heartbeating_wedged_call_hits_the_ceiling_then_respawns() {
        let Some(mut proc) = spawn_fake_plugin() else {
            return;
        };
        proc.idle_timeout = Duration::from_secs(2);
        proc.max_invoke = Duration::from_millis(600);
        let before = child_pid(&proc);
        let mut ws = crate::ws::insert_idle_session("loaderfakeplugin");
        let started = Instant::now();
        let err = proc
            .invoke("loaderfakeplugin.wedge", json!({}), None)
            .unwrap_err();
        assert!(is_ceiling(&err), "got: {err:#}");
        assert!(ws.dropped(), "ws sessions dropped");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(proc.session.lock().unwrap().state, SessionState::Broken);

        let out = proc
            .invoke("loaderfakeplugin.ping", json!({ "n": 5 }), None)
            .unwrap();
        assert_eq!(out, json!({ "n": 5 }));
        assert_ne!(child_pid(&proc), before, "respawned after the ceiling");
    }

    #[test]
    fn a_streaming_cap_past_the_ceiling_errors() {
        let http = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", http.local_addr().unwrap());
        thread::spawn(move || {
            let (mut conn, _) = http.accept().unwrap();
            let mut req = [0u8; 1024];
            _ = conn.read(&mut req);
            // No response head: no chunk ever reaches the socket, so only the
            // relay's own deadline can end the cap.
            thread::sleep(Duration::from_secs(10));
            drop(conn);
        });

        let (mut plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            read_frame(&mut plugin_end).unwrap();
            write_frame(
                &mut plugin_end,
                &Frame::Cap {
                    id: 1,
                    cap: "http.stream".into(),
                    args: json!({ "method": "GET", "url": url }),
                    invoke: None,
                },
            )
            .unwrap();
            while let Ok(Some(_)) = read_frame(&mut plugin_end) {}
        });

        let mut stream = Ceiling {
            stream: &mut orca_end,
            idle: Duration::from_secs(5),
            deadline: Instant::now() + Duration::from_millis(600),
        };
        let deadline = stream.deadline;
        let started = Instant::now();
        let err = crate::ws::with_invoke_deadline(deadline, || {
            invoke_on(&mut stream, 7, "fake.stream", json!({}), None, "fake")
        })
        .unwrap_err();
        assert!(is_ceiling(&err), "got: {err:#}");
        assert!(
            err.chain()
                .any(|c| c.to_string() == "streaming capability 'http.stream'"),
            "ceiling came from the relay, got: {err:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn calls_queued_behind_a_wedged_plugin_give_up_without_blocking_others() {
        let (Some(mut wedged), Some(other)) = (spawn_fake_plugin(), spawn_fake_plugin()) else {
            return;
        };
        wedged.session_wait = Duration::from_millis(200);
        let wedged = &wedged;
        thread::scope(|s| {
            let _held = wedged.session.lock().unwrap();
            let queued = s.spawn(|| {
                let started = Instant::now();
                let err = wedged
                    .invoke("loaderfakeplugin.ping", json!({}), None)
                    .unwrap_err();
                (err, started.elapsed())
            });
            let out = other
                .invoke("loaderfakeplugin.ping", json!({ "n": 6 }), None)
                .unwrap();
            assert_eq!(out, json!({ "n": 6 }));
            let (err, waited) = queued.join().unwrap();
            assert!(format!("{err:#}").contains("busy"), "got: {err:#}");
            assert!(waited < Duration::from_secs(5));
        });
    }

    #[test]
    fn a_late_result_is_drained_and_the_session_kept() {
        let Some(mut proc) = spawn_fake_plugin() else {
            return;
        };
        proc.idle_timeout = Duration::from_millis(150);
        proc.drain_grace = Duration::from_secs(5);
        let before = child_pid(&proc);
        proc.invoke("loaderfakeplugin.late", json!({}), None)
            .unwrap_err();
        assert!(matches!(
            proc.session.lock().unwrap().state,
            SessionState::Stale(_)
        ));

        proc.idle_timeout = Duration::from_secs(5);
        let out = proc
            .invoke("loaderfakeplugin.ping", json!({ "n": 4 }), None)
            .unwrap();
        assert_eq!(out, json!({ "n": 4 }));
        assert_eq!(child_pid(&proc), before, "drained, not respawned");
    }

    #[test]
    fn a_respawn_refuses_a_changed_binary() {
        let Some(mut proc) = spawn_fake_plugin() else {
            return;
        };
        proc.semver = "0.0.0-registered".into();
        proc.session.lock().unwrap().state = SessionState::Broken;
        let err = proc
            .invoke("loaderfakeplugin.ping", json!({}), None)
            .unwrap_err();
        assert!(format!("{err:#}").contains("reload"), "got: {err:#}");
    }

    #[test]
    fn a_respawn_refuses_changed_reaches_or_surfaces() {
        for change in [
            |p: &mut PluginProcess| p.manifest[0].reaches = vec!["loaderfakeplugin.x".into()],
            |p: &mut PluginProcess| {
                p.api_surfaces = vec![ApiSurfaceRef {
                    name: "main".into(),
                    sha256: "00".repeat(32),
                    format: plugin_proto::API_SURFACE_FORMAT.into(),
                }]
            },
        ] {
            let Some(mut proc) = spawn_fake_plugin() else {
                return;
            };
            change(&mut proc);
            proc.session.lock().unwrap().state = SessionState::Broken;
            let err = proc
                .invoke("loaderfakeplugin.ping", json!({}), None)
                .unwrap_err();
            assert!(format!("{err:#}").contains("reload"), "got: {err:#}");
        }
    }

    #[test]
    fn a_changed_binary_unloads_the_plugin() {
        let Some(mut proc) = spawn_fake_plugin() else {
            return;
        };
        let _g = crate::FAKE_PLUGIN_LOCK.blocking_lock();
        crate::unload_plugin("loaderfakeplugin");
        proc.semver = "0.0.0-registered".into();
        let proc = std::sync::Arc::new(proc);
        {
            let mut reg = crate::registry().write().unwrap_or_else(|e| e.into_inner());
            let backing = crate::Backing::Process(proc.clone());
            crate::attach_plugin(
                &mut reg,
                crate::LoadedPlugin {
                    software: "loaderfakeplugin".into(),
                    semver: proc.semver.clone(),
                    target_compat: String::new(),
                    orca_compat: String::new(),
                    backing,
                    tools: std::collections::HashMap::new(),
                    domain_backends: Vec::new(),
                    backend_defs: Vec::new(),
                    surfaces: Vec::new(),
                    surface_policies: Vec::new(),
                },
            );
        }
        proc.session.lock().unwrap().state = SessionState::Broken;
        proc.invoke("loaderfakeplugin.ping", json!({}), None)
            .unwrap_err();
        let deadline = Instant::now() + Duration::from_secs(5);
        while crate::is_loaded("loaderfakeplugin") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !crate::is_loaded("loaderfakeplugin"),
            "unloaded after a permanent respawn failure"
        );
    }

    #[test]
    fn a_tool_error_keeps_the_session() {
        let Some(proc) = spawn_fake_plugin() else {
            return;
        };
        let before = child_pid(&proc);
        proc.invoke("loaderfakeplugin.nope", json!({}), None)
            .unwrap_err();
        assert_eq!(proc.session.lock().unwrap().state, SessionState::Healthy);
        assert_eq!(child_pid(&proc), before);
    }
}
