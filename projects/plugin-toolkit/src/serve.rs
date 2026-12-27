#![cfg(all(feature = "tools", feature = "endpoints"))]

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use utils::json::JsonRpcValue;

use anyhow::{Context, Result, bail};
use plugin_proto::{
    API_SURFACE_FORMAT, ApiSurfaceRef, Frame, MAX_API_SURFACE_BYTES, MAX_API_SURFACES,
    PROTOCOL_VERSION, ToolDef, VerifiedCaller, check_protocol, read_frame, write_frame,
};

use crate::capsink::{CapSink, CapStreamSink, with_cap_sink, with_cap_stream_sink};
use crate::contract::config::{EntryPoint, OrcaEnv};
use crate::contract::{CallerIdentity, ToolCtx};
use crate::tool_manifest::{manifest_for_prefixes, minimal_ctx};

#[non_exhaustive]
pub struct PluginSpec {
    pub name: String,
    pub version: String,
    pub prefixes: Vec<String>,
    pub backends_json: String,
    pub schema_json: String,
    pub backend_dispatch: Option<BackendDispatch>,
    pub api_surfaces: Vec<(String, &'static [u8])>,
    pub dispatcher: &'static tool_registry::ToolDispatcher,
}

impl std::fmt::Debug for PluginSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginSpec")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("prefixes", &self.prefixes)
            .field("backend_dispatch", &self.backend_dispatch.is_some())
            .field(
                "api_surfaces",
                &self.api_surfaces.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

pub(crate) type BackendDispatch =
    Box<dyn Fn(&str, JsonRpcValue) -> Option<std::result::Result<JsonRpcValue, JsonRpcValue>>>;

pub const SOCKET_ENV: &str = "ORCA_PLUGIN_SOCKET";

fn derive_manifest(spec: &PluginSpec) -> Result<Vec<ToolDef>> {
    let prefixes: Vec<&str> = spec.prefixes.iter().map(String::as_str).collect();
    serde_json::from_str(&manifest_for_prefixes(spec.dispatcher, &prefixes)?)
        .context("parse tool manifest")
}

#[derive(Debug, thiserror::Error)]
#[error("plugin '{plugin}' links tools no declared prefix {prefixes:?} covers: {tools:?}")]
pub struct UncoveredTools {
    pub plugin: String,
    pub prefixes: Vec<String>,
    pub tools: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("daemon does not offer required capabilities {missing:?}")]
pub struct MissingCapabilities {
    pub missing: Vec<String>,
}

fn check_capabilities(offered: &[String]) -> std::result::Result<(), MissingCapabilities> {
    let missing: Vec<String> = crate::abi::REQUIRED_CAPABILITIES
        .iter()
        .filter(|cap| !offered.iter().any(|o| o == *cap))
        .map(ToString::to_string)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(MissingCapabilities { missing })
}

fn linked_tool_names(dispatcher: &tool_registry::ToolDispatcher) -> Result<Vec<String>> {
    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
    struct Linked {
        name: String,
    }
    let all: Vec<Linked> = serde_json::from_str(&(dispatcher.tool_manifest_json)())
        .context("parse linked tool manifest")?;
    Ok(all.into_iter().map(|d| d.name).collect())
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
        plugin: plugin.to_owned(),
        prefixes: prefixes.to_vec(),
        tools,
    })
}

fn declared_surface(spec: &PluginSpec) -> Result<JsonRpcValue> {
    let backends: Vec<JsonRpcValue> =
        serde_json::from_str(&spec.backends_json).context("parse backends json")?;
    Ok(serde_json::json!({
        "name": spec.name,
        "version": spec.version,
        "tools": derive_manifest(spec)?,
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
            format: API_SURFACE_FORMAT.to_owned(),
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

pub(crate) fn serve(spec: PluginSpec) -> Result<()> {
    utils::capabilities::clear_inherited_ambient();
    utils::privileged::ensure_shippable()?;
    let env = OrcaEnv::load(EntryPoint::Tool).map_err(|report| anyhow::anyhow!("{report}"))?;
    prepare(&spec)?;
    if env.plugin_dump_manifest {
        let manifest = derive_manifest(&spec)?;
        return print_line(&serde_json::to_string(&manifest).context("serialize manifest")?);
    }
    if env.plugin_dump_surface {
        return print_line(&serde_json::to_string(&declared_surface(&spec)?)?);
    }
    env.require(EntryPoint::Plugin)
        .map_err(|report| anyhow::anyhow!("{report} — this binary must be run by orca"))?;
    let path = env
        .plugin_socket
        .clone()
        .with_context(|| format!("{SOCKET_ENV} not set — this binary must be run by orca"))?;
    let stream = std::os::unix::net::UnixStream::connect(&path)
        .with_context(|| format!("connect plugin socket {}", path.display()))?;
    let beat = stream.try_clone().context("clone plugin socket")?;
    serve_session(stream, spec, Some((Box::new(beat), HEARTBEAT_EVERY)), env)
}

fn print_line(line: &str) -> Result<()> {
    writeln!(std::io::stdout().lock(), "{line}")?;
    Ok(())
}

pub fn serve_on<S: Read + Write + 'static>(stream: S, spec: PluginSpec) -> Result<()> {
    utils::capabilities::clear_inherited_ambient();
    prepare(&spec)?;
    serve_session(stream, spec, None, OrcaEnv::default())
}

fn prepare(spec: &PluginSpec) -> Result<()> {
    check_shared_endpoint_providers(&spec.name)?;
    check_tool_coverage(
        &spec.name,
        &spec.prefixes,
        &linked_tool_names(spec.dispatcher)?,
    )?;
    (spec.dispatcher.init)()
}

fn check_shared_endpoint_providers(name: &str) -> Result<()> {
    shared_provider_mismatches(
        name,
        inventory::iter::<crate::SharedEndpointProvider>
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

const HEARTBEAT_EVERY: Duration = Duration::from_secs(30);

fn serve_session<S: Read + Write + 'static>(
    stream: S,
    spec: PluginSpec,
    heartbeat: Option<(Box<dyn Write + Send>, Duration)>,
    env: OrcaEnv,
) -> Result<()> {
    let write_lock = Arc::new(Mutex::new(()));
    let stream = Rc::new(RefCell::new(FrameWriter {
        inner: stream,
        pending: Vec::new(),
        lock: Arc::clone(&write_lock),
    }));
    let heartbeat = heartbeat.map(|(writer, every)| Heartbeat::start(writer, write_lock, every));
    let instrumented = env.plugin_instrument;
    handshake(&mut *stream.borrow_mut(), &spec, instrumented)?;
    DaemonLink {
        stream,
        spec,
        heartbeat,
        instrumented,
        base_ctx: minimal_ctx(env),
        cap_id: Rc::new(Cell::new(0)),
        desync: Rc::new(Cell::new(false)),
    }
    .serve()
}

fn handshake(
    stream: &mut (impl Read + Write),
    spec: &PluginSpec,
    instrumented: bool,
) -> Result<()> {
    let manifest: Vec<ToolDef> = derive_manifest(spec)?;
    let mut backends: Vec<JsonRpcValue> =
        serde_json::from_str(&spec.backends_json).context("parse backends json")?;
    if instrumented {
        backends.push(crate::instrument::diag::backend_def(&spec.name));
    }
    let schema: JsonRpcValue =
        serde_json::from_str(&spec.schema_json).context("parse schema json")?;
    let hello = Frame::Hello {
        protocol: PROTOCOL_VERSION.to_owned(),
        plugin: spec.name.clone(),
        version: spec.version.clone(),
        manifest,
        backends,
        schema,
        api_surfaces: surface_refs(&spec.api_surfaces)?,
        inventory_count: linked_tool_names(spec.dispatcher)?.len(),
    };
    write_frame(stream, &hello)?;

    match read_frame(stream)? {
        Some(Frame::Welcome {
            protocol,
            capabilities,
        }) => {
            check_protocol(&protocol)?;
            check_capabilities(&capabilities)?;
            Ok(())
        }
        Some(other) => bail!("expected Welcome, got {other:?}"),
        None => bail!("daemon closed before Welcome"),
    }
}

struct DaemonLink<S> {
    stream: Rc<RefCell<FrameWriter<S>>>,
    spec: PluginSpec,
    heartbeat: Option<Heartbeat>,
    instrumented: bool,
    base_ctx: ToolCtx,
    cap_id: Rc<Cell<u64>>,
    desync: Rc<Cell<bool>>,
}

impl<S: Read + Write + 'static> DaemonLink<S> {
    fn serve(&self) -> Result<()> {
        loop {
            if self.desync.get() {
                bail!("protocol desync: a capability round-trip read a non-capability frame");
            }
            let Some(frame) = read_frame(&mut *self.stream.borrow_mut())? else {
                return Ok(());
            };
            match frame {
                Frame::Invoke {
                    id,
                    tool,
                    args,
                    caller,
                    call_chain,
                } => {
                    let ctx = invoke_ctx(&self.base_ctx, caller, call_chain);
                    self.invoke(id, &tool, args, &ctx)?;
                }
                Frame::SurfaceGet { id, name } => {
                    write_frame(
                        &mut *self.stream.borrow_mut(),
                        &surface_reply(&self.spec.api_surfaces, id, &name),
                    )?;
                }
                Frame::Shutdown => return Ok(()),
                Frame::Hello { .. }
                | Frame::Welcome { .. }
                | Frame::Result { .. }
                | Frame::Cap { .. }
                | Frame::CapResult { .. }
                | Frame::CapStreamChunk { .. }
                | Frame::CapStreamEnd { .. }
                | Frame::Surface { .. }
                | Frame::Log { .. } => {}
            }
        }
    }

    fn invoke(&self, id: u64, tool: &str, args: JsonRpcValue, ctx: &ToolCtx) -> Result<()> {
        let beating = self.heartbeat.as_ref().map(Heartbeat::busy);
        let cap = CapScope {
            invoke: id,
            live: Rc::new(Cell::new(true)),
            desync: Rc::clone(&self.desync),
        };
        let sink = cap_sink(&self.stream, &self.cap_id, &cap);
        let stream_sink = cap_stream_sink(&self.stream, &self.cap_id, &cap);
        let result = with_cap_sink(sink, || {
            with_cap_stream_sink(stream_sink, || self.dispatch(tool, args, ctx))
        });
        drop(beating);
        cap.live.set(false);
        if self.desync.get() {
            return Ok(());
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
        write_frame(&mut *self.stream.borrow_mut(), &reply)?;
        Ok(())
    }

    fn dispatch(&self, tool: &str, args: JsonRpcValue, ctx: &ToolCtx) -> Result<JsonRpcValue> {
        if self.instrumented
            && let Some(res) =
                crate::instrument::diag::dispatch(&self.spec.name, tool, args.clone())
        {
            return res.map_err(|e| {
                anyhow::anyhow!("instrumentation diag '{tool}' failed: {}", value_text(&e))
            });
        }
        if let Some(bd) = &self.spec.backend_dispatch
            && let Some(res) = bd(tool, args.clone())
        {
            return res.map_err(|e| backend_error(tool, &e));
        }
        crate::reactor::block_on((self.spec.dispatcher.dispatch)(tool, args.into(), ctx))
            .map(|out| out.0)
    }
}

fn value_text(v: &JsonRpcValue) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

fn backend_error(tool: &str, e: &JsonRpcValue) -> anyhow::Error {
    if let Some(oe) = contract::invoke_error_kind(e) {
        return oe.into();
    }
    anyhow::anyhow!("backend '{tool}' failed: {}", value_text(e))
}

fn error_kind(e: &anyhow::Error) -> Option<String> {
    e.downcast_ref::<contract::OrcaError>()
        .map(|oe| oe.kind.as_str().to_owned())
}

fn structured_error(e: &anyhow::Error) -> JsonRpcValue {
    e.chain()
        .find_map(|c| c.downcast_ref::<contract::OrcaError>())
        .and_then(|oe| serde_json::to_value(oe).ok())
        .unwrap_or(JsonRpcValue::Null)
}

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
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pending = std::mem::take(&mut self.pending);
        self.inner.write_all(&pending)?;
        self.inner.flush()
    }
}

struct Heartbeat {
    busy: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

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
                    if st.load(Ordering::SeqCst)
                        || (b.load(Ordering::SeqCst) && !beat(writer.as_mut(), &lock))
                    {
                        return;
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

fn beat(mut writer: &mut (dyn Write + Send), lock: &Mutex<()>) -> bool {
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    write_frame(&mut writer, &Frame::heartbeat()).is_ok()
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            t.join().ok();
        }
    }
}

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

#[derive(Clone)]
struct CapScope {
    invoke: u64,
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

    fn desynced(&self, cap: &str, frame: &Frame) -> String {
        self.desync.set(true);
        format!("capability {cap}: protocol error: unexpected {frame:?} mid-capability")
    }
}

fn send_cap<S: Write>(
    s: &mut S,
    cap_id: &Cell<u64>,
    scope: &CapScope,
    cap: &str,
    op_json: &str,
) -> std::result::Result<u64, String> {
    let args: JsonRpcValue =
        serde_json::from_str(op_json).map_err(|e| format!("capability {cap}: bad op json: {e}"))?;
    scope.check(cap)?;
    let id = cap_id.get();
    cap_id.set(id.wrapping_add(1));
    write_frame(
        s,
        &Frame::Cap {
            id,
            cap: cap.to_owned(),
            args,
            invoke: Some(scope.invoke),
        },
    )
    .map_err(|e| format!("capability {cap}: send: {e}"))?;
    Ok(id)
}

fn cap_sink<S: Read + Write + 'static>(
    stream: &Rc<RefCell<S>>,
    cap_id: &Rc<Cell<u64>>,
    scope: &CapScope,
) -> CapSink {
    let stream = Rc::clone(stream);
    let cap_id = Rc::clone(cap_id);
    let scope = scope.clone();
    Box::new(move |cap: &str, op_json: &str| {
        let mut s = stream.borrow_mut();
        let id = send_cap(&mut *s, &cap_id, &scope, cap, op_json)?;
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
                Some(
                    Frame::Log { .. }
                    | Frame::CapResult { .. }
                    | Frame::CapStreamChunk { .. }
                    | Frame::CapStreamEnd { .. },
                ) => {}
                Some(other) => return Err(scope.desynced(cap, &other)),
                None => return Err(format!("capability {cap}: connection closed")),
            }
        }
    })
}

fn cap_stream_sink<S: Read + Write + 'static>(
    stream: &Rc<RefCell<S>>,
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
            let mut s = stream.borrow_mut();
            let id = send_cap(&mut *s, &cap_id, &scope, cap, op_json)?;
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
                    Some(
                        Frame::Log { .. }
                        | Frame::CapResult { .. }
                        | Frame::CapStreamChunk { .. }
                        | Frame::CapStreamEnd { .. },
                    ) => {}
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
    fn heartbeat_beats_only_while_a_tool_runs() -> Result<()> {
        let (ours, mut theirs) = UnixStream::pair()?;
        let hb = Heartbeat::start(
            Box::new(ours),
            Arc::new(Mutex::new(())),
            Duration::from_millis(20),
        );
        theirs.set_read_timeout(Some(Duration::from_millis(200)))?;
        assert!(read_frame(&mut theirs).is_err(), "idle: no heartbeat");

        let busy = hb.busy();
        let frame = read_frame(&mut theirs)?.context("peer closed")?;
        assert_eq!(frame, Frame::heartbeat());
        drop(busy);
        drop(hb);
        Ok(())
    }

    #[test]
    fn uncovered_linked_tools_are_refused() -> Result<()> {
        let linked = ["navi.ping".to_owned(), "navi.scan".to_owned()];
        let err = check_tool_coverage("navidrome", &["navidrome.".into()], &linked).unwrap_err();
        assert_eq!(err.tools, linked);
        check_tool_coverage("navidrome", &["navi.".into()], &linked)?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn ambient_set_is_empty() -> bool {
        !rustix::thread::CapabilitySet::all()
            .iter()
            .any(|capability| {
                rustix::thread::capability_is_in_ambient_set(capability).unwrap_or(false)
            })
    }

    #[cfg(target_os = "linux")]
    fn raise_every_permitted_capability_into_ambient() -> Result<()> {
        use rustix::thread::{
            CapabilitySets, capabilities, configure_capability_in_ambient_set, set_capabilities,
        };
        let sets = capabilities(None)?;
        set_capabilities(
            None,
            CapabilitySets {
                inheritable: sets.permitted,
                ..sets
            },
        )?;
        for capability in sets.permitted.iter() {
            configure_capability_in_ambient_set(capability, true)?;
        }
        assert_eq!(ambient_set_is_empty(), sets.permitted.is_empty());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn serving_clears_the_inherited_ambient_capability_set() -> Result<()> {
        let (plugin_end, orca_end) = UnixStream::pair()?;
        let plugin = thread::spawn(move || -> Result<bool> {
            raise_every_permitted_capability_into_ambient()?;
            serve_on(plugin_end, spec())?;
            Ok(ambient_set_is_empty())
        });
        let mut orca = orca_end;
        drop(read_frame(&mut orca)?.context("peer closed")?);
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: required_caps(),
            },
        )?;
        write_frame(&mut orca, &Frame::Shutdown)?;
        let cleared = plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        assert!(cleared);
        Ok(())
    }

    fn required_caps() -> Vec<String> {
        crate::abi::REQUIRED_CAPABILITIES
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn spec() -> PluginSpec {
        PluginSpec {
            name: "test".into(),
            version: "0.0.0".into(),
            prefixes: vec!["test.".into()],
            backends_json: "[]".into(),
            schema_json: crate::backend_def::EMPTY_SCHEMAS.into(),
            backend_dispatch: None,
            api_surfaces: Vec::new(),
            dispatcher: &tool_registry::INVENTORY_DISPATCHER,
        }
    }

    fn be_dispatch(
        tool: &str,
        args: JsonRpcValue,
    ) -> Option<std::result::Result<JsonRpcValue, JsonRpcValue>> {
        let op = tool.strip_prefix("test.__be.")?;
        let mut reply = serde_json::Map::new();
        reply.insert("op".into(), JsonRpcValue::String(op.to_owned()));
        reply.insert("echo".into(), args);
        Some(Ok(JsonRpcValue::Object(reply)))
    }

    #[test]
    fn hybrid_backend_dispatch_handles_backend_ops() -> Result<()> {
        let (plugin_end, orca_end) = UnixStream::pair()?;
        let plugin = thread::spawn(move || {
            let mut s = spec();
            s.backend_dispatch = Some(Box::new(be_dispatch));
            serve_on(plugin_end, s)
        });

        let mut orca = orca_end;
        drop(read_frame(&mut orca)?.context("peer closed")?);
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: required_caps(),
            },
        )?;
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 1,
                tool: "test.__be.start".into(),
                args: json!({"unit": "vm/100"}),
                caller: None,
                call_chain: Vec::new(),
            },
        )?;
        let frame = read_frame(&mut orca)?.context("peer closed")?;
        let Frame::Result { id, ok, value, .. } = frame else {
            panic!("expected Result, got {frame:?}");
        };
        assert_eq!(id, 1);
        assert!(ok, "backend op should succeed");
        assert_eq!(value.pointer("/op"), Some(&serde_json::json!("start")));
        assert_eq!(
            value.pointer("/echo/unit"),
            Some(&serde_json::json!("vm/100"))
        );
        write_frame(&mut orca, &Frame::Shutdown)?;
        plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        Ok(())
    }

    #[test]
    fn error_kind_carries_an_orca_error_kind_only() {
        let invalid: anyhow::Error = contract::OrcaError::invalid("bad").into();
        assert_eq!(error_kind(&invalid).as_deref(), Some("invalid"));
        assert_eq!(error_kind(&anyhow::anyhow!("boom")), None);
    }

    #[test]
    fn handshake_then_unknown_tool_errors_then_shutdown() -> Result<()> {
        let (plugin_end, orca_end) = UnixStream::pair()?;
        let plugin = thread::spawn(move || serve_on(plugin_end, spec()));

        let mut orca = orca_end;
        let frame = read_frame(&mut orca)?.context("peer closed")?;
        let Frame::Hello {
            plugin: hello_plugin,
            protocol,
            ..
        } = frame
        else {
            panic!("expected Hello, got {frame:?}");
        };
        assert_eq!(hello_plugin, "test");
        assert_eq!(protocol, PROTOCOL_VERSION);
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: required_caps(),
            },
        )?;
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 7,
                tool: "test.nope".into(),
                args: json!({}),
                caller: None,
                call_chain: Vec::new(),
            },
        )?;
        let frame = read_frame(&mut orca)?.context("peer closed")?;
        let Frame::Result { id, ok, error, .. } = frame else {
            panic!("expected Result, got {frame:?}");
        };
        assert_eq!(id, 7);
        assert!(!ok);
        assert!(error.is_some());
        write_frame(&mut orca, &Frame::Shutdown)?;
        plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        Ok(())
    }

    fn be_dispatch_fails(
        tool: &str,
        _args: JsonRpcValue,
    ) -> Option<std::result::Result<JsonRpcValue, JsonRpcValue>> {
        tool.strip_prefix("test.__be.")?;
        Some(Err(json!("boom")))
    }

    #[test]
    fn backend_dispatch_error_becomes_failed_result() -> Result<()> {
        let (plugin_end, orca_end) = UnixStream::pair()?;
        let plugin = thread::spawn(move || {
            let mut s = spec();
            s.backend_dispatch = Some(Box::new(be_dispatch_fails));
            serve_on(plugin_end, s)
        });
        let mut orca = orca_end;
        drop(read_frame(&mut orca)?.context("peer closed")?);
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: required_caps(),
            },
        )?;
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 3,
                tool: "test.__be.stop".into(),
                args: json!({}),
                caller: None,
                call_chain: Vec::new(),
            },
        )?;
        let frame = read_frame(&mut orca)?.context("peer closed")?;
        let Frame::Result { id, ok, error, .. } = frame else {
            panic!("expected Result, got {frame:?}");
        };
        assert_eq!(id, 3);
        assert!(!ok);
        let msg = error.context("failed result carries an error")?;
        assert!(msg.contains("backend 'test.__be.stop' failed"), "{msg}");
        assert!(msg.contains("boom"), "{msg}");
        write_frame(&mut orca, &Frame::Shutdown)?;
        plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        Ok(())
    }

    #[test]
    fn invoke_ctx_carries_the_frame_caller_and_nothing_else() {
        let base = minimal_ctx(OrcaEnv::default());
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
        assert_eq!(ctx.call_chain(), ["security".to_owned()]);
        assert!(base.call_chain().is_empty());
        let c = ctx.caller().expect("caller set from the frame");
        assert_eq!((c.username.as_str(), c.role.as_str()), ("alice", "admin"));
        assert!(c.can_mutate);
        assert!(base.caller().is_none(), "the shared base is untouched");
    }

    #[test]
    fn incompatible_welcome_is_rejected() -> Result<()> {
        let (plugin_end, orca_end) = UnixStream::pair()?;
        let plugin = thread::spawn(move || serve_on(plugin_end, spec()));
        let mut orca = orca_end;
        drop(read_frame(&mut orca)?.context("peer closed")?);
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: "1.0".into(),
                capabilities: required_caps(),
            },
        )?;
        let err = plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))?
            .unwrap_err();
        let incompatible = err
            .downcast_ref::<plugin_proto::IncompatibleProtocol>()
            .expect("typed refusal");
        assert_eq!(incompatible.peer, "1.0");
        assert_eq!(incompatible.ours, PROTOCOL_VERSION);
        Ok(())
    }

    #[test]
    fn a_welcome_missing_a_required_capability_is_refused() -> Result<()> {
        let (plugin_end, orca_end) = UnixStream::pair()?;
        let plugin = thread::spawn(move || serve_on(plugin_end, spec()));
        let mut orca = orca_end;
        drop(read_frame(&mut orca)?.context("peer closed")?);
        let offered: Vec<String> = required_caps()
            .into_iter()
            .filter(|c| c != crate::abi::TOOL_CALL)
            .collect();
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: offered,
            },
        )?;
        let err = plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))?
            .unwrap_err();
        let missing = err
            .downcast_ref::<MissingCapabilities>()
            .expect("typed refusal");
        assert_eq!(missing.missing, [crate::abi::TOOL_CALL]);
        Ok(())
    }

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
            dispatcher: &tool_registry::INVENTORY_DISPATCHER,
        };

        let surface = declared_surface(&spec).expect("surface builds");
        assert_eq!(surface.pointer("/name"), Some(&serde_json::json!("unraid")));
        assert_eq!(
            surface.pointer("/version"),
            Some(&serde_json::json!("0.1.1-rc.9"))
        );

        let caps = surface
            .pointer("/backends/0/capabilities")
            .and_then(JsonRpcValue::as_array)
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
                    dispatcher: &tool_registry::INVENTORY_DISPATCHER,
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
                capabilities: required_caps(),
            },
        )
        .unwrap();
        (plugin, orca, api_surfaces)
    }

    #[test]
    fn hello_advertises_embedded_surfaces_with_their_sha256() -> Result<()> {
        let (plugin, mut orca, refs) = welcomed(vec![("main".into(), SURFACE)]);
        assert_eq!(
            refs,
            vec![ApiSurfaceRef {
                name: "main".into(),
                sha256: crate::hash::sha256_hex(SURFACE),
                format: API_SURFACE_FORMAT.into(),
            }]
        );
        write_frame(&mut orca, &Frame::Shutdown)?;
        plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        Ok(())
    }

    #[test]
    fn surface_get_returns_the_embedded_body() -> Result<()> {
        let (plugin, mut orca, _) = welcomed(vec![("main".into(), SURFACE)]);
        write_frame(
            &mut orca,
            &Frame::SurfaceGet {
                id: 3,
                name: "main".into(),
            },
        )?;
        let Frame::Surface {
            id,
            ok,
            body,
            error,
        } = read_frame(&mut orca)?.context("peer closed")?
        else {
            panic!("expected Surface")
        };
        assert_eq!((id, ok, error), (3, true, None));
        assert_eq!(body.as_bytes(), SURFACE);
        assert_eq!(
            crate::hash::sha256_hex(body.as_bytes()),
            crate::hash::sha256_hex(SURFACE)
        );
        write_frame(&mut orca, &Frame::Shutdown)?;
        plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        Ok(())
    }

    #[test]
    fn surface_get_for_an_unknown_name_errors() -> Result<()> {
        let (plugin, mut orca, _) = welcomed(vec![("main".into(), SURFACE)]);
        write_frame(
            &mut orca,
            &Frame::SurfaceGet {
                id: 4,
                name: "other".into(),
            },
        )?;
        let Frame::Surface {
            id,
            ok,
            body,
            error,
        } = read_frame(&mut orca)?.context("peer closed")?
        else {
            panic!("expected Surface")
        };
        assert_eq!(id, 4);
        assert!(!ok);
        assert!(body.is_empty());
        assert!(error.context("result carries an error")?.contains("other"));
        write_frame(&mut orca, &Frame::Shutdown)?;
        plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        Ok(())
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

    fn cap_calling(
        tool: &str,
        _args: JsonRpcValue,
    ) -> Option<std::result::Result<JsonRpcValue, JsonRpcValue>> {
        tool.strip_prefix("test.__be.")?;
        Some(
            match crate::capsink::cap_route("db.op", "{}").expect("sink installed") {
                Ok(v) => Ok(JsonRpcValue::String(v)),
                Err(e) => Err(JsonRpcValue::String(format!("{e:#}"))),
            },
        )
    }

    fn cap_plugin() -> (thread::JoinHandle<Result<()>>, UnixStream) {
        let (plugin_end, mut orca) = UnixStream::pair().unwrap();
        let plugin = thread::spawn(move || {
            let mut s = spec();
            s.backend_dispatch = Some(Box::new(cap_calling));
            serve_session(plugin_end, s, None, OrcaEnv::default())
        });
        drop(read_frame(&mut orca).unwrap().unwrap());
        write_frame(
            &mut orca,
            &Frame::Welcome {
                protocol: PROTOCOL_VERSION.into(),
                capabilities: required_caps(),
            },
        )
        .unwrap();
        write_frame(
            &mut orca,
            &Frame::Invoke {
                id: 7,
                tool: "test.__be.go".into(),
                args: JsonRpcValue::Null,
                caller: None,
                call_chain: Vec::new(),
            },
        )
        .unwrap();
        (plugin, orca)
    }

    #[test]
    fn cap_frames_carry_the_invoke_id() -> Result<()> {
        let (plugin, mut orca) = cap_plugin();
        let Frame::Cap { id, invoke, .. } = read_frame(&mut orca)?.context("peer closed")? else {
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
        )?;
        let frame = read_frame(&mut orca)?.context("peer closed")?;
        let Frame::Result { id, ok, .. } = frame else {
            panic!("expected Result, got {frame:?}");
        };
        assert!(id == 7 && ok);
        write_frame(&mut orca, &Frame::Shutdown)?;
        plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))??;
        Ok(())
    }

    #[test]
    fn a_non_capability_frame_mid_capability_ends_the_session() -> Result<()> {
        let (plugin, mut orca) = cap_plugin();
        let Frame::Cap { .. } = read_frame(&mut orca)?.context("peer closed")? else {
            panic!("expected Cap")
        };
        write_frame(&mut orca, &Frame::Shutdown)?;
        let err = plugin
            .join()
            .map_err(|_| anyhow::anyhow!("thread panicked"))?
            .unwrap_err();
        assert!(format!("{err:#}").contains("protocol desync"), "{err:#}");
        assert_eq!(read_frame(&mut orca)?, None, "no Result written");
        Ok(())
    }

    #[test]
    fn sink_refuses_after_its_invoke_ended() -> Result<()> {
        let (plugin_end, mut orca) = UnixStream::pair()?;
        let stream = Rc::new(RefCell::new(plugin_end));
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
        assert_eq!(read_frame(&mut orca)?, None, "no Cap written");
        Ok(())
    }

    #[test]
    fn a_classified_backend_error_keeps_its_kind() -> Result<()> {
        let wire = contract::invoke_error_value(&anyhow::Error::from(
            contract::OrcaError::forbidden("exec refused"),
        ));
        let e = backend_error("unit.__backend.docker.invoke", &wire);
        assert_eq!(error_kind(&e).as_deref(), Some("forbidden"));
        let message = structured_error(&e)
            .get("message")
            .and_then(JsonRpcValue::as_str)
            .context("structured error has a message")?
            .to_owned();
        assert!(message.starts_with("permission denied"), "{message}");
        Ok(())
    }

    #[test]
    fn an_untyped_backend_error_names_the_backend() {
        let e = backend_error(
            "unit.__backend.docker.invoke",
            &JsonRpcValue::String("boom".into()),
        );
        assert_eq!(error_kind(&e), None);
        assert_eq!(
            e.to_string(),
            "backend 'unit.__backend.docker.invoke' failed: boom"
        );
    }
}
