use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use utils::json::JsonRpcValue;

use anyhow::{Context, Result, anyhow, bail};
use plugin_proto::{
    ApiSurfaceRef, Frame, HEARTBEAT_MSG, PROTOCOL_VERSION, ProtoError, ToolDef, check_protocol,
    read_frame, write_frame,
};

use crate::capability::{self, CAPABILITIES};
use contract::config::OrcaEnv;

pub const SOCKET_ENV: &str = "ORCA_PLUGIN_SOCKET";

pub const ORCA_BIN_ENV: &str = "ORCA_BIN";

#[derive(Debug, Clone)]
pub struct Handshake {
    pub software: String,
    pub semver: String,
    pub manifest: Vec<ToolDef>,
    pub backends: Vec<JsonRpcValue>,
    pub schema: JsonRpcValue,
    pub api_surfaces: Vec<ApiSurfaceRef>,
}

pub fn handshake<S: Read + Write>(stream: &mut S, capabilities: &[&str]) -> Result<Handshake> {
    let hello = read_frame(stream)
        .context("reading plugin Hello")?
        .ok_or_else(|| {
            crate::HandshakeReason::CrashedOnStart
                .tag(&anyhow!("plugin closed the socket before Hello"))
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
            .tag(&anyhow!("first plugin frame was not Hello")));
    };
    if let Err(incompatible) = check_protocol(&protocol) {
        return Err(crate::HandshakeReason::ProtocolMismatch
            .tag(&anyhow!(incompatible).context(format!("plugin '{plugin}'"))));
    }
    if inventory_count != manifest.len() {
        bail!(
            "plugin '{plugin}' links {inventory_count} tools but advertises {}; refusing to load",
            manifest.len()
        );
    }
    write_frame(
        stream,
        &Frame::Welcome {
            protocol: PROTOCOL_VERSION.to_owned(),
            capabilities: capabilities.iter().map(ToString::to_string).collect(),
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
        self.error
            .as_ref()
            .map(|e| -> &(dyn std::error::Error + 'static) { e })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CapCaller<'a> {
    pub principal: &'a str,
    pub inv: Option<&'a spec::surfaces::Invocation>,
    pub idle: Duration,
}

pub fn invoke_on<S: Read + Write>(
    stream: &mut S,
    id: u64,
    tool: &str,
    args: JsonRpcValue,
    caller: CapCaller<'_>,
) -> Result<JsonRpcValue> {
    let inv = caller.inv;
    write_frame(
        stream,
        &Frame::Invoke {
            id,
            tool: tool.to_owned(),
            args,
            caller: inv
                .filter(|i| !i.is_system())
                .map(|i| crate::wire_caller(i.caller())),
            call_chain: inv.map(|i| i.call_chain().to_vec()).unwrap_or_default(),
        },
    )
    .with_context(|| format!("sending Invoke for '{tool}'"))?;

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
            } if rid == id => return tool_result(ok, value, error, error_kind),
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
                relay_streaming_cap(stream, cap_id, &cap, args, caller)?;
            }
            Frame::Cap {
                id: cap_id,
                cap,
                args,
                ..
            } => {
                let reply = cap_reply(cap_id, run_cap(&cap, args, caller))?;
                write_frame(stream, &reply)
                    .with_context(|| format!("answering capability '{cap}'"))?;
            }
            Frame::Log { level, msg, .. } => forward_plugin_log(&level, &msg),
            Frame::Result { .. }
            | Frame::Hello { .. }
            | Frame::Welcome { .. }
            | Frame::Invoke { .. }
            | Frame::CapResult { .. }
            | Frame::CapStreamChunk { .. }
            | Frame::CapStreamEnd { .. }
            | Frame::SurfaceGet { .. }
            | Frame::Surface { .. }
            | Frame::Shutdown => {}
        }
    }
}

fn tool_result(
    ok: bool,
    value: JsonRpcValue,
    error: Option<String>,
    error_kind: Option<String>,
) -> Result<JsonRpcValue> {
    if ok {
        return Ok(value);
    }
    Err(ToolFailed {
        message: error.unwrap_or_else(|| "unknown error".into()),
        kind: error_kind.and_then(|k| serde_json::from_value(JsonRpcValue::String(k)).ok()),
        error: serde_json::from_value(value).ok(),
    }
    .into())
}

fn forward_plugin_log(level: &str, msg: &str) {
    if msg == HEARTBEAT_MSG {
        return;
    }
    match level {
        "error" => tracing::error!(target: "plugin", "{msg}"),
        "warn" => tracing::warn!(target: "plugin", "{msg}"),
        "debug" | "trace" => tracing::debug!(target: "plugin", "{msg}"),
        _ => tracing::info!(target: "plugin", "{msg}"),
    }
}

fn relay_streaming_cap<S: Read + Write>(
    stream: &mut S,
    cap_id: u64,
    cap: &str,
    args: JsonRpcValue,
    caller: CapCaller<'_>,
) -> Result<()> {
    let mut sink_err: Option<anyhow::Error> = None;
    let result = {
        let sink_err = &mut sink_err;
        capability::handle_cap_stream(
            cap,
            args,
            caller.principal,
            caller.idle,
            &mut |seq, data| {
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
            },
        )
    };
    if let Some(e) = sink_err {
        return Err(e).with_context(|| format!("streaming capability '{cap}'"));
    }
    let end = match result {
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
    write_frame(stream, &end).with_context(|| format!("ending streaming capability '{cap}'"))
}

fn run_cap(cap: &str, args: JsonRpcValue, caller: CapCaller<'_>) -> Result<JsonRpcValue> {
    let CapCaller { principal, inv, .. } = caller;
    if cap == capability::API_CALL {
        capability::handle_api_call(args, principal, inv)
    } else if cap == plugin_toolkit::abi::TOOL_CALL {
        crate::tool_call::handle(args, principal, inv)
    } else if crate::privileged::is_privileged_cap(cap) {
        crate::privileged::handle_privileged(cap, args, principal, inv)
    } else {
        capability::handle_cap(cap, args, principal)
    }
}

fn cap_reply(cap_id: u64, result: Result<JsonRpcValue>) -> Result<Frame> {
    let e = match result {
        Ok(value) => {
            return Ok(Frame::CapResult {
                id: cap_id,
                ok: true,
                value,
                error: None,
                error_kind: None,
            });
        }
        Err(e) => e,
    };
    Ok(match e.downcast::<capability::PlannedCall>() {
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
            value: JsonRpcValue::Null,
            error: Some(e.to_string()),
            error_kind: e
                .downcast_ref::<capability::HttpCapError>()
                .and_then(|h| h.kind)
                .map(Into::into),
        },
    })
}

pub fn surface_get_on<S: Read + Write>(stream: &mut S, id: u64, name: &str) -> Result<String> {
    write_frame(
        stream,
        &Frame::SurfaceGet {
            id,
            name: name.to_owned(),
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
            other @ (Frame::Surface { .. }
            | Frame::Hello { .. }
            | Frame::Welcome { .. }
            | Frame::Invoke { .. }
            | Frame::Result { .. }
            | Frame::Cap { .. }
            | Frame::CapResult { .. }
            | Frame::CapStreamChunk { .. }
            | Frame::CapStreamEnd { .. }
            | Frame::SurfaceGet { .. }
            | Frame::Shutdown) => bail!("api surface '{name}': unexpected frame {other:?}"),
        }
    }
}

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
        return Err(crate::HandshakeReason::IdMismatch.tag(&anyhow!(
            "plugin declared id '{declared}' but orca is loading it as '{expected_id}' \
             — refusing (id mismatch or tampering)"
        )));
    }
    Ok(expected_id.to_owned())
}

#[derive(Debug)]
pub struct PluginProcess {
    pub software: String,
    pub semver: String,
    pub manifest: Vec<ToolDef>,
    pub backends: Vec<JsonRpcValue>,
    pub schema: JsonRpcValue,
    pub api_surfaces: Vec<ApiSurfaceRef>,
    exe: PathBuf,
    env: OrcaEnv,
    session: Mutex<Session>,
    gate: SessionGate,
    idle_timeout: Duration,
    max_invoke: Duration,
    session_wait: Duration,
    drain_grace: Duration,
    next_id: AtomicU64,
}

const DRAIN_GRACE: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
struct SessionGate {
    busy: Mutex<bool>,
    freed: Condvar,
}

struct SessionGuard<'a> {
    session: MutexGuard<'a, Session>,
    gate: &'a SessionGate,
}

impl std::ops::Deref for SessionGuard<'_> {
    type Target = Session;

    fn deref(&self) -> &Session {
        &self.session
    }
}

impl std::ops::DerefMut for SessionGuard<'_> {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.session
    }
}

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        *self
            .gate
            .busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = false;
        self.gate.freed.notify_one();
    }
}

fn log_teardown_failure<T, E: std::fmt::Display>(step: &str, result: std::result::Result<T, E>) {
    if let Err(e) = result {
        tracing::debug!(step, "plugin teardown step failed: {e}");
    }
}

#[derive(Debug)]
struct Session {
    child: Child,
    relay: RelayHandle,
    stream: std::os::unix::net::UnixStream,
    state: SessionState,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SessionState {
    Healthy,
    Stale(u64),
    Broken,
}

impl Session {
    fn stop(&mut self) {
        log_teardown_failure("shutdown", write_frame(&mut self.stream, &Frame::Shutdown));
        log_teardown_failure("kill", self.child.kill());
        log_teardown_failure("wait", self.child.wait());
        self.relay.abort();
    }
}

impl PluginProcess {
    pub fn spawn(exe: &Path, expected_id: &str, env: &OrcaEnv) -> Result<Self> {
        let (child, relay, stream, hs, principal) = start(exe, expected_id, env)?;
        tracing::info!(
            plugin = %principal,
            version = %hs.semver,
            tools = hs.manifest.len(),
            backends = hs.backends.len(),
            "spawned out-of-process plugin"
        );

        Ok(Self {
            software: principal,
            semver: hs.semver,
            manifest: hs.manifest,
            backends: hs.backends,
            schema: hs.schema,
            api_surfaces: hs.api_surfaces,
            exe: exe.to_path_buf(),
            session: Mutex::new(Session {
                child,
                relay,
                stream,
                state: SessionState::Healthy,
            }),
            gate: SessionGate::default(),
            idle_timeout: env.plugin_idle_timeout,
            max_invoke: env.plugin_max_invoke,
            session_wait: env.plugin_permit_wait,
            env: env.clone(),
            drain_grace: DRAIN_GRACE,
            next_id: AtomicU64::new(1),
        })
    }

    pub fn invoke(
        &self,
        tool: &str,
        args: JsonRpcValue,
        inv: Option<&spec::surfaces::Invocation>,
    ) -> Result<JsonRpcValue> {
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
        session.state = SessionState::Broken;
        let mut stream = Ceiling {
            stream: &mut session.stream,
            idle: self.idle_timeout,
            deadline: Instant::now() + self.max_invoke,
        };
        let deadline = stream.deadline;
        let result = crate::ws::with_invoke_deadline(deadline, || {
            invoke_on(
                &mut stream,
                id,
                tool,
                args,
                CapCaller {
                    principal: &self.software,
                    inv,
                    idle: self.idle_timeout,
                },
            )
        });
        session.state = match &result {
            Ok(_) => SessionState::Healthy,
            Err(e) if e.is::<ToolFailed>() => SessionState::Healthy,
            Err(e) if is_ceiling(e) => {
                tracing::warn!(plugin = %self.software, "invoke hit its ceiling; killing the plugin");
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

    fn lock_session(&self) -> Result<SessionGuard<'_>> {
        let busy = self
            .gate
            .busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (mut busy, waited) = self
            .gate
            .freed
            .wait_timeout_while(busy, self.session_wait, |busy| *busy)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() && *busy {
            bail!(
                "plugin '{}' busy: timed out after {:?} waiting for its session",
                self.software,
                self.session_wait
            );
        }
        *busy = true;
        drop(busy);
        let session = self.session.lock().unwrap_or_else(|poisoned| {
            self.session.clear_poison();
            let mut session = poisoned.into_inner();
            session.state = SessionState::Broken;
            session
        });
        Ok(SessionGuard {
            session,
            gate: &self.gate,
        })
    }

    fn respawn(&self, session: &mut Session) -> Result<()> {
        tracing::warn!(plugin = %self.software, "respawning plugin after a broken session");
        utils::latency::note_plugin_restart();
        session.stop();
        crate::ws::drop_sessions(&self.software);
        let (child, relay, stream, hs, _) = start(&self.exe, &self.software, &self.env)
            .with_context(|| format!("respawning plugin '{}'", self.software))?;
        let mut fresh = Session {
            child,
            relay,
            stream,
            state: SessionState::Broken,
        };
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
            let software = self.software.clone();
            let addr = std::ptr::from_ref(self).addr();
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

fn io_error_of<'a>(c: &'a (dyn std::error::Error + 'static)) -> Option<&'a std::io::Error> {
    if let Some(ProtoError::Io(io)) = c.downcast_ref::<ProtoError>() {
        Some(io)
    } else {
        c.downcast_ref::<std::io::Error>()
    }
}

fn is_ceiling(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        io_error_of(c)
            .and_then(|io| io.get_ref())
            .is_some_and(<dyn std::error::Error + Send + Sync + 'static>::is::<CeilingHit>)
    })
}

fn is_idle_timeout(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        io_error_of(c).is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        })
    })
}

fn drain(stream: &mut std::os::unix::net::UnixStream, stale: u64, grace: Duration) -> Result<()> {
    let deadline = Instant::now() + grace;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            bail!("no Result for invoke {stale} within {grace:?}");
        }
        stream.set_read_timeout(Some(left))?;
        match read_frame(stream)?.ok_or_else(|| anyhow!("plugin closed the socket"))? {
            Frame::Result { id, .. } if id == stale => return Ok(()),
            Frame::Cap { cap, .. } => bail!("abandoned invoke {stale} requested '{cap}'"),
            Frame::Result { .. }
            | Frame::Hello { .. }
            | Frame::Welcome { .. }
            | Frame::Invoke { .. }
            | Frame::CapResult { .. }
            | Frame::CapStreamChunk { .. }
            | Frame::CapStreamEnd { .. }
            | Frame::SurfaceGet { .. }
            | Frame::Surface { .. }
            | Frame::Log { .. }
            | Frame::Shutdown => {}
        }
    }
}

fn start(
    exe: &Path,
    expected_id: &str,
    env: &OrcaEnv,
) -> Result<(
    Child,
    RelayHandle,
    std::os::unix::net::UnixStream,
    Handshake,
    String,
)> {
    let (mut child, relay, mut stream) = launch(exe, env, |cmd| {
        if let Ok(orca_bin) = utils::path::privileged_exe() {
            cmd.env(ORCA_BIN_ENV, orca_bin);
        }
        for (k, v) in contract::plugin_instrument::env_for(expected_id) {
            cmd.env(k, v);
        }
    })?;

    let bound = handshake(&mut stream, CAPABILITIES).and_then(|hs| {
        let principal = resolve_principal(expected_id, &hs.software)
            .with_context(|| format!("plugin binary {} handshake identity", exe.display()))?;
        Ok((hs, principal))
    });
    let (hs, principal) = match bound {
        Ok(b) => b,
        Err(e) => {
            log_teardown_failure("kill", child.kill());
            log_teardown_failure("wait", child.wait());
            relay.abort();
            return Err(e);
        }
    };
    Ok((child, relay, stream, hs, principal))
}

pub fn probe(exe: &Path, env: &OrcaEnv) -> Result<Handshake> {
    let (mut child, relay, mut stream) = launch(exe, env, |_| {})?;
    let hs = handshake(&mut stream, &[]);
    log_teardown_failure("shutdown", write_frame(&mut stream, &Frame::Shutdown));
    log_teardown_failure("kill", child.kill());
    log_teardown_failure("wait", child.wait());
    relay.abort();
    hs
}

fn launch(
    exe: &Path,
    env: &OrcaEnv,
    configure: impl FnOnce(&mut Command),
) -> Result<(Child, RelayHandle, std::os::unix::net::UnixStream)> {
    let (rendezvous, listener) = bind_rendezvous(private_socket_dir()?, "s.sock")?;
    let sock_path = rendezvous.sock.clone();

    let mut cmd = utils::command::new(exe);
    cmd.env_clear();
    cmd.envs(env.plugin_child_env().into_vars());
    cmd.env(SOCKET_ENV, &sock_path);
    cmd.stderr(std::process::Stdio::piped());
    configure(&mut cmd);
    let spawned = cmd
        .spawn()
        .with_context(|| format!("spawning plugin executable {}", exe.display()));
    let accepted = spawned.and_then(|mut child| {
        let relay = match spawn_relay(&mut child) {
            Ok(relay) => relay,
            Err(e) => {
                log_teardown_failure("kill", child.kill());
                log_teardown_failure("wait", child.wait());
                return Err(e);
            }
        };
        let stream = listener
            .accept()
            .map(|(stream, _addr)| stream)
            .with_context(|| format!("accepting connection from plugin {}", exe.display()))
            .and_then(|stream| {
                verify_peer(&stream, child.id())
                    .with_context(|| format!("plugin {} session peer", exe.display()))?;
                Ok(stream)
            });
        match stream {
            Ok(stream) => Ok((child, relay, stream)),
            Err(e) => {
                log_teardown_failure("kill", child.kill());
                log_teardown_failure("wait", child.wait());
                relay.abort();
                Err(e)
            }
        }
    });
    drop(rendezvous);
    accepted
}

#[derive(Debug)]
struct RelayHandle(tokio::task::JoinHandle<()>);

impl RelayHandle {
    fn abort(&self) {
        self.0.abort();
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        self.0.abort();
    }
}

const MAX_RELAY_LINE: usize = 8 * 1024;
const RELAY_READ: usize = 1024;
const RELAY_BACKLOG: usize = 256;

#[derive(Clone)]
struct RelayChannel {
    tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    dropped: std::sync::Arc<AtomicU64>,
}

trait RelaySink {
    fn emit(&mut self, chunk: Vec<u8>) -> impl Future<Output = std::io::Result<()>> + Send;
}

impl RelaySink for RelayChannel {
    async fn emit(&mut self, chunk: Vec<u8>) -> std::io::Result<()> {
        use tokio::sync::mpsc::error::TrySendError;
        match self.tx.try_send(chunk) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(TrySendError::Closed(_)) => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }
}

fn relay_channel_on(
    runtime: &tokio::runtime::Runtime,
    to: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
) -> RelayChannel {
    let (tx, rx) = tokio::sync::mpsc::channel(RELAY_BACKLOG);
    let dropped = std::sync::Arc::new(AtomicU64::new(0));
    runtime.spawn(write_relayed(rx, std::sync::Arc::clone(&dropped), to));
    RelayChannel { tx, dropped }
}

fn stderr_relay_channel() -> Result<RelayChannel> {
    static CHANNEL: std::sync::OnceLock<RelayChannel> = std::sync::OnceLock::new();
    let runtime = capability::cap_runtime()?;
    Ok(CHANNEL
        .get_or_init(|| relay_channel_on(runtime, tokio::io::stderr()))
        .clone())
}

async fn write_relayed(
    mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    dropped: std::sync::Arc<AtomicU64>,
    mut to: impl tokio::io::AsyncWrite + Unpin,
) {
    use tokio::io::AsyncWriteExt as _;
    while let Some(chunk) = rx.recv().await {
        if to.write_all(&chunk).await.is_err() {
            continue;
        }
        if rx.is_empty() {
            let lost = dropped.swap(0, Ordering::Relaxed);
            if lost > 0 {
                to.write_all(format!("{lost} stderr lines dropped\n").as_bytes())
                    .await
                    .ok();
            }
        }
    }
}

fn spawn_relay(child: &mut Child) -> Result<RelayHandle> {
    let stderr = child.stderr.take().context("plugin stderr was not piped")?;
    let runtime = capability::cap_runtime()?;
    let channel = stderr_relay_channel()?;
    let _reactor = runtime.enter();
    let pipe = tokio::net::unix::pipe::Receiver::from_owned_fd(stderr.into())
        .context("registering plugin stderr with the I/O runtime")?;
    Ok(RelayHandle(runtime.spawn(relay_redacted(pipe, channel))))
}

async fn relay_redacted(mut from: impl tokio::io::AsyncRead + Unpin, mut to: impl RelaySink) {
    use tokio::io::AsyncReadExt as _;
    let mut pending = Vec::with_capacity(RELAY_READ);
    loop {
        let filled = pending.len();
        pending.resize((filled + RELAY_READ).min(MAX_RELAY_LINE), 0);
        let read = match pending.get_mut(filled..) {
            Some(spare) => from.read(spare).await.unwrap_or(0),
            None => 0,
        };
        pending.truncate(filled + read);
        if read == 0 {
            emit_redacted(&pending, &mut to).await.ok();
            return;
        }
        let complete = pending.iter().rposition(|&b| b == b'\n').map(|i| i + 1);
        let emitted = match complete {
            Some(end) => emit_redacted(pending.get(..end).unwrap_or_default(), &mut to)
                .await
                .map(|()| end),
            None if pending.len() == MAX_RELAY_LINE => emit_redacted(&pending, &mut to)
                .await
                .map(|()| pending.len()),
            None => Ok(0),
        };
        let Ok(emitted) = emitted else { return };
        pending.drain(..emitted);
        if pending.capacity() > RELAY_READ && pending.len() < RELAY_READ {
            pending.shrink_to(RELAY_READ);
        }
    }
}

async fn emit_redacted(bytes: &[u8], to: &mut impl RelaySink) -> std::io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    to.emit(
        scrub::redacted(&String::from_utf8_lossy(bytes))
            .into_owned()
            .into_bytes(),
    )
    .await
}

fn private_socket_dir() -> Result<PathBuf> {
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
        Err(e) => {
            return Err(e).with_context(|| format!("creating plugin socket dir {}", dir.display()));
        }
    }
    let meta = std::fs::symlink_metadata(dir)
        .with_context(|| format!("inspecting plugin socket dir {}", dir.display()))?;
    let euid = nix::unistd::geteuid().as_raw();
    if !meta.file_type().is_dir()
        || meta.uid() != euid
        || meta.permissions().mode() & 0o777 != 0o700
    {
        bail!(
            "plugin socket dir {} is not a 0700 directory owned by uid {euid} — refusing",
            dir.display()
        );
    }
    Ok(())
}

struct Rendezvous {
    dir: PathBuf,
    sock: PathBuf,
}

impl Drop for Rendezvous {
    fn drop(&mut self) {
        log_teardown_failure("remove socket", std::fs::remove_file(&self.sock));
        log_teardown_failure("remove socket dir", std::fs::remove_dir(&self.dir));
    }
}

fn bind_rendezvous(
    dir: PathBuf,
    name: &str,
) -> Result<(Rendezvous, std::os::unix::net::UnixListener)> {
    let rendezvous = Rendezvous {
        sock: dir.join(name),
        dir,
    };
    log_teardown_failure(
        "remove stale socket",
        std::fs::remove_file(&rendezvous.sock),
    );
    let listener = std::os::unix::net::UnixListener::bind(&rendezvous.sock)
        .with_context(|| format!("binding plugin socket {}", rendezvous.sock.display()))?;
    Ok((rendezvous, listener))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn verify_peer(stream: &std::os::unix::net::UnixStream, child_pid: u32) -> Result<()> {
    let cred = nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials)
        .context("SO_PEERCRED")?;
    check_peer_pid(cred.pid(), child_pid)
}

#[cfg(target_vendor = "apple")]
fn verify_peer(stream: &std::os::unix::net::UnixStream, child_pid: u32) -> Result<()> {
    let pid = nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::LocalPeerPid)
        .context("LOCAL_PEERPID")?;
    check_peer_pid(pid, child_pid)
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn verify_peer(_stream: &std::os::unix::net::UnixStream, _child_pid: u32) -> Result<()> {
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn check_peer_pid(peer_pid: i32, child_pid: u32) -> Result<()> {
    if u32::try_from(peer_pid).ok() != Some(child_pid) {
        bail!("connection came from pid {peer_pid}, not the spawned plugin pid {child_pid}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_IDLE: Duration = Duration::from_mins(5);
    use plugin_proto::session::serve;
    use serde_json::json;
    use std::os::unix::net::UnixStream;
    use std::thread;

    #[test]
    fn plugin_stderr_is_relayed_redacted() {
        let token = "ghp_abcdefghijklmnopqrstuvwxyz0123";
        let raw = format!("plugin panicked holding {token}\nsecond line\n");
        let mut relayed = Vec::new();
        block_on_relay(relay_redacted(raw.as_bytes(), WriterSink(&mut relayed)));
        let relayed = String::from_utf8_lossy(&relayed);
        assert!(!relayed.contains(token), "{relayed}");
        assert!(relayed.contains("second line"), "{relayed}");
    }

    fn block_on_relay(relay: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(relay);
    }

    struct WriterSink<W>(W);

    impl<W: tokio::io::AsyncWrite + Unpin + Send> RelaySink for WriterSink<W> {
        async fn emit(&mut self, chunk: Vec<u8>) -> std::io::Result<()> {
            use tokio::io::AsyncWriteExt as _;
            self.0.write_all(&chunk).await
        }
    }

    #[derive(Default)]
    struct ChunkSink {
        chunks: Vec<Vec<u8>>,
    }

    impl RelaySink for &mut ChunkSink {
        async fn emit(&mut self, chunk: Vec<u8>) -> std::io::Result<()> {
            self.chunks.push(chunk);
            Ok(())
        }
    }

    #[test]
    fn a_newline_free_flood_is_relayed_in_capped_redacted_chunks() {
        let token = "ghp_abcdefghijklmnopqrstuvwxyz0123";
        let mut raw = token.as_bytes().to_vec();
        raw.resize(1024 * 1024, b'a');
        let mut sink = ChunkSink::default();
        block_on_relay(relay_redacted(raw.as_slice(), &mut sink));
        assert!(
            sink.chunks.len() >= raw.len() / MAX_RELAY_LINE,
            "{}",
            sink.chunks.len()
        );
        assert!(sink.chunks.iter().all(|c| c.len() <= MAX_RELAY_LINE));
        let first = String::from_utf8_lossy(&sink.chunks[0]);
        assert!(!first.contains(token), "{first}");
    }

    #[test]
    fn a_stalled_writer_drops_and_counts_instead_of_blocking_the_cap_runtime() {
        use tokio::io::AsyncReadExt as _;
        let runtime = capability::cap_runtime().unwrap();
        let (writer, mut reader) = tokio::io::duplex(64);
        let channel = relay_channel_on(runtime, writer);
        let flood = "line\n".repeat(RELAY_BACKLOG * 64);
        let relays: Vec<_> = (0..4)
            .map(|_| {
                runtime.spawn(relay_redacted(
                    std::io::Cursor::new(flood.clone()),
                    channel.clone(),
                ))
            })
            .collect();
        for relay in relays {
            capability::run_on_cap_runtime(relay).unwrap().unwrap();
        }
        assert_eq!(capability::run_on_cap_runtime(async { 7 }).unwrap(), 7);
        assert!(channel.dropped.load(Ordering::Relaxed) > 0);
        let drained = capability::run_on_cap_runtime(async move {
            let mut seen = Vec::new();
            let mut buf = [0u8; 4096];
            while !String::from_utf8_lossy(&seen).contains("stderr lines dropped") {
                let read = reader.read(&mut buf).await.unwrap();
                seen.extend_from_slice(buf.get(..read).unwrap_or_default());
            }
            seen
        })
        .unwrap();
        assert!(String::from_utf8_lossy(&drained).contains("stderr lines dropped"));
    }

    struct DropSignal(Option<tokio::sync::oneshot::Sender<()>>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                tx.send(()).ok();
            }
        }
    }

    fn spawn_watched_relay(child: &mut Child) -> (RelayHandle, tokio::sync::oneshot::Receiver<()>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let stderr = child.stderr.take().unwrap();
        let runtime = capability::cap_runtime().unwrap();
        let channel = stderr_relay_channel().unwrap();
        let _reactor = runtime.enter();
        let pipe = tokio::net::unix::pipe::Receiver::from_owned_fd(stderr.into()).unwrap();
        let signal = DropSignal(Some(tx));
        let relay = runtime.spawn(async move {
            let _signal = signal;
            relay_redacted(pipe, channel).await;
        });
        (RelayHandle(relay), rx)
    }

    fn assert_relay_aborted(relay: &RelayHandle, dropped: tokio::sync::oneshot::Receiver<()>) {
        let aborted = relay.0.abort_handle();
        capability::run_on_cap_runtime(dropped).unwrap().unwrap();
        assert!(aborted.is_finished());
    }

    fn spawn_grandchild_holding_stderr() -> Child {
        use std::os::unix::process::CommandExt as _;
        utils::command::new("sh")
            .args(["-c", "sleep 5 & echo started >&2; wait"])
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    fn kill_group(pid: u32) {
        utils::command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status()
            .unwrap();
    }

    #[test]
    fn stopping_a_session_aborts_a_relay_held_open_by_a_grandchild() {
        let mut child = spawn_grandchild_holding_stderr();
        let pid = child.id();
        let (relay, dropped) = spawn_watched_relay(&mut child);
        let (stream, _peer) = UnixStream::pair().unwrap();
        let mut session = Session {
            child,
            relay,
            stream,
            state: SessionState::Healthy,
        };
        session.stop();
        assert_relay_aborted(&session.relay, dropped);
        kill_group(pid);
    }

    #[test]
    fn dropping_a_session_without_stop_aborts_its_relay() {
        let mut child = spawn_grandchild_holding_stderr();
        let pid = child.id();
        let (relay, dropped) = spawn_watched_relay(&mut child);
        let (stream, _peer) = UnixStream::pair().unwrap();
        drop(Session {
            child,
            relay,
            stream,
            state: SessionState::Healthy,
        });
        let finished = capability::run_on_cap_runtime(dropped).unwrap();
        assert!(finished.is_ok());
        kill_group(pid);
    }

    fn fake_hello() -> Frame {
        Frame::Hello {
            protocol: PROTOCOL_VERSION.into(),
            plugin: "fake".into(),
            version: "0.1.0".into(),
            manifest: vec![],
            backends: vec![],
            schema: JsonRpcValue::Null,
            api_surfaces: Vec::new(),
            inventory_count: 0,
        }
    }

    #[test]
    fn private_socket_dir_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        if crate::fake_plugin_socket().is_some() {
            return;
        }
        let dir = private_socket_dir().unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        std::fs::remove_dir(&dir).unwrap();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn bind_failure_removes_socket_dir() {
        if crate::fake_plugin_socket().is_some() {
            return;
        }
        let dir = private_socket_dir().unwrap();
        let res = bind_rendezvous(dir.clone(), &"s".repeat(200));
        assert!(res.is_err());
        assert!(!dir.exists(), "socket dir left behind: {dir:?}");
    }

    #[test]
    fn rendezvous_drop_removes_socket_and_dir() {
        if crate::fake_plugin_socket().is_some() {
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
    fn handshake_reads_surface_and_sends_welcome() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            write_frame(&mut s, &fake_hello()).unwrap();
            read_frame(&mut s).unwrap().unwrap()
        });

        let hs = handshake(&mut orca_end, CAPABILITIES).unwrap();
        assert_eq!(hs.software, "fake");
        assert_eq!(hs.semver, "0.1.0");

        let f = plugin.join().unwrap();
        let Frame::Welcome {
            protocol,
            capabilities,
        } = &f
        else {
            panic!("expected Welcome, got {f:?}");
        };
        assert_eq!(protocol, PROTOCOL_VERSION);
        assert!(capabilities.contains(&"db.op".to_owned()));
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
                panic!("fake_hello is a Hello");
            };
            let refs = vec![ApiSurfaceRef {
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
                    inventory_count: 0,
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
                    protocol: "1.0".into(),
                    plugin: "fake".into(),
                    version: "0.1.0".into(),
                    manifest: vec![],
                    backends: vec![],
                    schema: JsonRpcValue::Null,
                    api_surfaces: Vec::new(),
                    inventory_count: 0,
                },
            )
            .unwrap();
        });
        let err = handshake(&mut orca_end, CAPABILITIES).unwrap_err();
        assert_eq!(
            err.downcast_ref::<crate::HandshakeReason>(),
            Some(&crate::HandshakeReason::ProtocolMismatch)
        );
        let msg = format!("{err:#}");
        assert!(
            msg.contains(&format!(
                "plugin 'fake': incompatible protocol: peer speaks 1.0, this side speaks {PROTOCOL_VERSION}"
            )),
            "got: {msg}"
        );
    }

    fn handshake_with_inventory(inventory_count: usize) -> Result<Handshake> {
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
        let err = handshake_with_inventory(5).unwrap_err().to_string();
        assert!(err.contains("links 5 tools but advertises 0"), "got: {err}");
    }

    #[test]
    fn handshake_accepts_matching_inventory_count() {
        handshake_with_inventory(0).unwrap();
    }

    #[test]
    fn handshake_refuses_hello_without_inventory_count() {
        let (mut plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let mut hello = serde_json::to_value(fake_hello()).unwrap();
        hello.as_object_mut().unwrap().remove("inventory_count");
        let body = serde_json::to_vec(&hello).unwrap();
        plugin_end
            .write_all(&u32::try_from(body.len()).unwrap().to_le_bytes())
            .unwrap();
        plugin_end.write_all(&body).unwrap();
        let err = handshake(&mut orca_end, CAPABILITIES).unwrap_err();
        assert!(
            format!("{err:#}").contains("inventory_count"),
            "got: {err:#}"
        );
    }

    #[test]
    fn invoke_echoes_tool_result() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            serve(plugin_end, &fake_hello(), |tool, args, _caps| {
                if tool == "echo" {
                    Ok(args)
                } else {
                    Err(format!("no such tool: {tool}"))
                }
            })
        });

        let hs = handshake(&mut orca_end, CAPABILITIES).unwrap();
        assert_eq!(hs.software, "fake");

        let out = invoke_on(
            &mut orca_end,
            1,
            "echo",
            json!({"n": 7}),
            CapCaller {
                principal: "fake",
                inv: None,
                idle: TEST_IDLE,
            },
        )
        .unwrap();
        assert_eq!(out, json!({"n": 7}));

        let err = invoke_on(
            &mut orca_end,
            2,
            "missing",
            JsonRpcValue::Null,
            CapCaller {
                principal: "fake",
                inv: None,
                idle: TEST_IDLE,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("no such tool"), "got: {err}");

        write_frame(&mut orca_end, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[test]
    fn invoke_services_log_and_cap_before_result() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let f = read_frame(&mut s).unwrap().unwrap();
            let Frame::Invoke { id, tool, .. } = &f else {
                panic!("expected Invoke, got {f:?}");
            };
            assert_eq!(tool, "work");
            let inv_id = *id;
            for level in ["error", "warn", "debug", "trace", "info", "other"] {
                write_frame(
                    &mut s,
                    &Frame::Log {
                        level: level.into(),
                        msg: format!("hello from {level}"),
                        fields: JsonRpcValue::Null,
                    },
                )
                .unwrap();
            }
            write_frame(
                &mut s,
                &Frame::Cap {
                    id: 99,
                    cap: "does.not.exist".into(),
                    args: JsonRpcValue::Null,
                    invoke: None,
                },
            )
            .unwrap();
            let reply = read_frame(&mut s).unwrap().unwrap();
            let Frame::CapResult { id, ok, error, .. } = &reply else {
                panic!("expected CapResult, got {reply:?}");
            };
            assert_eq!(*id, 99);
            assert!(!ok);
            assert!(error.as_ref().unwrap().contains("unknown capability"));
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

        let out = invoke_on(
            &mut orca_end,
            42,
            "work",
            JsonRpcValue::Null,
            CapCaller {
                principal: "p",
                inv: None,
                idle: TEST_IDLE,
            },
        )
        .unwrap();
        assert_eq!(out, json!({"done": true}));
        plugin.join().unwrap();
    }

    #[test]
    fn a_cap_for_another_invoke_is_rejected() {
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            drop(read_frame(&mut s).unwrap().unwrap());
            write_frame(
                &mut s,
                &Frame::Cap {
                    id: 0,
                    cap: "db.op".into(),
                    args: JsonRpcValue::Null,
                    invoke: Some(41),
                },
            )
            .unwrap();
            s
        });
        let err = invoke_on(
            &mut orca_end,
            42,
            "work",
            JsonRpcValue::Null,
            CapCaller {
                principal: "p",
                inv: None,
                idle: TEST_IDLE,
            },
        )
        .unwrap_err();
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
            let f = read_frame(&mut s).unwrap().unwrap();
            let Frame::Invoke { id, caller, .. } = &f else {
                panic!("expected Invoke, got {f:?}");
            };
            let (id, caller) = (*id, caller.clone());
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
        let out = invoke_on(
            &mut orca_end,
            1,
            "who",
            JsonRpcValue::Null,
            CapCaller {
                principal: "p",
                inv: Some(&alice),
                idle: TEST_IDLE,
            },
        )
        .unwrap();
        assert_eq!(out["username"], "alice");
        plugin.join().unwrap();
    }

    fn invocation(username: &str, role: &str) -> spec::surfaces::Invocation {
        let mut ctx =
            contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()));
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: format!("u-{username}"),
            username: username.into(),
            role: role.into(),
            can_mutate: true,
        }));
        spec::surfaces::Invocation::from_ctx(&ctx).unwrap()
    }

    fn api_call_reply(
        inv: Option<&spec::surfaces::Invocation>,
        call: JsonRpcValue,
    ) -> (bool, String) {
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
                    value: JsonRpcValue::Null,
                    error: None,
                    error_kind: None,
                },
            )
            .unwrap();
            (ok, error.unwrap_or_default())
        });
        invoke_on(
            &mut orca_end,
            1,
            "apip.tool",
            JsonRpcValue::Null,
            CapCaller {
                principal: "apip",
                inv,
                idle: TEST_IDLE,
            },
        )
        .unwrap();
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
                    "policy": {"role": "admin", "core_planned": false, "data_mutation": false, "local_only": false},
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
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            let f = read_frame(&mut s).unwrap().unwrap();
            let Frame::Invoke { id: inv_id, .. } = &f else {
                panic!("expected Invoke, got {f:?}");
            };
            let inv_id = *inv_id;
            write_frame(
                &mut s,
                &Frame::Cap {
                    id: 7,
                    cap: "http.stream".into(),
                    args: json!("not an object"),
                    invoke: None,
                },
            )
            .unwrap();
            let f = read_frame(&mut s).unwrap().unwrap();
            let Frame::CapStreamEnd { id, ok, error } = &f else {
                panic!("expected CapStreamEnd, got {f:?}");
            };
            assert_eq!(*id, 7);
            assert!(!ok);
            assert!(error.as_ref().unwrap().contains("http.stream"));
            write_frame(
                &mut s,
                &Frame::Result {
                    id: inv_id,
                    ok: false,
                    value: JsonRpcValue::Null,
                    error: Some("boom".into()),
                    error_kind: None,
                },
            )
            .unwrap();
        });

        let err = invoke_on(
            &mut orca_end,
            1,
            "streamy",
            JsonRpcValue::Null,
            CapCaller {
                principal: "p",
                inv: None,
                idle: TEST_IDLE,
            },
        )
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
            drop(read_frame(&mut s).unwrap());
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
        let err = invoke_on(
            &mut orca_end,
            3,
            "work",
            JsonRpcValue::Null,
            CapCaller {
                principal: "p",
                inv: None,
                idle: TEST_IDLE,
            },
        )
        .unwrap_err();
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
        let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = plugin_end;
            drop(read_frame(&mut s).unwrap());
        });
        let err = invoke_on(
            &mut orca_end,
            5,
            "work",
            JsonRpcValue::Null,
            CapCaller {
                principal: "p",
                inv: None,
                idle: TEST_IDLE,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("closed the socket"), "got: {err}");
        plugin.join().unwrap();
    }

    #[test]
    fn handshake_errors_when_closed_before_hello() {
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
        if crate::fake_plugin_socket().is_some() {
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

    fn spawn_fake_plugin() -> Option<PluginProcess> {
        if crate::fake_plugin_socket().is_some() {
            return None;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let proc = PluginProcess::spawn(&exe, "loaderfakeplugin", &OrcaEnv::default())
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
            drop(conn.read(&mut req));
            drop(conn.read_to_end(&mut Vec::new()));
        });

        let (mut plugin_end, mut orca_end) = UnixStream::pair().unwrap();
        thread::spawn(move || {
            read_frame(&mut plugin_end).unwrap();
            write_frame(
                &mut plugin_end,
                &Frame::Cap {
                    id: 1,
                    cap: "http.stream".into(),
                    args: capability::complete_args(
                        "http.stream",
                        json!({ "method": "GET", "url": url }),
                    ),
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
            invoke_on(
                &mut stream,
                7,
                "fake.stream",
                json!({}),
                CapCaller {
                    principal: "fake",
                    inv: None,
                    idle: TEST_IDLE,
                },
            )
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
            let _held = wedged.lock_session().unwrap();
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
                }];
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
            let mut reg = crate::registry()
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            let backing = crate::Backing::Process(std::sync::Arc::clone(&proc));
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
                    deploy_target_ids: crate::DeployTargetIds::new(),
                    surfaces: Vec::new(),
                    tool_policies: Vec::new(),
                    surface_tools: Vec::new(),
                },
            );
        }
        proc.session.lock().unwrap().state = SessionState::Broken;
        proc.invoke("loaderfakeplugin.ping", json!({}), None)
            .unwrap_err();
        crate::wait_until(|| !crate::is_loaded("loaderfakeplugin"));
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
