//! Out-of-process plugin entrypoint: the loop a plugin's `main()` runs.
//!
//! A subprocess plugin connects the socket orca handed it (`$ORCA_PLUGIN_SOCKET`),
//! declares its surface with a [`Frame::Hello`], then serves `Invoke → dispatch →
//! Result` until orca sends `Shutdown` (or closes). Tools reach orca's DB/secret
//! services through the capability sink ([`crate::runtime::with_cap_sink`]) — HTTP
//! stays in-process for now (see the reqwest-shedding follow-up).
//!
//! ## Socket-owning thread
//!
//! The loop drives each tool future to completion with the shared reactor's
//! `block_on` on the thread that owns the socket, so a tool's
//! `db_op`/`secret_op` (which read the thread-local cap sink) run on that thread. Combined with orca's serial-dispatch contract
//! (one `Invoke` in flight per plugin), the socket needs no locking beyond the
//! `RefCell` that lets the loop and the cap round-trip share it.
#![cfg(all(feature = "tools", feature = "endpoints"))]
// serve() carries tool args/results as JSON `Value` across the socket — the same
// transport-dynamic boundary as the FFI's `args_json`; typing happens in the
// tools against their schemas. Sanctioned escape hatch, scoped to this seam.
#![allow(clippy::disallowed_types)]

use std::cell::Cell;
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plugin_proto::{
    API_SURFACE_FORMAT, ApiSurfaceRef, Frame, MAX_API_SURFACE_BYTES, MAX_API_SURFACES,
    PROTOCOL_VERSION, ToolDef, VerifiedCaller, protocol_compatible, read_frame, write_frame,
};
use serde_json::Value;

use crate::capsink::{CapSink, CapStreamSink, with_cap_sink, with_cap_stream_sink};
use crate::contract::{CallerIdentity, ToolCtx};
use crate::tool_manifest::{manifest_for_prefixes, minimal_ctx};

/// What a plugin declares about itself when it starts serving. The tool manifest
/// is derived from the linked `#[orca_tool]` inventory filtered to `prefixes`.
#[derive(Default)]
#[non_exhaustive]
pub struct PluginSpec {
    /// Plugin name (== `target_software`).
    pub name: String,
    /// Plugin's own semantic version.
    pub version: String,
    /// Tool namespaces this plugin owns, each trailing-dot included
    /// (e.g. `["proxmox."]`, or `["sonarr.", "radarr."]` for a multi-app plugin).
    pub prefixes: Vec<String>,
    /// The plugin's `backends()` JSON (topology/unit/host_facts/… backends).
    pub backends_json: String,
    /// The plugin's `schemas()` JSON (declared SQL). Empty-decl is fine.
    pub schema_json: String,
    /// Optional hybrid backend dispatch — the subprocess counterpart to the
    /// cdylib hybrid `invoke`'s first arm. Given `(tool, args)` as
    /// `serde_json::Value`, returns `Some(result)` if this call is a bespoke
    /// backend op (e.g. proxmox's `proxmox.__unit.*`), or `None` to fall through
    /// to the `#[orca_tool]` dispatch surface. `None` here means a pure tool
    /// plugin. Same signature as `export_tool_plugin!`'s `backend_dispatch`.
    pub backend_dispatch: Option<BackendDispatch>,
    /// Embedded `orca.api-surface/v1` documents, `(name, body)`, advertised in
    /// the Hello and served on `SurfaceGet`.
    pub api_surfaces: Vec<(String, &'static [u8])>,
}

/// Hybrid backend dispatch: `(tool, args) -> Option<Result<result, error>>`,
/// carrying `serde_json::Value` (the wire's own type — no String hop). A boxed
/// closure so a multi-facet plugin (see [`crate::plugin::Plugin`]) can compose
/// several domains' dispatchers — each capturing its own backend instance — into
/// one. A capture-free `fn` still coerces via `Box::new`, so the single-facet
/// `serve_*_plugin!` macros pass their nested `fn __dispatch` unchanged.
pub type BackendDispatch = Box<dyn Fn(&str, Value) -> Option<std::result::Result<Value, Value>>>;

/// Environment variable orca's supervisor sets to the per-plugin socket path.
pub const SOCKET_ENV: &str = "ORCA_PLUGIN_SOCKET";

/// When set (to any value), [`serve`] prints the plugin's derived tool manifest
/// as JSON to stdout and exits 0 WITHOUT connecting a socket. Lets a plugin be
/// introspected off-orca — the release CI gate runs the built binary with this
/// set and fails if the manifest is empty, catching the linker dead-strip that
/// silently drops a plugin's `#[orca_tool]` inventory when its `[[bin]]` never
/// references its `[lib]` (which is why a tool plugin's `main` force-links its
/// lib via `use <crate> as _;`).
pub const DUMP_MANIFEST_ENV: &str = "ORCA_PLUGIN_DUMP_MANIFEST";

/// When set, [`serve`] prints the plugin's FULL declared surface as JSON and
/// exits 0 — name, version, tools, and the `backends` array carrying each
/// backend's declared `capabilities`.
///
/// [`DUMP_MANIFEST_ENV`] emits only the tool list, so nothing off-orca could see
/// which capabilities a build declares. That is the gap that let unraid rc.9
/// publish declaring `export_write` — a capability that existed only on orca
/// main — and be unloadable on every host in the fleet (#605). A release gate
/// reads this, compares the declared capabilities against those the target orca
/// release implements, and fails before publishing rather than at handshake
/// time on a real host.
///
/// Separate from `DUMP_MANIFEST_ENV` rather than a change to it: plugin CI
/// already parses that output as a bare tool array, and widening it in place
/// would break every existing gate.
pub const DUMP_SURFACE_ENV: &str = "ORCA_PLUGIN_DUMP_SURFACE";

/// The plugin's derived tool manifest, filtered to `prefixes` from the linked
/// `#[orca_tool]` inventory. Shared by the handshake and the [`DUMP_MANIFEST_ENV`]
/// introspection path so both see exactly the same surface.
fn derive_manifest(prefixes: &[String]) -> Result<Vec<ToolDef>> {
    let prefixes: Vec<&str> = prefixes.iter().map(String::as_str).collect();
    serde_json::from_str(&manifest_for_prefixes(&prefixes)).context("parse tool manifest")
}

/// Linked `#[orca_tool]`s that none of the plugin's declared prefixes cover.
/// Serving would silently advertise fewer tools than the binary carries.
#[derive(Debug, thiserror::Error)]
#[error("plugin '{plugin}' links tools no declared prefix {prefixes:?} covers: {tools:?}")]
pub struct UncoveredTools {
    pub plugin: String,
    pub prefixes: Vec<String>,
    pub tools: Vec<String>,
}

fn linked_tool_names() -> Vec<String> {
    let all: Vec<ToolDef> =
        serde_json::from_str(&crate::dispatch::tool_manifest_json()).unwrap_or_default();
    all.into_iter().map(|d| d.name).collect()
}

fn check_tool_coverage(
    plugin: &str,
    prefixes: &[String],
    linked: &[String],
) -> std::result::Result<(), UncoveredTools> {
    let tools: Vec<String> = linked
        .iter()
        .filter(|t| !prefixes.iter().any(|p| t.starts_with(p.as_str())))
        .cloned()
        .collect();
    if tools.is_empty() {
        return Ok(());
    }
    Err(UncoveredTools {
        plugin: plugin.to_string(),
        prefixes: prefixes.to_vec(),
        tools,
    })
}

/// The plugin's declared surface, as a release gate needs to see it: identity,
/// tools, and the backends whose `capabilities` the daemon must implement.
///
/// Built from exactly the same `spec` the handshake sends, so what CI inspects
/// is what a host will be asked to accept — the check is worthless otherwise.
fn declared_surface(spec: &PluginSpec) -> Result<Value> {
    let backends: Vec<Value> =
        serde_json::from_str(&spec.backends_json).context("parse backends json")?;
    Ok(serde_json::json!({
        "name": spec.name,
        "version": spec.version,
        "tools": derive_manifest(&spec.prefixes)?,
        "backends": backends,
    }))
}

fn surface_refs(surfaces: &[(String, &'static [u8])]) -> Result<Vec<ApiSurfaceRef>> {
    if surfaces.len() > MAX_API_SURFACES {
        bail!(
            "{} api surfaces registered; at most {MAX_API_SURFACES}",
            surfaces.len()
        );
    }
    let mut refs: Vec<ApiSurfaceRef> = Vec::with_capacity(surfaces.len());
    for (name, body) in surfaces {
        if name.is_empty() {
            bail!("api surface name is empty");
        }
        if body.len() > MAX_API_SURFACE_BYTES {
            bail!("api surface `{name}` exceeds {MAX_API_SURFACE_BYTES} bytes");
        }
        if refs.iter().any(|r| &r.name == name) {
            bail!("api surface `{name}` registered twice");
        }
        std::str::from_utf8(body).with_context(|| format!("api surface `{name}` is not UTF-8"))?;
        refs.push(ApiSurfaceRef {
            name: name.clone(),
            sha256: crate::hash::sha256_hex(body),
            format: API_SURFACE_FORMAT.to_string(),
        });
    }
    Ok(refs)
}

fn surface_reply(surfaces: &[(String, &'static [u8])], id: u64, name: &str) -> Frame {
    match surfaces.iter().find(|(n, _)| n == name) {
        Some((_, body)) => Frame::Surface {
            id,
            ok: true,
            body: String::from_utf8_lossy(body).into_owned(),
            error: None,
        },
        None => Frame::Surface {
            id,
            ok: false,
            body: String::new(),
            error: Some(format!("no api surface `{name}`")),
        },
    }
}

/// Connect the orca-provided socket and serve until shutdown. A plugin's
/// `main()` calls this and returns its result.
pub fn serve(spec: PluginSpec) -> Result<()> {
    utils::privileged::ensure_shippable()?;
    init_plugin_logging();
    check_shared_endpoint_providers(&spec.name)?;
    check_tool_coverage(&spec.name, &spec.prefixes, &linked_tool_names())?;
    #[cfg(feature = "in-process")]
    crate::dispatch::init()?;
    // Off-orca introspection: dump the manifest and exit before touching a
    // socket. The CI gate (and local validation) drives this path.
    if std::env::var_os(DUMP_MANIFEST_ENV).is_some() {
        let manifest = derive_manifest(&spec.prefixes)?;
        println!(
            "{}",
            serde_json::to_string(&manifest).context("serialize manifest")?
        );
        return Ok(());
    }
    if std::env::var_os(DUMP_SURFACE_ENV).is_some() {
        println!("{}", serde_json::to_string(&declared_surface(&spec)?)?);
        return Ok(());
    }
    let path = std::env::var(SOCKET_ENV)
        .with_context(|| format!("{SOCKET_ENV} not set — this binary must be run by orca"))?;
    let stream = std::os::unix::net::UnixStream::connect(&path)
        .with_context(|| format!("connect plugin socket {path}"))?;
    let beat = stream.try_clone().context("clone plugin socket")?;
    serve_session(stream, spec, Some((Box::new(beat), HEARTBEAT_EVERY)))
}

/// Serve over an already-connected stream. Split from [`serve`] so the loop is
/// testable over an in-memory `UnixStream` pair.
pub fn serve_on<S: Read + Write + 'static>(stream: S, spec: PluginSpec) -> Result<()> {
    init_plugin_logging();
    check_shared_endpoint_providers(&spec.name)?;
    check_tool_coverage(&spec.name, &spec.prefixes, &linked_tool_names())?;
    #[cfg(feature = "in-process")]
    crate::dispatch::init()?;
    serve_session(stream, spec, None)
}

/// Install the toolkit subscriber, which forwards audit events to the host. A
/// subscriber the plugin installed itself would bypass that, so say so.
fn init_plugin_logging() {
    if tracing::dispatcher::has_been_set() {
        tracing::warn!(
            "a tracing subscriber was installed before serve; audit events may not reach orca"
        );
        return;
    }
    _ = crate::logging::init_plugin();
}

/// Send the audit events this invoke raised to the host as `audit` logs.
fn forward_audit<S: Write>(stream: &mut S, scope: crate::logging::AuditScope) -> Result<()> {
    for (msg, fields) in scope.finish() {
        write_frame(
            stream,
            &Frame::Log {
                level: "info".into(),
                msg,
                fields,
            },
        )?;
    }
    Ok(())
}

fn check_shared_endpoint_providers(name: &str) -> Result<()> {
    shared_provider_mismatches(
        name,
        crate::inventory::iter::<crate::SharedEndpointProvider>
            .into_iter()
            .map(|p| p.plugin),
    )
}

fn shared_provider_mismatches<'a>(
    name: &str,
    providers: impl Iterator<Item = &'a str>,
) -> Result<()> {
    let bad: Vec<&str> = providers.filter(|p| *p != name).collect();
    if !bad.is_empty() {
        bail!("endpoint_resource plugin {bad:?} must equal the plugin id '{name}'");
    }
    Ok(())
}

/// How often a running tool tells orca it is alive, well inside orca's
/// default idle timeout.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(30);

/// `heartbeat`: a second writer onto the same socket plus its period.
fn serve_session<S: Read + Write + 'static>(
    stream: S,
    spec: PluginSpec,
    heartbeat: Option<(Box<dyn Write + Send>, Duration)>,
) -> Result<()> {
    let write_lock = Arc::new(Mutex::new(()));
    let stream = Rc::new(std::cell::RefCell::new(FrameWriter {
        inner: stream,
        pending: Vec::new(),
        lock: Arc::clone(&write_lock),
    }));
    let heartbeat = heartbeat.map(|(writer, every)| Heartbeat::start(writer, write_lock, every));

    // ── Handshake: Hello → Welcome (major-compatible). ──
    let manifest: Vec<ToolDef> = derive_manifest(&spec.prefixes)?;
    // Verbatim passthrough: the daemon parses each element into its own richer
    // `BackendDef`, so we must not narrow it through a proto struct here.
    let mut backends: Vec<Value> =
        serde_json::from_str(&spec.backends_json).context("parse backends json")?;
    // Opt-in auto-diagnostics: ONLY when the parent activated instrumentation
    // (ORCA_PLUGIN_INSTRUMENT=1) do we advertise the built-in `diagnostics`
    // provider, so a stock plugin registers nothing extra. Core installs its
    // proxy for this backend and calls `<plugin>.__orca_diag.*` back — answered
    // in the serve loop below.
    if crate::instrument::enabled() {
        backends.push(crate::instrument::diag::backend_def(&spec.name));
    }
    let schema: Value = serde_json::from_str(&spec.schema_json).context("parse schema json")?;
    let hello = Frame::Hello {
        protocol: PROTOCOL_VERSION.to_string(),
        plugin: spec.name.clone(),
        version: spec.version.clone(),
        manifest,
        backends,
        schema,
        api_surfaces: surface_refs(&spec.api_surfaces)?,
        inventory_count: Some(linked_tool_names().len()),
    };
    write_frame(&mut *stream.borrow_mut(), &hello)?;

    match read_frame(&mut *stream.borrow_mut())? {
        Some(Frame::Welcome {
            protocol,
            capabilities,
        }) => {
            if !protocol_compatible(&protocol, PROTOCOL_VERSION) {
                bail!("daemon protocol {protocol} incompatible with plugin {PROTOCOL_VERSION}");
            }
            crate::capsink::set_core_body_b64(
                capabilities.iter().any(|c| c == crate::abi::HTTP_BODY_B64),
            );
            crate::capsink::set_core_no_follow(
                capabilities.iter().any(|c| c == crate::abi::HTTP_NO_FOLLOW),
            );
            crate::capsink::set_core_pin(capabilities.iter().any(|c| c == crate::abi::HTTP_PIN));
            crate::capsink::set_core_privileged(&capabilities);
        }
        Some(other) => bail!("expected Welcome, got {other:?}"),
        None => bail!("daemon closed before Welcome"),
    }

    // ── Serve loop. Each dispatch is driven to completion via the shared,
    // orca-owned reactor (`reactor::block_on`) on the socket-owning thread, honoring
    // the cap-sink thread-affinity contract: the future runs to completion on
    // this thread, so `db_op`/`secret_op` reach the thread-local sink. ──
    let base_ctx = minimal_ctx();
    let cap_id = Rc::new(Cell::new(0u64));
    let desync = Rc::new(Cell::new(false));

    loop {
        if desync.get() {
            bail!("protocol desync: a capability round-trip read a non-capability frame");
        }
        let frame = read_frame(&mut *stream.borrow_mut())?;
        let Some(frame) = frame else { break }; // clean EOF
        match frame {
            Frame::Invoke {
                id,
                tool,
                args,
                caller,
                call_chain,
                system,
            } => {
                let beating = heartbeat.as_ref().map(Heartbeat::busy);
                let ctx = invoke_ctx(&base_ctx, caller, call_chain);
                let principal = frame_principal(system, ctx.verified_caller());
                let audit_scope = crate::logging::AuditScope::begin();
                let cap = CapScope {
                    invoke: id,
                    live: Rc::new(Cell::new(true)),
                    desync: Rc::clone(&desync),
                };
                let sink = cap_sink(&stream, &cap_id, &cap);
                let stream_sink = cap_stream_sink(&stream, &cap_id, &cap);
                let result = with_cap_sink(sink, || {
                    with_cap_stream_sink(stream_sink, || {
                        // Hybrid arm first (mirrors the cdylib `invoke`): a bespoke
                        // backend op (e.g. `proxmox.__unit.*`) is handled by
                        // `backend_dispatch`; anything it declines falls through to
                        // the `#[orca_tool]` dispatch surface. Args/results cross as
                        // `Value` (the wire's own type — no String hop).
                        // Instrumentation diagnostics first (opt-in): answer the
                        // built-in `<plugin>.__orca_diag.*` ops core's proxy calls.
                        // Declines (None) for every other tool.
                        use crate::contract::container_lifecycle::with_invoke_principal;
                        if crate::instrument::enabled()
                            && let Some(res) = with_invoke_principal(principal.clone(), || {
                                crate::instrument::diag::dispatch(&spec.name, &tool, args.clone())
                            })
                        {
                            return res.map_err(|e| {
                                let msg = match &e {
                                    Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                };
                                anyhow::anyhow!("instrumentation diag '{tool}' failed: {msg}")
                            });
                        }
                        if let Some(bd) = &spec.backend_dispatch
                            && let Some(res) =
                                with_invoke_principal(principal, || bd(&tool, args.clone()))
                        {
                            return res.map_err(|e| backend_error(&tool, e));
                        }
                        crate::reactor::block_on(crate::dispatch::dispatch(&tool, args, &ctx))
                    })
                });
                drop(beating);
                cap.live.set(false);
                if desync.get() {
                    drop(audit_scope.finish());
                    continue;
                }
                let reply = match result {
                    Ok(value) => Frame::Result {
                        id,
                        ok: true,
                        value,
                        error: None,
                        error_kind: None,
                    },
                    Err(e) => Frame::Result {
                        id,
                        ok: false,
                        value: structured_error(&e),
                        error_kind: error_kind(&e),
                        error: Some(format!("{e:#}")),
                    },
                };
                forward_audit(&mut *stream.borrow_mut(), audit_scope)?;
                write_frame(&mut *stream.borrow_mut(), &reply)?;
            }
            Frame::SurfaceGet { id, name } => {
                write_frame(
                    &mut *stream.borrow_mut(),
                    &surface_reply(&spec.api_surfaces, id, &name),
                )?;
            }
            Frame::Shutdown => break,
            _ => {}
        }
    }
    Ok(())
}

/// A failed backend op as the error the reply frame carries: a classified
/// [`contract::OrcaError`] keeps its kind, anything else becomes text.
fn backend_error(tool: &str, e: Value) -> anyhow::Error {
    if let Some(oe) = contract::invoke_error_kind(&e) {
        return oe.into();
    }
    let msg = match &e {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    anyhow::anyhow!("backend '{tool}' failed: {msg}")
}

/// The wire `error_kind` of a failed invoke: the [`contract::OrcaError`] kind,
/// when the tool raised one.
fn error_kind(e: &anyhow::Error) -> Option<String> {
    e.downcast_ref::<crate::contract::OrcaError>()
        .map(|oe| oe.kind.as_str().to_string())
}

/// The `OrcaError` behind `e`, serialized so the host can rebuild it with its
/// kind, code, and remediation; `Null` for an unclassified error.
fn structured_error(e: &anyhow::Error) -> Value {
    e.chain()
        .find_map(|c| c.downcast_ref::<contract::OrcaError>())
        .and_then(|oe| serde_json::to_value(oe).ok())
        .unwrap_or(Value::Null)
}

/// Buffers each frame and writes it whole under `lock`, so heartbeat frames
/// from another thread never interleave with it. Relies on `write_frame`
/// flushing once per frame.
struct FrameWriter<S> {
    inner: S,
    pending: Vec<u8>,
    lock: Arc<Mutex<()>>,
}

impl<S: Read> Read for FrameWriter<S> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<S: Write> Write for FrameWriter<S> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.pending.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let pending = std::mem::take(&mut self.pending);
        self.inner.write_all(&pending)?;
        self.inner.flush()
    }
}

/// Sends a heartbeat frame every `every` while a tool runs.
struct Heartbeat {
    busy: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Marks a tool as running until dropped.
struct Busy(Arc<AtomicBool>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Heartbeat {
    fn start(mut writer: Box<dyn Write + Send>, lock: Arc<Mutex<()>>, every: Duration) -> Self {
        let busy = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (b, st) = (Arc::clone(&busy), Arc::clone(&stop));
        let thread = std::thread::Builder::new()
            .name("plugin-heartbeat".into())
            .spawn(move || {
                loop {
                    std::thread::park_timeout(every);
                    if st.load(Ordering::SeqCst) {
                        return;
                    }
                    if b.load(Ordering::SeqCst) {
                        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                        if write_frame(&mut writer, &Frame::heartbeat()).is_err() {
                            return;
                        }
                    }
                }
            })
            .ok();
        Self { busy, stop, thread }
    }

    fn busy(&self) -> Busy {
        self.busy.store(true, Ordering::SeqCst);
        Busy(Arc::clone(&self.busy))
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            _ = t.join();
        }
    }
}

/// The ctx one `Invoke` runs under: the stub base plus the identity the daemon
/// verified for this request, so `ctx.caller()` answers for the real caller.
fn invoke_ctx(base: &ToolCtx, caller: Option<VerifiedCaller>, call_chain: Vec<String>) -> ToolCtx {
    let caller = caller.map(|c| CallerIdentity {
        user_id: c.user_id,
        username: c.username,
        role: c.role,
        can_mutate: c.can_mutate,
    });
    let mut ctx = base.clone();
    ctx.set_caller(caller.clone());
    ctx.set_verified_caller(caller);
    ctx.set_call_chain(call_chain);
    ctx
}

/// Who a backend op runs as: the daemon when the frame says so, else the
/// frame's verified caller, else nobody.
fn frame_principal(
    system: bool,
    caller: Option<&CallerIdentity>,
) -> crate::contract::container_lifecycle::Principal {
    use crate::contract::container_lifecycle::Principal;
    if system {
        Principal::Daemon
    } else {
        Principal::from_verified(caller)
    }
}

/// The invoke a capability sink serves.
#[derive(Clone)]
struct CapScope {
    invoke: u64,
    /// Cleared before the invoke's `Result` is written.
    live: Rc<Cell<bool>>,
    desync: Rc<Cell<bool>>,
}

impl CapScope {
    fn check(&self, cap: &str) -> std::result::Result<(), String> {
        if self.live.get() {
            Ok(())
        } else {
            Err(format!(
                "capability {cap} called after its invoke {} ended",
                self.invoke
            ))
        }
    }

    /// The reader consumed a frame meant for the serve loop, so the session can
    /// no longer be trusted.
    fn desynced(&self, cap: &str, frame: &Frame) -> String {
        self.desync.set(true);
        format!("capability {cap}: protocol error: unexpected {frame:?} mid-capability")
    }
}

/// Build the capability sink for one `Invoke`: a closure that performs a
/// `Cap → CapResult` round-trip on the shared socket. `db_op`/`secret_op` reach
/// it through the thread-local installed by [`with_cap_sink`].
fn cap_sink<S: Read + Write + 'static>(
    stream: &Rc<std::cell::RefCell<S>>,
    cap_id: &Rc<Cell<u64>>,
    scope: &CapScope,
) -> CapSink {
    let stream = Rc::clone(stream);
    let cap_id = Rc::clone(cap_id);
    let scope = scope.clone();
    Box::new(move |cap: &str, op_json: &str| {
        let args: Value = serde_json::from_str(op_json)
            .map_err(|e| format!("capability {cap}: bad op json: {e}"))?;
        let mut s = stream.borrow_mut();
        scope.check(cap)?;
        let id = cap_id.get();
        cap_id.set(id.wrapping_add(1));
        write_frame(
            &mut *s,
            &Frame::Cap {
                id,
                cap: cap.to_string(),
                args,
                invoke: Some(scope.invoke),
            },
        )
        .map_err(|e| format!("capability {cap}: send: {e}"))?;
        loop {
            match read_frame(&mut *s).map_err(|e| format!("capability {cap}: {e}"))? {
                Some(Frame::CapResult {
                    id: rid,
                    ok,
                    value,
                    error,
                    error_kind,
                }) if rid == id => {
                    return if ok {
                        serde_json::to_string(&value)
                            .map_err(|e| format!("capability {cap}: bad reply: {e}"))
                    } else if error_kind.as_deref() == Some(plugin_proto::API_CALL_PLANNED) {
                        Err(format!("{}{value}", crate::api::PLANNED_MARKER))
                    } else if let Some(kind) = error_kind.as_deref().filter(|k| {
                        [
                            plugin_proto::HTTP_TIMEOUT,
                            plugin_proto::HTTP_CONNECT,
                            plugin_proto::HTTP_PIN_MISMATCH,
                        ]
                        .contains(k)
                    }) {
                        let m = crate::capsink::ERROR_KIND_MARKER;
                        Err(format!("{m}{kind}{m}{}", error.unwrap_or_default()))
                    } else {
                        Err(error.unwrap_or_else(|| format!("capability {cap} failed")))
                    };
                }
                // Leftovers of an earlier, abandoned stream are capability traffic.
                Some(
                    Frame::Log { .. }
                    | Frame::CapResult { .. }
                    | Frame::CapStreamChunk { .. }
                    | Frame::CapStreamEnd { .. },
                ) => continue,
                Some(other) => return Err(scope.desynced(cap, &other)),
                None => return Err(format!("capability {cap}: connection closed")),
            }
        }
    })
}

/// Build the STREAMING capability sink for one `Invoke`: a `Cap → (CapStreamChunk
/// …) → CapStreamEnd` round-trip on the shared socket, delivering each chunk to
/// `on_chunk`. Shares the same `cap_id` counter as [`cap_sink`] so streaming and
/// one-shot capability ids never collide.
fn cap_stream_sink<S: Read + Write + 'static>(
    stream: &Rc<std::cell::RefCell<S>>,
    cap_id: &Rc<Cell<u64>>,
    scope: &CapScope,
) -> CapStreamSink {
    let stream = Rc::clone(stream);
    let cap_id = Rc::clone(cap_id);
    let scope = scope.clone();
    Box::new(
        move |cap: &str,
              op_json: &str,
              on_chunk: &mut dyn FnMut(u64, String) -> std::result::Result<(), String>| {
            let args: Value = serde_json::from_str(op_json)
                .map_err(|e| format!("capability {cap}: bad op json: {e}"))?;
            let mut s = stream.borrow_mut();
            scope.check(cap)?;
            let id = cap_id.get();
            cap_id.set(id.wrapping_add(1));
            write_frame(
                &mut *s,
                &Frame::Cap {
                    id,
                    cap: cap.to_string(),
                    args,
                    invoke: Some(scope.invoke),
                },
            )
            .map_err(|e| format!("capability {cap}: send: {e}"))?;
            loop {
                match read_frame(&mut *s).map_err(|e| format!("capability {cap}: {e}"))? {
                    Some(Frame::CapStreamChunk { id: rid, seq, data }) if rid == id => {
                        let chunk_json = serde_json::to_string(&data)
                            .map_err(|e| format!("capability {cap}: bad chunk: {e}"))?;
                        on_chunk(seq, chunk_json)?;
                    }
                    Some(Frame::CapStreamEnd { id: rid, ok, error }) if rid == id => {
                        return if ok {
                            Ok(())
                        } else {
                            Err(error.unwrap_or_else(|| format!("capability {cap} stream failed")))
                        };
                    }
                    // Leftovers of an earlier, abandoned stream are capability traffic.
                    Some(
                        Frame::Log { .. }
                        | Frame::CapResult { .. }
                        | Frame::CapStreamChunk { .. }
                        | Frame::CapStreamEnd { .. },
                    ) => continue,
                    Some(other) => return Err(scope.desynced(cap, &other)),
                    None => return Err(format!("capability {cap}: connection closed")),
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::net::UnixStream;
    use std::thread;

    #[test]
    fn shared_endpoint_provider_must_equal_plugin_id() {
        assert!(shared_provider_mismatches("proxmox", ["proxmox"].into_iter()).is_ok());
        assert!(shared_provider_mismatches("proxmox", ["proxmox", "pve"].into_iter()).is_err());
    }

    #[test]
    fn heartbeat_beats_only_while_a_tool_runs() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let hb = Heartbeat::start(
            Box::new(ours),
            Arc::new(Mutex::new(())),
            Duration::from_millis(20),
        );
        theirs
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        thread::sleep(Duration::from_millis(80));
        assert!(read_frame(&mut theirs).is_err(), "idle: no heartbeat");

        let busy = hb.busy();
        let frame = read_frame(&mut theirs).unwrap().unwrap();
        assert_eq!(frame, Frame::heartbeat());
        drop(busy);
        drop(hb);
    }

    #[test]
    fn uncovered_linked_tools_are_refused() {
        let linked = ["navi.ping".to_string(), "navi.scan".to_string()];
        let err = check_tool_coverage("navidrome", &["navidrome.".into()], &linked).unwrap_err();
        assert_eq!(err.tools, linked);
        check_tool_coverage("navidrome", &["navi.".into()], &linked).unwrap();
    }

    fn spec() -> PluginSpec {
        PluginSpec {
            name: "test".into(),
            version: "0.0.0".into(),
            prefixes: vec!["test.".into()],
            backends_json: "[]".into(),
            schema_json: r#"{"namespace":"","tables":[]}"#.into(),
            backend_dispatch: None,
            api_surfaces: Vec::new(),
        }
    }

    /// A hybrid backend dispatch that owns `test.__be.*` and declines the rest,
    /// mirroring how a real plugin routes its `__unit.*` backend ops.
    fn be_dispatch(tool: &str, args: Value) -> Option<std::result::Result<Value, Value>> {
        let op = tool.strip_prefix("test.__be.")?;
        Some(Ok(json!({ "op": op, "echo": args })))
    }

    #[test]
    fn hybrid_backend_dispatch_handles_backend_ops() {
        let (plugin_end, orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = spec();
            s.backend_dispatch = Some(Box::new(be_dispatch));
            serve_on(plugin_end, s)
        });

        let mut orca = orca_end;
        let _ = read_frame(&mut orca).unwrap().unwrap(); // Hello
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: vec![],
            },
        )
        .unwrap();
        // A backend op → handled by backend_dispatch, not tool dispatch.
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 1,
                tool: "test.__be.start".into(),
                args: json!({"unit": "vm/100"}),
                caller: None,
                call_chain: Vec::new(),
                system: false,
            },
        )
        .unwrap();
        match read_frame(&mut orca).unwrap().unwrap() {
            Frame::Result { id, ok, value, .. } => {
                assert_eq!(id, 1);
                assert!(ok, "backend op should succeed");
                assert_eq!(value["op"], "start");
                assert_eq!(value["echo"]["unit"], "vm/100");
            }
            f => panic!("expected Result, got {f:?}"),
        }
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    fn auditing_dispatch(tool: &str, _args: Value) -> Option<std::result::Result<Value, Value>> {
        tool.strip_prefix("test.__be.")?;
        let who = crate::contract::container_lifecycle::invoke_principal();
        utils::lifecycle_audit::record(&utils::lifecycle_audit::LifecycleRecord {
            verb: "container.restart",
            caller: &format!("{who:?}"),
            caller_id: "",
            role: "",
            runtime: "pct",
            container: "101",
            outcome: utils::lifecycle_audit::Outcome::Ok,
        });
        Some(Ok(json!({})))
    }

    #[test]
    fn a_plugins_audit_event_reaches_the_host_before_the_result() {
        let (plugin_end, orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            use tracing_subscriber::layer::SubscriberExt as _;
            let mut s = spec();
            s.backend_dispatch = Some(Box::new(auditing_dispatch));
            // Another test may already own the global subscriber.
            let subscriber = tracing_subscriber::registry().with(crate::logging::AuditForward);
            tracing::subscriber::with_default(subscriber, || {
                tracing::callsite::rebuild_interest_cache();
                serve_on(plugin_end, s)
            })
        });
        let mut orca = orca_end;
        let _ = read_frame(&mut orca).unwrap().unwrap();
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: vec![],
            },
        )
        .unwrap();
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 7,
                tool: "test.__be.restart".into(),
                args: json!({ "principal": { "kind": "daemon" } }),
                caller: None,
                call_chain: Vec::new(),
                system: true,
            },
        )
        .unwrap();
        let mut audit = None;
        loop {
            match read_frame(&mut orca).unwrap().unwrap() {
                Frame::Log { msg, fields, .. } if fields["target"] == "audit" => {
                    audit = Some((msg, fields));
                }
                Frame::Log { .. } => {}
                Frame::Result { id, ok, .. } => {
                    assert_eq!(id, 7);
                    assert!(ok);
                    break;
                }
                f => panic!("unexpected {f:?}"),
            }
        }
        let (msg, fields) = audit.expect("an audit Log frame precedes the Result");
        assert_eq!(msg, "container lifecycle");
        assert!(
            fields["caller"].as_str().unwrap().contains("Daemon"),
            "{fields}"
        );
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[test]
    fn a_frame_principal_comes_from_the_frame_never_the_args() {
        use crate::contract::container_lifecycle::Principal;
        assert_eq!(frame_principal(true, None), Principal::Daemon);
        assert_eq!(frame_principal(false, None), Principal::Unknown);
    }

    #[test]
    fn error_kind_carries_an_orca_error_kind_only() {
        let invalid: anyhow::Error = crate::contract::OrcaError::invalid("bad").into();
        assert_eq!(error_kind(&invalid).as_deref(), Some("invalid"));
        assert_eq!(error_kind(&anyhow::anyhow!("boom")), None);
    }

    #[test]
    fn handshake_then_unknown_tool_errors_then_shutdown() {
        let (plugin_end, orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || serve_on(plugin_end, spec()));

        let mut orca = orca_end;
        // 1. Hello arrives with our declared identity.
        match read_frame(&mut orca).unwrap().unwrap() {
            Frame::Hello {
                plugin, protocol, ..
            } => {
                assert_eq!(plugin, "test");
                assert_eq!(protocol, PROTOCOL_VERSION);
            }
            f => panic!("expected Hello, got {f:?}"),
        }
        // 2. Welcome.
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: vec![],
            },
        )
        .unwrap();
        // 3. Invoke an unregistered tool → dispatch errors → Result{ok:false}.
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 7,
                tool: "test.nope".into(),
                args: json!({}),
                caller: None,
                call_chain: Vec::new(),
                system: false,
            },
        )
        .unwrap();
        match read_frame(&mut orca).unwrap().unwrap() {
            Frame::Result { id, ok, error, .. } => {
                assert_eq!(id, 7);
                assert!(!ok);
                assert!(error.is_some());
            }
            f => panic!("expected Result, got {f:?}"),
        }
        // 4. Shutdown ends the loop cleanly.
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    /// A backend dispatch that always fails, to exercise the error-mapping arm
    /// in the serve loop (`backend '{tool}' failed: {msg}`).
    fn be_dispatch_fails(tool: &str, _args: Value) -> Option<std::result::Result<Value, Value>> {
        tool.strip_prefix("test.__be.")?;
        Some(Err(json!("boom")))
    }

    #[test]
    fn backend_dispatch_error_becomes_failed_result() {
        let (plugin_end, orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = spec();
            s.backend_dispatch = Some(Box::new(be_dispatch_fails));
            serve_on(plugin_end, s)
        });
        let mut orca = orca_end;
        let _ = read_frame(&mut orca).unwrap().unwrap(); // Hello
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: vec![],
            },
        )
        .unwrap();
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 3,
                tool: "test.__be.stop".into(),
                args: json!({}),
                caller: None,
                call_chain: Vec::new(),
                system: false,
            },
        )
        .unwrap();
        match read_frame(&mut orca).unwrap().unwrap() {
            Frame::Result { id, ok, error, .. } => {
                assert_eq!(id, 3);
                assert!(!ok);
                let msg = error.unwrap();
                assert!(msg.contains("backend 'test.__be.stop' failed"), "{msg}");
                assert!(msg.contains("boom"), "{msg}");
            }
            f => panic!("expected Result, got {f:?}"),
        }
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    // (plus: stray_frame_before_shutdown_is_ignored, clean_eof_ends_loop_ok,
    //  unexpected_frame_instead_of_welcome_errors, eof_before_welcome_errors,
    //  bad_backends_json_fails_before_handshake, bad_schema_json_fails_before_handshake,
    //  cap_sink_success/error/bad_op_json/shutdown/closed_connection/mismatched_id,
    //  cap_stream_sink_delivers_chunks/error_end/on_chunk_error/shutdown/bad_op_json)
    #[test]
    fn invoke_ctx_carries_the_frame_caller_and_nothing_else() {
        let base = minimal_ctx();
        assert!(invoke_ctx(&base, None, Vec::new()).caller().is_none());
        let ctx = invoke_ctx(
            &base,
            Some(VerifiedCaller {
                user_id: "u1".into(),
                username: "alice".into(),
                role: "admin".into(),
                can_mutate: true,
            }),
            vec!["security".into()],
        );
        assert_eq!(ctx.call_chain(), ["security".to_string()]);
        assert!(base.call_chain().is_empty());
        let c = ctx.caller().expect("caller set from the frame");
        assert_eq!((c.username.as_str(), c.role.as_str()), ("alice", "admin"));
        assert!(c.can_mutate);
        assert!(base.caller().is_none(), "the shared base is untouched");
    }

    #[test]
    fn incompatible_welcome_is_rejected() {
        let (plugin_end, orca_end) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || serve_on(plugin_end, spec()));
        let mut orca = orca_end;
        let _ = read_frame(&mut orca).unwrap().unwrap(); // Hello
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: "2.0".into(),
                capabilities: vec![],
            },
        )
        .unwrap();
        assert!(plugin.join().unwrap().is_err());
    }

    // #605: a plugin release could declare a capability no released daemon
    // implements, and nothing off-orca could see that before publishing —
    // unraid rc.9 declared `export_write` and was unloadable fleet-wide.
    #[test]
    fn the_declared_surface_exposes_capabilities_for_a_release_gate() {
        let spec = PluginSpec {
            name: "unraid".into(),
            version: "0.1.1-rc.9".into(),
            prefixes: vec!["unraid.".into()],
            backends_json: r#"[{"kind":"storage","name":"unraid",
                                "capabilities":["list","exports","export_write"]}]"#
                .into(),
            schema_json: String::new(),
            backend_dispatch: None,
            api_surfaces: Vec::new(),
        };

        let surface = declared_surface(&spec).expect("surface builds");
        assert_eq!(surface["name"], "unraid");
        assert_eq!(surface["version"], "0.1.1-rc.9");

        // The capabilities are the whole point: a gate must be able to read
        // them without running a daemon.
        let caps = surface["backends"][0]["capabilities"]
            .as_array()
            .expect("capabilities are readable")
            .iter()
            .filter_map(|c| c.as_str())
            .collect::<Vec<_>>();
        assert!(
            caps.contains(&"export_write"),
            "the capability that stranded the fleet is visible: {caps:?}"
        );
        assert!(surface.get("tools").is_some(), "tools still included");
    }

    const SURFACE: &[u8] =
        br#"{"format":"orca.api-surface/v1","surface":"main","kind":"rest","ops":[]}"#;

    fn welcomed(
        surfaces: Vec<(String, &'static [u8])>,
    ) -> (
        thread::JoinHandle<Result<()>>,
        UnixStream,
        Vec<ApiSurfaceRef>,
    ) {
        let (plugin_end, mut orca) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            serve_on(
                plugin_end,
                PluginSpec {
                    api_surfaces: surfaces,
                    ..spec()
                },
            )
        });
        let Frame::Hello { api_surfaces, .. } = read_frame(&mut orca).unwrap().unwrap() else {
            panic!("expected Hello")
        };
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: vec![],
            },
        )
        .unwrap();
        (plugin, orca, api_surfaces)
    }

    #[test]
    fn hello_advertises_embedded_surfaces_with_their_sha256() {
        let (plugin, mut orca, refs) = welcomed(vec![("main".into(), SURFACE)]);
        assert_eq!(
            refs,
            vec![ApiSurfaceRef {
                name: "main".into(),
                sha256: crate::hash::sha256_hex(SURFACE),
                format: API_SURFACE_FORMAT.into(),
            }]
        );
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[test]
    fn surface_get_returns_the_embedded_body() {
        let (plugin, mut orca, _) = welcomed(vec![("main".into(), SURFACE)]);
        write_frame(
            &mut orca,
            &Frame::SurfaceGet {
                id: 3,
                name: "main".into(),
            },
        )
        .unwrap();
        let Frame::Surface {
            id,
            ok,
            body,
            error,
        } = read_frame(&mut orca).unwrap().unwrap()
        else {
            panic!("expected Surface")
        };
        assert_eq!((id, ok, error), (3, true, None));
        assert_eq!(body.as_bytes(), SURFACE);
        assert_eq!(
            crate::hash::sha256_hex(body.as_bytes()),
            crate::hash::sha256_hex(SURFACE)
        );
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[test]
    fn surface_get_for_an_unknown_name_errors() {
        let (plugin, mut orca, _) = welcomed(vec![("main".into(), SURFACE)]);
        write_frame(
            &mut orca,
            &Frame::SurfaceGet {
                id: 4,
                name: "other".into(),
            },
        )
        .unwrap();
        let Frame::Surface {
            id,
            ok,
            body,
            error,
        } = read_frame(&mut orca).unwrap().unwrap()
        else {
            panic!("expected Surface")
        };
        assert_eq!(id, 4);
        assert!(!ok);
        assert!(body.is_empty());
        assert!(error.unwrap().contains("other"));
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[test]
    fn duplicate_or_empty_surface_names_are_rejected() {
        assert!(surface_refs(&[("a".into(), SURFACE), ("a".into(), SURFACE)]).is_err());
        assert!(surface_refs(&[(String::new(), SURFACE)]).is_err());
        assert!(surface_refs(&[("a".into(), &[0xff])]).is_err());
    }

    #[test]
    fn surface_count_and_size_are_capped() {
        let too_many: Vec<(String, &'static [u8])> = (0..=MAX_API_SURFACES)
            .map(|i| (format!("s{i}"), SURFACE))
            .collect();
        assert!(surface_refs(&too_many).is_err());
        assert!(surface_refs(&too_many[..MAX_API_SURFACES]).is_ok());
        let big: &'static [u8] = vec![b' '; MAX_API_SURFACE_BYTES + 1].leak();
        assert!(surface_refs(&[("big".into(), big)]).is_err());
    }

    fn cap_calling(tool: &str, _args: Value) -> Option<std::result::Result<Value, Value>> {
        tool.strip_prefix("test.__be.")?;
        Some(
            match crate::capsink::cap_route("db.op", "{}").expect("sink installed") {
                Ok(v) => Ok(Value::String(v)),
                Err(e) => Err(Value::String(format!("{e:#}"))),
            },
        )
    }

    fn cap_plugin() -> (thread::JoinHandle<Result<()>>, UnixStream) {
        let (plugin_end, mut orca) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = spec();
            s.backend_dispatch = Some(Box::new(cap_calling));
            serve_session(plugin_end, s, None)
        });
        let _ = read_frame(&mut orca).unwrap().unwrap();
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: vec![],
            },
        )
        .unwrap();
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 7,
                tool: "test.__be.go".into(),
                args: Value::Null,
                caller: None,
                call_chain: Vec::new(),
                system: false,
            },
        )
        .unwrap();
        (plugin, orca)
    }

    #[test]
    fn cap_frames_carry_the_invoke_id() {
        let (plugin, mut orca) = cap_plugin();
        let Frame::Cap { id, invoke, .. } = read_frame(&mut orca).unwrap().unwrap() else {
            panic!("expected Cap")
        };
        assert_eq!(invoke, Some(7));
        write_frame(
            &mut orca,
            &Frame::CapResult {
                id,
                ok: true,
                value: json!(1),
                error: None,
                error_kind: None,
            },
        )
        .unwrap();
        match read_frame(&mut orca).unwrap().unwrap() {
            Frame::Result { id, ok, .. } => assert!(id == 7 && ok),
            f => panic!("expected Result, got {f:?}"),
        }
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        plugin.join().unwrap().unwrap();
    }

    #[test]
    fn a_non_capability_frame_mid_capability_ends_the_session() {
        let (plugin, mut orca) = cap_plugin();
        let Frame::Cap { .. } = read_frame(&mut orca).unwrap().unwrap() else {
            panic!("expected Cap")
        };
        write_frame(&mut orca, &Frame::Shutdown).unwrap();
        let err = plugin.join().unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("protocol desync"), "{err:#}");
        assert_eq!(read_frame(&mut orca).unwrap(), None, "no Result written");
    }

    #[test]
    fn sink_refuses_after_its_invoke_ended() {
        let (plugin_end, mut orca) = UnixStream::pair().unwrap();
        let stream = Rc::new(std::cell::RefCell::new(plugin_end));
        let scope = CapScope {
            invoke: 3,
            live: Rc::new(Cell::new(false)),
            desync: Rc::new(Cell::new(false)),
        };
        let cap_id = Rc::new(Cell::new(0));
        let mut sink = cap_sink(&stream, &cap_id, &scope);
        let err = sink("db.op", "{}").unwrap_err();
        assert!(err.contains("called after its invoke 3 ended"), "{err}");
        let mut stream_sink = cap_stream_sink(&stream, &cap_id, &scope);
        let err = stream_sink("http.stream", "{}", &mut |_, _| Ok(())).unwrap_err();
        assert!(err.contains("called after its invoke 3 ended"), "{err}");
        drop((sink, stream_sink, stream));
        assert_eq!(read_frame(&mut orca).unwrap(), None, "no Cap written");
    }

    #[test]
    fn a_classified_backend_error_keeps_its_kind() {
        let wire = contract::invoke_error_value(&anyhow::Error::from(
            contract::OrcaError::forbidden("exec refused"),
        ));
        let e = backend_error("unit.__backend.docker.invoke", wire);
        assert_eq!(error_kind(&e).as_deref(), Some("forbidden"));
        let message = structured_error(&e)["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(message.starts_with("permission denied"), "{message}");
    }

    #[test]
    fn an_untyped_backend_error_names_the_backend() {
        let e = backend_error("unit.__backend.docker.invoke", Value::String("boom".into()));
        assert_eq!(error_kind(&e), None);
        assert_eq!(
            e.to_string(),
            "backend 'unit.__backend.docker.invoke' failed: boom"
        );
    }
}
