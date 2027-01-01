#![expect(
    clippy::disallowed_types,
    reason = "the tool registry dispatches raw MCP/JSON-RPC args and results by tool name"
)]

use anyhow::Result;
#[cfg(feature = "server")]
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};

#[cfg(feature = "server")]
pub const PEER_HEADER: &str = "x-orca-peer";

/// Marker request extension: the request authenticated with a token that
/// resolves to no user, so it carries no role. It must never borrow the
/// ctx's ambient host-operator identity, which is an admin.
#[cfg(feature = "server")]
#[derive(Clone, Debug, Copy)]
pub struct UnboundCaller;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

use contract::ToolCtx;
use tool_registry::{ErasedTool, value_to_text, with_id};

// ── Cache ────────────────────────────────────────────────────────────────────

struct ToolCache {
    /// Stable order from inventory walk; used for `mcp_definitions` /
    /// `names` / `role_table` so output is deterministic per build.
    ordered: &'static [Box<dyn ErasedTool>],
    /// Name → index into `ordered`. `dispatch` and friends look up here.
    by_name: HashMap<&'static str, usize>,
    /// One message per id claimed by two tools.
    id_conflicts: Vec<String>,
}

static CACHE: OnceLock<ToolCache> = OnceLock::new();

fn cache() -> &'static ToolCache {
    CACHE.get_or_init(|| {
        let ordered = tool_registry::registered_tools();
        let by_name = ordered
            .iter()
            .enumerate()
            .map(|(i, t)| (t.name(), i))
            .collect();
        let (_, id_conflicts) = index_ids(ordered);
        ToolCache {
            ordered,
            by_name,
            id_conflicts,
        }
    })
}

fn index_ids(ordered: &[Box<dyn ErasedTool>]) -> (HashMap<&'static str, usize>, Vec<String>) {
    let mut by_id: HashMap<&'static str, usize> = HashMap::new();
    let mut conflicts = Vec::new();
    for (i, tool) in ordered.iter().enumerate() {
        let id = tool.id();
        match by_id.get(id) {
            Some(&first) => conflicts.push(format!(
                "tool id {id} is declared by both `{}` and `{}`",
                ordered.get(first).map_or("?", |t| t.name()),
                tool.name()
            )),
            None => {
                by_id.insert(id, i);
            }
        }
    }
    (by_id, conflicts)
}

/// Fails, naming both tools, when two registered tools share an id.
pub fn validate_tool_ids() -> Result<()> {
    conflicts_to_result(&cache().id_conflicts)
}

fn conflicts_to_result(conflicts: &[String]) -> Result<()> {
    if conflicts.is_empty() {
        return Ok(());
    }
    anyhow::bail!("{}", conflicts.join("; "))
}

pub(crate) fn find(name: &str) -> Option<&'static dyn ErasedTool> {
    let c = cache();
    c.by_name
        .get(name)
        .and_then(|i| c.ordered.get(*i))
        .map(AsRef::as_ref)
}

// ── Dynamic (loaded-plugin) fallback hook ──────────────────────────────────────
//
// `dispatch` knows only the statically-linked `inventory` registry. Runtime
// subprocess plugins live in `plugin-loader`'s registry, which `dispatch` cannot
// depend on (plugin-loader → dispatch). To keep one tool namespace across REST
// / MCP / CLI without a dependency cycle, the host installs a *fallback* here
// at startup: a synchronous `(name, args) -> Option<Result<Value>>` that returns
// `Some` iff a loaded plugin owns the name. `dispatch` consults it on a miss.
// This inverts the dependency — `dispatch` holds a fn pointer the server wires —
// rather than re-exporting plugin-loader.

/// Returns `Some(result)` iff a dynamically-loaded plugin owns `name`. The
/// identity a plugin may act for is the ctx's verified caller
/// ([`ToolCtx::verified_caller`]), never the host operator.
type DynamicInvoker = dyn Fn(&str, &Value, &ToolCtx) -> Option<Result<Value>> + Send + Sync;

/// Returns the JSON tool defs (`{name, description, input_schema, output_schema}`)
/// of every dynamically-loaded plugin, for merging into list surfaces.
type DynamicDefs = dyn Fn() -> Vec<Value> + Send + Sync;

static DYNAMIC_INVOKER: OnceLock<Box<DynamicInvoker>> = OnceLock::new();
static DYNAMIC_DEFS: OnceLock<Box<DynamicDefs>> = OnceLock::new();

pub fn set_dynamic_dispatch(invoke: Box<DynamicInvoker>, defs: Box<DynamicDefs>) {
    if DYNAMIC_INVOKER.set(invoke).is_err() {
        tracing::warn!("dynamic dispatch fallback already installed; ignoring second install");
    }
    if DYNAMIC_DEFS.set(defs).is_err() {
        tracing::warn!("dynamic tool defs already installed; ignoring second install");
    }
}

#[cfg(feature = "in-process")]
async fn dynamic_dispatch(name: &str, args: &Value, ctx: &ToolCtx) -> Option<Result<Value>> {
    let invoker = DYNAMIC_INVOKER.get()?;
    let (owned, args, ctx) = (name.to_owned(), args.clone(), ctx.clone());
    let env = &ctx.config.env;
    let permits = invoke_permits(env.plugin_invoke_threads);
    let result = run_off_worker(permits, env.plugin_permit_wait, move || {
        invoker(&owned, &args, &ctx)
    })
    .await;
    match result {
        Ok(found) => found,
        Err(e) => Some(Err(e.context(format!("plugin tool '{name}'")))),
    }
}

/// Without `in-process` no host installs an invoker, so nothing to bound.
#[cfg(not(feature = "in-process"))]
async fn dynamic_dispatch(name: &str, args: &Value, ctx: &ToolCtx) -> Option<Result<Value>> {
    DYNAMIC_INVOKER.get().and_then(|f| f(name, args, ctx))
}

#[cfg(feature = "in-process")]
fn invoke_permits(threads: std::num::NonZeroUsize) -> Arc<tokio::sync::Semaphore> {
    static PERMITS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    Arc::clone(PERMITS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(threads.get()))))
}

/// Run blocking `f` on its own thread, holding a permit from `permits` for the
/// thread's whole life so a hung call keeps counting against the cap. Only the
/// wait for a permit is bounded, by `permit_wait`.
#[cfg(feature = "in-process")]
async fn run_off_worker<T: Send + 'static>(
    permits: Arc<tokio::sync::Semaphore>,
    permit_wait: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let span = tracing::Span::current();
    let permit = tokio::time::timeout(permit_wait, permits.acquire_owned())
        .await
        .map_err(|_| {
            anyhow::anyhow!("timed out after {permit_wait:?} waiting for a plugin invoke thread")
        })?
        .map_err(|e| anyhow::anyhow!("plugin invoke pool closed: {e}"))?;
    let (tx, rx) = futures::channel::oneshot::channel();
    std::thread::Builder::new()
        .name("plugin-invoke".into())
        .spawn(move || {
            let _permit = permit;
            // A dropped receiver means the caller went away; nothing to report.
            tx.send(span.in_scope(f)).ok();
        })
        .map_err(|e| anyhow::anyhow!("spawn plugin invoke thread: {e}"))?;
    rx.await
        .map_err(|_| anyhow::anyhow!("plugin invoke thread panicked"))
}

/// JSON tool defs contributed by loaded plugins. Empty when no fallback
/// is installed.
pub fn dynamic_tool_defs() -> Vec<Value> {
    DYNAMIC_DEFS.get().map(|f| f()).unwrap_or_default()
}

/// True iff a loaded plugin owns `name` (via the installed fallback).
#[must_use]
pub fn dynamic_owns(name: &str) -> bool {
    dynamic_tool_defs()
        .iter()
        .any(|d| d.get("name").and_then(|n| n.as_str()) == Some(name))
}

// ── Ambient inputs (surface-parity) ────────────────────────────────────────────
//
// Peer-dispatch and correlation-id are *ambient* tool inputs: they ride
// alongside a tool's own args on every surface, delivered by whatever channel
// that transport offers — CLI global `--peer` flag, REST `X-Orca-Peer` /
// `x-correlation-id` headers, and (on JSON-RPC, which has no header/flag
// channel for a tool call) reserved keys inside the MCP `arguments` object.
// They are stripped before the tool's typed `Args` deserialization and folded
// onto `ToolCtx`, so the universal macro-emitted peer-dispatch stanza fires for
// EVERY `remote_ok` tool with zero per-tool code. This keeps MCP at full parity
// with CLI/REST automatically — a new `#[orca_tool]` is peer-dispatchable on all
// three surfaces the moment it exists.

/// Reserved MCP `arguments` key carrying a remote peer hostname. Mirrors the
/// REST `X-Orca-Peer` header and the CLI `--peer` flag.
pub const AMBIENT_PEER_KEY: &str = "peer";
/// Optional target-system argument on plugin and unit ops: the system's UUID.
/// Resolved and routed by [`dispatch`]; stripped before the op runs unless the
/// op's own schema declares it.
pub const SYSTEM_ID_KEY: &str = "systemId";
/// Reserved MCP `arguments` key carrying a correlation id. Mirrors the REST
/// `x-correlation-id` header.
pub(crate) const AMBIENT_CORRELATION_KEY: &str = "correlation_id";

/// A caller-supplied peer selector. Absent is `None`; a blank or non-string
/// value is refused, since reading it as "no peer" would run the call locally
/// when the caller asked for somewhere else.
pub(crate) fn peer_selector(
    raw: Option<&Value>,
) -> std::result::Result<Option<String>, contract::OrcaError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Some(s) = raw.as_str() else {
        return Err(invalid_peer("a peer selector must be a string"));
    };
    match s.trim() {
        "" => Err(invalid_peer(
            "a blank peer selector does not mean this system; omit it to run here",
        )),
        s => Ok(Some(s.to_owned())),
    }
}

fn invalid_peer(why: &str) -> contract::OrcaError {
    contract::OrcaError::invalid(format!("{AMBIENT_PEER_KEY}: {why}")).with_code("args.invalid")
}

pub type Ambient = (Value, Option<String>, Option<String>);

pub fn take_ambient(mut args: Value) -> std::result::Result<Ambient, contract::OrcaError> {
    let peer = peer_selector(
        args.as_object_mut()
            .and_then(|obj| obj.remove(AMBIENT_PEER_KEY))
            .as_ref(),
    )?;
    let correlation_id = take_correlation_id(&mut args);
    Ok((args, peer, correlation_id))
}

/// Removes the ambient `correlation_id` key from an args object, returning its
/// trimmed value when it is a non-blank string.
fn take_correlation_id(args: &mut Value) -> Option<String> {
    args.as_object_mut()?
        .remove(AMBIENT_CORRELATION_KEY)
        .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
        .filter(|s| !s.is_empty())
}

/// Advertise the ambient `peer` property on an MCP `inputSchema` for a
/// peer-dispatchable (`remote_ok`) tool, so clients discover that any tool can
/// be aimed at a mesh peer. Local-only tools are left untouched — they reject a
/// peer target by design. Idempotent: never overrides a tool's own field.
fn advertise_ambient(mut schema: Value, remote_ok: bool) -> Value {
    if !remote_ok {
        return schema;
    }
    let Some(obj) = schema.as_object_mut() else {
        return schema;
    };
    let props = obj.entry("properties").or_insert_with(|| json!({}));
    if let Some(props) = props.as_object_mut() {
        props.entry(AMBIENT_PEER_KEY).or_insert_with(|| {
            json!({
                "type": "string",
                "description": "Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host."
            })
        });
    }
    schema
}

/// Advertise the optional [`SYSTEM_ID_KEY`] target on a plugin/unit op schema.
/// Never overrides an op's own field of that name.
pub(crate) fn advertise_system(mut schema: Value) -> Value {
    let Some(obj) = schema.as_object_mut() else {
        return schema;
    };
    let props = obj.entry("properties").or_insert_with(|| json!({}));
    if let Some(props) = props.as_object_mut() {
        props.entry(SYSTEM_ID_KEY).or_insert_with(|| {
            json!({
                "type": "string",
                "format": "uuid",
                "x-orca-ref": "system",
                "description": "Optional. UUID of the system to run this on. Omit to run on this system."
            })
        });
    }
    schema
}

/// True when an op's own input schema has a `systemId` field, so the value is
/// the op's argument rather than a routing target.
pub(crate) fn declares_system(name: &str) -> bool {
    let has = |schema: Option<&Value>| {
        schema
            .and_then(|s| s.get("properties"))
            .and_then(|p| p.get(SYSTEM_ID_KEY))
            .is_some()
    };
    if let Some(tool) = find(name) {
        return has(Some(&tool.input_schema()));
    }
    dynamic_tool_defs()
        .iter()
        .find(|d| d.get("name").and_then(|n| n.as_str()) == Some(name))
        .is_some_and(|d| has(d.get("input_schema")))
        || crate::unit_surface::unit_ops()
            .iter()
            .find(|op| op.name == name)
            .is_some_and(|op| has(Some(&op.input_schema)))
}

/// Pull a `systemId` target out of `args` and resolve it against the mesh
/// roster. `Ok(None)` means run here (absent, or names this system);
/// `Ok(Some(id))` is the remote system's machine id to forward to.
async fn take_system_target(name: &str, args: &mut Value, ctx: &ToolCtx) -> Result<Option<String>> {
    if args.get(SYSTEM_ID_KEY).is_none() || declares_system(name) {
        return Ok(None);
    }
    if find(name).is_some() {
        anyhow::bail!("{name} does not take {SYSTEM_ID_KEY}; it runs only on this system");
    }
    if ctx.peer().is_some() {
        anyhow::bail!("conflicting routing target: use {SYSTEM_ID_KEY} alone");
    }
    let raw = args
        .as_object_mut()
        .and_then(|o| o.remove(SYSTEM_ID_KEY))
        .unwrap_or(Value::Null);
    let Some(sel) = raw
        .as_str()
        .map(str::trim)
        .filter(|s| utils::id::is_uuidv7(s))
    else {
        anyhow::bail!("{SYSTEM_ID_KEY}: must be a system UUID; omit it to run here, got {raw}");
    };
    let svc = ctx
        .service::<Arc<dyn contract::RemoteExec>>()
        .map_err(|_| anyhow::anyhow!("unknown system `{sel}`: no mesh transport to resolve it"))?;
    let peers = svc.peers().await?;
    match peers.iter().find(|p| p.id.eq_ignore_ascii_case(sel)) {
        None => anyhow::bail!("unknown system `{sel}`"),
        Some(p) if p.is_local => Ok(None),
        Some(p) => Ok(Some(p.id.clone())),
    }
}

#[must_use]
pub fn dispatchable(name: &str, args: &Value) -> bool {
    locally_owned(name) || peer_routable(name) || args.get(SYSTEM_ID_KEY).is_some()
}

// ── MCP ──────────────────────────────────────────────────────────────────────

/// Build the JSON array for `tools/list`.
pub fn mcp_definitions() -> Vec<Value> {
    let mut defs: Vec<Value> = cache()
        .ordered
        .iter()
        .map(|t| {
            json!({
                "id": t.id(),
                "name": t.name(),
                "description": t.description(),
                "inputSchema": advertise_ambient(t.input_schema(), t.remote_ok()),
                "annotations": crate::verb_meta::VerbMeta::of_tool(t.as_ref()).mcp_annotations(),
            })
        })
        .collect();
    // Merge dynamically-loaded plugin tools so `tools/list` surfaces
    // them alongside the static registry. `dynamic_tool_defs` carries the
    // plugin manifest shape (`input_schema`); remap to MCP's `inputSchema`.
    for d in dynamic_tool_defs() {
        let name = d.get("name").and_then(Value::as_str).unwrap_or_default();
        let mut def = plugin_mcp_def(PluginMcpDef {
            id: d.get("id").and_then(Value::as_str),
            name,
            description: d.get("description").and_then(Value::as_str).unwrap_or_default(),
            input_schema: d
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object" })),
            meta: crate::verb_meta::PluginVerbDecl::parse(&d)
                .ok()
                .map(|decl| decl.meta()),
        });
        def["execute_gated"] = Value::Bool(crate::tool_roles::plugin_execute_gated(name));
        defs.push(def);
    }
    // Merge the live, plugin-driven unit surface (unit.<kind>.<verb|action>),
    // built from the current provider catalog — already in MCP `inputSchema` shape.
    defs.extend(crate::unit_surface::unit_mcp_defs());
    // The two fixed diagnostics ops (diagnostics.diagnose / .repair).
    defs.extend(crate::diagnostics_surface::diagnostics_mcp_defs());
    // The three fixed UPS ops (ups.state / .config / .configure).
    defs.extend(crate::ups_surface::ups_mcp_defs());
    defs.extend(crate::tunnel_surface::tunnel_mcp_defs());
    defs.extend(crate::vpn_surface::vpn_mcp_defs());
    defs.extend(peer_tool_defs(&defs));
    defs
}

struct PluginMcpDef<'a> {
    id: Option<&'a str>,
    name: &'a str,
    description: &'a str,
    input_schema: Value,
    meta: Option<crate::verb_meta::VerbMeta>,
}

fn plugin_mcp_def(def: PluginMcpDef<'_>) -> Value {
    with_id(
        json!({
            "name": def.name,
            "description": def.description,
            "inputSchema": advertise_system(def.input_schema),
            "annotations": def.meta.map_or_else(|| json!({}), crate::verb_meta::VerbMeta::mcp_annotations),
        }),
        def.id,
    )
}

fn peer_tool_defs(local: &[Value]) -> Vec<Value> {
    let local: std::collections::HashSet<&str> = local
        .iter()
        .filter_map(|d| d.get("name").and_then(Value::as_str))
        .collect();
    crate::peer_tools::routable()
        .into_iter()
        .filter(|p| !local.contains(p.tool.name.as_str()) && !locally_owned(&p.tool.name))
        .map(|p| {
            let mut def = plugin_mcp_def(PluginMcpDef {
                id: p.tool.id.as_deref(),
                name: &p.tool.name,
                description: &p.tool.description,
                input_schema: p.tool.input_schema.clone(),
                meta: Some(p.tool.meta),
            });
            def["systemIds"] = json!(p.system_ids);
            def
        })
        .collect()
}

pub(crate) fn locally_owned(name: &str) -> bool {
    find(name).is_some()
        || dynamic_owns(name)
        || crate::unit_surface::unit_owns(name)
        || crate::diagnostics_surface::diagnostics_owns(name)
        || crate::ups_surface::ups_owns(name)
        || crate::tunnel_surface::tunnel_owns(name)
        || crate::vpn_surface::vpn_owns(name)
}

#[must_use]
pub fn peer_routable(name: &str) -> bool {
    !locally_owned(name)
        && matches!(
            crate::peer_tools::resolve(name),
            crate::peer_tools::Resolution::Owner { .. }
        )
}

#[must_use]
pub fn tool_manifest_json() -> String {
    tool_registry::registered_manifest_json()
}

/// Dispatch a `tools/call` by name, returning a structured JSON value.
/// Returns `Err` for unknown tool names.
pub async fn dispatch(name: &str, args: Value, ctx: &ToolCtx) -> Result<Value> {
    if tool_registry::dry_run_requested(&args)? {
        let result = dispatch_inner(name, args.clone(), ctx).await?;
        return Ok(crate::plan_store::record(name, &args, ctx, result));
    }
    let result = dispatch_inner(name, args, ctx).await;
    #[cfg(feature = "in-process")]
    if crate::tool_roles::is_data_mutation(name) {
        contract::swr::forget_container_listings();
    }
    match crate::action_sink::sink() {
        Some(sink) => {
            let caller = ctx.relay_caller();
            crate::action_sink::record(sink, name, caller.as_ref(), result)
        }
        None => result,
    }
}

pub(crate) async fn dispatch_unrecorded(name: &str, args: Value, ctx: &ToolCtx) -> Result<Value> {
    dispatch_inner(name, args, ctx).await
}

async fn dispatch_inner(name: &str, args: Value, ctx: &ToolCtx) -> Result<Value> {
    #[cfg(feature = "in-process")]
    if ctx.verified_caller().is_some() {
        let Some(key) = CORE_VERB_KEY.get() else {
            tracing::error!(tool = name, "core-verb key not initialized; refusing verb");
            anyhow::bail!("dispatch is not initialized; refusing '{name}'");
        };
        if let Some(verb) = core_verb(key, name, &args, ctx) {
            return key.scope(verb, dispatch_verb(name, args, ctx)).await;
        }
    }
    dispatch_verb(name, args, ctx).await
}

pub(crate) fn dispatch_boxed<'a>(
    name: &'a str,
    args: contract::JsonAny,
    ctx: &'a ToolCtx,
) -> futures::future::BoxFuture<'a, Result<contract::JsonAny>> {
    Box::pin(async move { dispatch(name, args.0, ctx).await.map(contract::JsonAny) })
}

pub(crate) fn init_dispatcher() -> Result<()> {
    #[cfg(feature = "in-process")]
    init()?;
    Ok(())
}

#[cfg(feature = "in-process")]
static CORE_VERB_KEY: OnceLock<contract::invocation_scope::CoreVerbKey> = OnceLock::new();

#[cfg(feature = "in-process")]
pub fn init() -> std::result::Result<(), contract::invocation_scope::KeyStolen> {
    // Serializes check-then-claim so concurrent callers can't both see an empty
    // cell and have the loser's `claim()` report the key as stolen.
    static INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = INIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if CORE_VERB_KEY.get().is_some() {
        return Ok(());
    }
    let key = contract::invocation_scope::CoreVerbKey::claim()
        .ok_or(contract::invocation_scope::KeyStolen("core-verb"))?;
    drop(CORE_VERB_KEY.set(key));
    Ok(())
}

#[cfg(feature = "in-process")]
fn core_verb(
    key: &contract::invocation_scope::CoreVerbKey,
    name: &str,
    args: &Value,
    ctx: &ToolCtx,
) -> Option<contract::invocation_scope::CoreVerb> {
    let caller = ctx.verified_caller()?;
    let execute_gated = find(name).is_some_and(ErasedTool::execute_gated)
        || crate::tool_roles::plugin_execute_gated(name);
    let dry_run = ctx.dry_run() || tool_registry::dry_run_requested(args).unwrap_or(true);
    let verb = key.verb(
        contract::invocation_scope::VerbCaller {
            user_id: caller.user_id.clone(),
            username: caller.username.clone(),
            role: caller.role.clone(),
            can_mutate: caller.can_mutate,
        },
        crate::tool_roles::required_role(name),
        contract::invocation_scope::VerbGates::NONE
            .execute_gated(execute_gated)
            .dry_run(dry_run)
            .local(ctx.local_transport())
            .second_factor(ctx.second_factor()),
    );
    Some(key.chained(verb, ctx.call_chain().to_vec(), ctx.call_budget().cloned()))
}

// `dynamic_dispatch` runs before these surfaces, so a plugin tool of the same
// name would take the call and ignore `dryRun`.
fn fixed_surface_dry_run_ok(name: &str) -> bool {
    (crate::unit_surface::unit_dry_run_ok(name)
        || crate::tunnel_surface::tunnel_dry_run_ok(name)
        || crate::vpn_surface::vpn_dry_run_ok(name))
        && !dynamic_owns(name)
}

async fn dispatch_verb(name: &str, mut args: Value, ctx: &ToolCtx) -> Result<Value> {
    if let Some(system) = take_system_target(name, &mut args, ctx).await? {
        refuse_unverifiable_remote_dry_run(name, &system, &args)?;
        return forward_to_peer(&system, name, args, ctx).await;
    }
    if let Some(tool) = find(name) {
        return tool.run_json(args, ctx).await;
    }
    authorize_fallback(name, ctx)?;
    let dry_run = tool_registry::dry_run_requested(&args)?;
    mark_plugin_execution(name, &mut args, dry_run);
    if dry_run && !crate::tool_roles::plugin_dry_run_ok(name) && !fixed_surface_dry_run_ok(name) {
        return Err(unverifiable_dry_run(name, ctx).into());
    }
    if let Some(result) = dynamic_dispatch(name, &args, ctx).await {
        return if dry_run && crate::tool_roles::plugin_dry_run_aware(name) {
            tool_registry::require_dry_run_marked(name, result?)
        } else {
            result
        };
    }
    dispatch_fixed_surfaces(name, args, ctx).await
}

fn refuse_unverifiable_remote_dry_run(name: &str, system: &str, args: &Value) -> Result<()> {
    if !tool_registry::dry_run_requested(args)? || crate::tool_roles::plugin_dry_run_ok(name) {
        return Ok(());
    }
    let msg = if dynamic_owns(name) {
        format!("{name} does not support dryRun on system {system}; run it without dryRun")
    } else {
        format!("{name}: a dry run can't be verified on system {system}; run it without dryRun")
    };
    Err(contract::OrcaError::invalid(msg)
        .with_code("args.invalid")
        .into())
}

fn mark_plugin_execution(name: &str, args: &mut Value, dry_run: bool) {
    if crate::tool_roles::plugin_execute_gated(name)
        && let Some(obj) = args.as_object_mut()
    {
        obj.remove(contract::plan::EXECUTE_FIELD);
        if !dry_run {
            obj.remove(contract::plan::DRY_RUN_FIELD);
            obj.insert(contract::plan::EXECUTE_FIELD.into(), Value::Bool(true));
        }
    } else if dry_run
        && crate::tool_roles::plugin_dry_run_aware(name)
        && let Some(obj) = args.as_object_mut()
    {
        obj.remove(contract::plan::EXECUTE_FIELD);
    }
}

fn unverifiable_dry_run(name: &str, ctx: &ToolCtx) -> contract::OrcaError {
    if locally_owned(name) {
        return contract::OrcaError::invalid(format!("{name} does not support dryRun"))
            .with_code("args.invalid");
    }
    let msg = ctx.peer().map_or_else(
        || format!("{name} is not available on this system; cannot verify dryRun support"),
        |peer| {
            format!(
                "{name} is not on this system, so a dry run can't be verified on {peer}; \
                 run it on that system directly"
            )
        },
    );
    contract::OrcaError::invalid(msg).with_code("args.invalid")
}

async fn dispatch_fixed_surfaces(name: &str, args: Value, ctx: &ToolCtx) -> Result<Value> {
    if let Some(result) = crate::unit_surface::unit_dispatch(
        name,
        &args,
        ctx.verified_caller(),
        ctx.config.env.unit_resolve_timeout,
    )
    .await
    {
        return result;
    }
    if let Some(result) = crate::diagnostics_surface::diagnostics_dispatch(name, &args).await {
        return result;
    }
    if let Some(result) = crate::ups_surface::ups_dispatch(name, &args).await {
        return result;
    }
    if let Some(result) = crate::tunnel_surface::tunnel_dispatch(name, &args).await {
        return result;
    }
    if let Some(result) = crate::vpn_surface::vpn_dispatch(name, &args).await {
        return result;
    }
    forward_unknown_to_peer(name, args, ctx).await
}

/// Role check for the non-static surfaces, mirroring the one `run_json`
/// applies to static tools, so a surface that skips its own gate still cannot
/// reach a plugin/unit/diagnostics/UPS body. A name with no local role is
/// left to the peer forward, whose recipient authorizes it.
fn authorize_fallback(name: &str, ctx: &ToolCtx) -> Result<()> {
    authorize_fallback_role(name, ctx)?;
    // After the role check, so only a caller who already holds the role can
    // learn that a second factor is what stands between them and the tool.
    if crate::tool_roles::second_factor_missing(
        crate::tool_roles::requires_fresh_second_factor(name),
        ctx,
    ) {
        return Err(contract::OrcaError::forbidden(utils::refusal::deny(
            name,
            "requires a verified second factor",
        ))
        .into());
    }
    Ok(())
}

fn authorize_fallback_role(name: &str, ctx: &ToolCtx) -> Result<()> {
    if ctx.has_no_role()
        && let Some(required) = crate::tool_roles::known_role(name)
        && required != "any"
    {
        return Err(contract::OrcaError::forbidden(utils::refusal::deny(
            name,
            &format!("requires role '{required}'; a token with no resolvable user has no role"),
        ))
        .into());
    }
    let (Some(caller), Some(required)) = (ctx.relay_caller(), crate::tool_roles::known_role(name))
    else {
        return Ok(());
    };
    if crate::tool_roles::authorize(
        crate::tool_roles::CallerGrant::new(&caller.role, caller.can_mutate),
        crate::tool_roles::ToolRequirement::new(
            required,
            crate::tool_roles::is_data_mutation(name),
        ),
    ) {
        return Ok(());
    }
    Err(contract::OrcaError::forbidden(utils::refusal::deny(
        name,
        &format!(
            "requires role '{required}'; caller '{}' has '{}'",
            caller.username, caller.role
        ),
    ))
    .into())
}

async fn forward_unknown_to_peer(name: &str, args: Value, ctx: &ToolCtx) -> Result<Value> {
    let peer = match ctx.peer() {
        Some(peer) => peer.to_owned(),
        None => peer_owner(name, ctx)?,
    };
    forward_to_peer(&peer, name, args, ctx).await
}

fn peer_owner(name: &str, ctx: &ToolCtx) -> Result<String> {
    if ctx.relayed() || locally_owned(name) {
        anyhow::bail!("unknown tool: {name}");
    }
    match crate::peer_tools::resolve(name) {
        crate::peer_tools::Resolution::Owner { system_id, .. } => Ok(system_id.into_string()),
        crate::peer_tools::Resolution::Conflict { system_ids } => {
            let ids: Vec<&str> = system_ids.iter().map(utils::id::Id::as_str).collect();
            Err(contract::OrcaError::conflict(format!(
                "{name} is declared differently on systems {}; refusing to route it until they agree",
                ids.join(", ")
            ))
            .with_code("tool.peer_conflict")
            .into())
        }
        crate::peer_tools::Resolution::Unknown => anyhow::bail!("unknown tool: {name}"),
    }
}

/// Runs `verb` on system `system_id` over the mesh as the current caller. For
/// core crates only: plugins reach other systems through the toolkit.
///
/// A call that arrived relayed from a peer is never forwarded again, so two
/// systems that each think the other owns something cannot bounce it forever.
#[cfg(feature = "core")]
pub async fn run_on_system(
    system_id: &str,
    verb: &str,
    args: Value,
    ctx: &ToolCtx,
) -> Result<Value> {
    if let Ok(contract::mesh_relay::RelayingPeer(from)) =
        ctx.service::<contract::mesh_relay::RelayingPeer>()
    {
        anyhow::bail!(
            "{verb} was relayed here from {from}; refusing to relay it on to {system_id}"
        );
    }
    forward_to_peer(system_id, verb, args, ctx).await
}

/// Runs tool `name` on system `peer` over the mesh as the current caller — the
/// path an explicit `peer` takes — and returns its output.
pub(crate) async fn forward_to_peer(
    peer: &str,
    name: &str,
    mut args: Value,
    ctx: &ToolCtx,
) -> Result<Value> {
    let svc = ctx
        .service::<Arc<dyn contract::RemoteExec>>()
        .map_err(|_| {
            anyhow::anyhow!("unknown tool: {name} (no mesh transport to reach peer {peer})")
        })?;
    let dry_run = tool_registry::dry_run_requested(&args)?;
    if let Some(obj) = args.as_object_mut() {
        obj.remove(AMBIENT_PEER_KEY);
        // Only a tool this host knows as execute-gated gets the explicit
        // opt-in; a gated plugin loaded solely on the peer plans unless told.
        // A dry run must never carry `execute`, or an older gate applies it.
        if crate::tool_roles::plugin_execute_gated(name) {
            obj.remove(contract::plan::EXECUTE_FIELD);
            if !dry_run {
                obj.remove(contract::plan::DRY_RUN_FIELD);
                obj.insert(contract::plan::EXECUTE_FIELD.into(), Value::Bool(true));
            }
        } else if dry_run && crate::tool_roles::plugin_dry_run_aware(name) {
            obj.remove(contract::plan::EXECUTE_FIELD);
        }
    }
    let result = svc
        .exec(
            peer,
            name,
            args,
            contract::RemoteCallOrigin {
                caller: ctx.relay_caller(),
                correlation_id: ctx.correlation_id().map(str::to_owned),
            },
        )
        .await?;
    if dry_run && crate::tool_roles::plugin_dry_run_aware(name) {
        return tool_registry::require_dry_run_marked(name, result);
    }
    Ok(result)
}

/// Dispatch and render the result as plain text. MCP + CLI use this; REST
/// uses `dispatch` directly so it gets the structured JSON.
pub async fn dispatch_text(name: &str, args: Value, ctx: &ToolCtx) -> Result<String> {
    let value = dispatch(name, args, ctx).await?;
    Ok(value_to_text(&value))
}

// ── HTTP / REST ──────────────────────────────────────────────────────────────

#[cfg(feature = "server")]
pub fn axum_router(ctx: Arc<ToolCtx>) -> Router {
    // Single wildcard route — the path segment is the tool name.
    Router::new()
        .route("/{name}", post(http_dispatch))
        .with_state(ToolHttpState { ctx })
}

#[cfg(feature = "server")]
#[derive(Clone)]
struct ToolHttpState {
    ctx: Arc<ToolCtx>,
}

#[cfg(feature = "server")]
type HttpReply = std::result::Result<Json<Value>, (StatusCode, Json<Value>)>;

#[cfg(feature = "server")]
type QueryPairs = std::result::Result<Query<Vec<(String, String)>>, QueryRejection>;

#[cfg(feature = "server")]
#[derive(axum::extract::FromRequestParts)]
struct DispatchRequest {
    name: Path<String>,
    caller: Option<Extension<contract::CallerIdentity>>,
    unbound: Option<Extension<UnboundCaller>>,
    headers: HeaderMap,
    query: QueryPairs,
}

#[cfg(feature = "server")]
async fn http_dispatch(
    State(state): State<ToolHttpState>,
    request: DispatchRequest,
    Json(mut args): Json<Value>,
) -> HttpReply {
    let DispatchRequest {
        name: Path(name),
        caller,
        unbound,
        headers,
        query,
    } = request;
    let Query(query) = query.map_err(|e| {
        orca_error_response(
            &contract::OrcaError::invalid(format!("invalid query string: {e}"))
                .with_code("args.invalid"),
        )
    })?;
    apply_dry_run_query(&query, &mut args).map_err(|e| orca_error_response(&e))?;
    // Per-request identity + peer-routing overlay. Both come off the shared
    // ctx via clone-and-mutate so the base ctx stays immutable across
    // concurrent requests. Caller swap: auth middleware → real user identity
    // for caller-token minting on any mesh/exec the tool fires. Peer swap:
    // `X-Orca-Peer: <hostname>` header → universal peer-dispatch trigger,
    // same pathway as the CLI `--peer` flag.
    //
    // Peer is resolved BEFORE the unknown-tool guard: a tool this host never
    // loaded (a peer-only plugin) is not a 404 when an explicit peer is named
    // — `dispatch` forwards it over the mesh. Only 404 when it is unknown AND
    // no peer was given.
    let peer = request_peer(&headers, &mut args).map_err(|e| orca_error_response(&e))?;
    // Always stripped from the body, as on MCP; the header wins when both are set.
    let body_correlation_id = take_correlation_id(&mut args);
    let correlation_id = headers
        .get("x-correlation-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or(body_correlation_id);
    // Unknown-tool guard, deferred until after peer resolution: a peer-only
    // tool forwards over the mesh; a genuinely unknown local call 404s.
    if peer.is_none() && !dispatchable(&name, &args) {
        let oe = contract::OrcaError::not_found(format!("unknown tool: {name}"))
            .with_code("tool.unknown");
        return Err(orca_error_response(&oe));
    }
    let mut ctx = (*state.ctx).clone();
    ctx.set_local_transport(false);
    ctx.set_second_factor(false);
    if unbound.is_some() {
        ctx.set_caller(None);
        ctx.set_unbound(true);
    }
    if let Some(Extension(c)) = caller {
        ctx.set_verified_caller(Some(c.clone()));
        ctx.set_caller(Some(c));
    }
    if let Some(p) = peer {
        ctx.set_peer(Some(p));
    }
    if let Some(cid) = correlation_id {
        ctx.set_correlation_id(Some(cid));
    }
    let ctx_ref: &ToolCtx = &ctx;
    dispatch(&name, args, ctx_ref).await.map(Json).map_err(|e| {
        if let Some(oe) = find_orca_error(&e) {
            let kind = oe.kind;
            let body = serde_json::to_value(oe)
                .unwrap_or_else(|_| json!({ "kind": "internal", "message": "serialize failure" }));
            let status = StatusCode::from_u16(kind.http_status())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            return (status, Json(body));
        }
        let oe = contract::OrcaError::internal(e.to_string());
        orca_error_response(&oe)
    })
}

#[cfg(feature = "server")]
fn request_peer(
    headers: &HeaderMap,
    args: &mut Value,
) -> std::result::Result<Option<String>, contract::OrcaError> {
    let body_peer = args
        .as_object_mut()
        .and_then(|obj| obj.remove(AMBIENT_PEER_KEY));
    let body_peer = peer_selector(body_peer.as_ref())?;
    let header_peer = headers
        .get(PEER_HEADER)
        .map(|v| {
            v.to_str()
                .map(|s| Value::String(s.to_owned()))
                .map_err(|_| invalid_peer("the X-Orca-Peer header is not valid UTF-8"))
        })
        .transpose()?;
    let header_peer = peer_selector(header_peer.as_ref())?;
    match (header_peer, body_peer) {
        (Some(h), Some(b)) if !h.eq_ignore_ascii_case(&b) => Err(invalid_peer(&format!(
            "the X-Orca-Peer header '{h}' and the body peer '{b}' name different systems"
        ))),
        (h, b) => Ok(h.or(b)),
    }
}

/// Fold the `?dryRun=` query opt-in into the args so the gate, the refusal
/// and peer forwarding all see one value. Only `true`/`false` parse, and a
/// body `dryRun` that disagrees is refused rather than one silently winning.
#[cfg(feature = "server")]
fn apply_dry_run_query(
    query: &[(String, String)],
    args: &mut Value,
) -> std::result::Result<(), contract::OrcaError> {
    let field = contract::plan::DRY_RUN_FIELD;
    let invalid = |msg: String| contract::OrcaError::invalid(msg).with_code("args.invalid");
    let mut values = query.iter().filter(|(k, _)| k == field).map(|(_, v)| v);
    let Some(raw) = values.next() else {
        return Ok(());
    };
    if values.next().is_some() {
        return Err(invalid(format!("?{field} given more than once")));
    }
    let dry_run = match raw.as_str() {
        "true" => true,
        "false" => false,
        _ => {
            return Err(invalid(format!(
                "?{field} must be true or false, got '{raw}'"
            )));
        }
    };
    let Some(obj) = args.as_object_mut() else {
        return Err(invalid(format!(
            "?{field} needs a JSON object request body"
        )));
    };
    match obj.get(field) {
        Some(body) if *body != Value::Bool(dry_run) => Err(invalid(format!(
            "?{field}={dry_run} and the body {field} {body} disagree"
        ))),
        _ => {
            obj.insert(field.to_owned(), Value::Bool(dry_run));
            Ok(())
        }
    }
}

/// The classified error behind `e`, if any. `downcast_ref` sees through anyhow
/// context layers, including one that is itself the `OrcaError`; the chain walk
/// finds one held as a std `source()`.
#[cfg(any(feature = "server", test))]
fn find_orca_error(e: &anyhow::Error) -> Option<&contract::OrcaError> {
    e.downcast_ref::<contract::OrcaError>().or_else(|| {
        e.chain()
            .find_map(|c| c.downcast_ref::<contract::OrcaError>())
    })
}

#[cfg(feature = "server")]
fn orca_error_response(oe: &contract::OrcaError) -> (StatusCode, Json<Value>) {
    let status =
        StatusCode::from_u16(oe.kind.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = serde_json::to_value(oe)
        .unwrap_or_else(|_| json!({ "kind": "internal", "message": oe.message }));
    (status, Json(body))
}

// ── Introspection ────────────────────────────────────────────────────────────

/// Returns all registered tool names — used to build CLI help text.
#[must_use]
pub fn names() -> Vec<&'static str> {
    cache().ordered.iter().map(|t| t.name()).collect()
}

/// Names of every registered tool whose `OrcaToolDef::REMOTE_OK` is true.
/// Used to populate the static allowlist for `mesh/exec` dispatch.
#[must_use]
pub fn remote_ok_names() -> Vec<&'static str> {
    cache()
        .ordered
        .iter()
        .filter(|t| t.remote_ok())
        .map(|t| t.name())
        .collect()
}

#[must_use]
pub fn local_only_names() -> Vec<&'static str> {
    cache()
        .ordered
        .iter()
        .filter(|t| !t.remote_ok())
        .map(|t| t.name())
        .collect()
}

/// `(name, required_role)` pairs for every registered tool. Used to install
/// the process-global role lookup the REST middleware consults to gate
/// `/api/v1/*` invocations.
#[must_use]
pub fn role_table() -> Vec<(&'static str, &'static str)> {
    cache()
        .ordered
        .iter()
        .map(|t| (t.name(), t.required_role()))
        .collect()
}

/// Required role for a single tool, or `None` if no such tool is registered.
#[must_use]
pub fn required_role(name: &str) -> Option<&'static str> {
    find(name).map(ErasedTool::required_role)
}

pub(crate) fn tool_callable(name: &str) -> bool {
    find(name).is_some_and(ErasedTool::tool_callable)
}

pub(crate) fn remote_admin(name: &str) -> bool {
    find(name).is_some_and(ErasedTool::remote_admin)
}

#[must_use]
pub fn data_mutation_names() -> Vec<&'static str> {
    cache()
        .ordered
        .iter()
        .filter(|t| t.data_mutation())
        .map(|t| t.name())
        .collect()
}

#[must_use]
pub fn second_factor_names() -> Vec<&'static str> {
    cache()
        .ordered
        .iter()
        .filter(|t| t.requires_second_factor())
        .map(|t| t.name())
        .collect()
}

/// Names of every registered tool that is execute-gated — i.e. executes by
/// default and plans under `dryRun`. Lets a surface (and the conformance test)
/// enumerate them without walking the inventory.
#[must_use]
pub fn execute_gated_names() -> Vec<&'static str> {
    cache()
        .ordered
        .iter()
        .filter(|t| t.execute_gated())
        .map(|t| t.name())
        .collect()
}

/// Names of every registered ungated tool that honours `dryRun` in its own
/// body.
#[must_use]
pub fn dry_run_aware_names() -> Vec<&'static str> {
    cache()
        .ordered
        .iter()
        .filter(|t| t.dry_run_aware())
        .map(|t| t.name())
        .collect()
}

/// Names of every registered tool that clears its apply opt-ins before a dry
/// run is forwarded to a peer.
#[must_use]
pub fn dry_run_neutralized_names() -> Vec<&'static str> {
    cache()
        .ordered
        .iter()
        .filter(|t| t.dry_run_neutralizes())
        .map(|t| t.name())
        .collect()
}

/// Whether a statically-linked (inventory) tool with this name exists. Used by
/// the runtime plugin loader to reject a plugin tool that would shadow a
/// built-in one.
#[must_use]
pub fn tool_exists(name: &str) -> bool {
    find(name).is_some()
}

// ── CLI ──────────────────────────────────────────────────────────────────────

#[must_use]
pub fn clap_command() -> clap::Command {
    crate::cli::build_root(clap::Command::new("orca"))
}

/// How the CLI passes arguments to a tool.
#[derive(Debug)]
pub enum CliArgs {
    /// `--json '{"mode":"hybrid"}'`
    Json(String),
    /// `mode=hybrid enabled=true`
    Pairs(Vec<String>),
}

/// Execute a tool by name, accepting args as a JSON string or `key=value`
/// pairs. Used by `orca exec <name> [--json '{...}' | key=value ...]`.
pub async fn cli_dispatch(name: &str, raw_args: CliArgs, ctx: &ToolCtx) -> Result<String> {
    let args_json = match raw_args {
        CliArgs::Json(s) => {
            serde_json::from_str(&s).map_err(|e| anyhow::anyhow!("invalid JSON args: {e}"))?
        }
        CliArgs::Pairs(pairs) => {
            let schema = mcp_definitions()
                .into_iter()
                .find(|d| d.get("name").and_then(Value::as_str) == Some(name))
                .and_then(|d| d.get("inputSchema").cloned());
            let mut map = serde_json::Map::new();
            for pair in pairs {
                let (k, v) = pair
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("expected key=value, got: {pair}"))?;
                map.insert(k.to_owned(), pair_value(schema.as_ref(), k, v));
            }
            Value::Object(map)
        }
    };
    dispatch_text(name, args_json, ctx).await
}

pub(crate) fn pair_value(schema: Option<&Value>, key: &str, raw: &str) -> Value {
    let declared = schema.and_then(|root| {
        let props = resolve_ref(root, root)?.get("properties")?;
        let prop = props
            .get(key)
            .or_else(|| props.get(camel_case(key)))
            .or_else(|| props.get(snake_case(key)))?;
        Some((root, prop))
    });
    if let Some((root, prop)) = declared {
        if raw == "null" && admits_null(root, prop) {
            return Value::Null;
        }
        if is_string_schema(root, prop) {
            return Value::String(raw.to_owned());
        }
    }
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

const MAX_REF_DEPTH: usize = 16;

fn resolve_ref<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a Value> {
    let mut current = schema;
    for _ in 0..MAX_REF_DEPTH {
        let Some(reference) = current.get("$ref").and_then(Value::as_str) else {
            return Some(current);
        };
        current = root.pointer(reference.strip_prefix('#')?)?;
    }
    None
}

fn branches(schema: &Value) -> Option<&Vec<Value>> {
    schema
        .get("anyOf")
        .or_else(|| schema.get("oneOf"))
        .and_then(Value::as_array)
}

fn is_null_schema(root: &Value, schema: &Value) -> bool {
    resolve_ref(root, schema).is_some_and(|s| {
        s.get("type").and_then(Value::as_str) == Some("null")
            || s.get("const").is_some_and(Value::is_null)
    })
}

fn is_string_schema(root: &Value, schema: &Value) -> bool {
    let Some(schema) = resolve_ref(root, schema) else {
        return false;
    };
    match schema.get("type") {
        Some(Value::String(t)) => return t == "string",
        Some(Value::Array(types)) => {
            let non_null: Vec<_> = types
                .iter()
                .filter(|t| t.as_str() != Some("null"))
                .collect();
            return !non_null.is_empty()
                && non_null.into_iter().all(|t| t.as_str() == Some("string"));
        }
        _ => {}
    }
    if let Some(value) = schema.get("const") {
        return value.is_string();
    }
    if let Some(parts) = schema.get("allOf").and_then(Value::as_array)
        && parts.iter().any(|p| is_string_schema(root, p))
    {
        return true;
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let non_null: Vec<_> = values.iter().filter(|v| !v.is_null()).collect();
        return !non_null.is_empty() && non_null.into_iter().all(Value::is_string);
    }
    if let Some(branches) = branches(schema) {
        let non_null: Vec<_> = branches
            .iter()
            .filter(|b| !is_null_schema(root, b))
            .collect();
        return !non_null.is_empty() && non_null.into_iter().all(|b| is_string_schema(root, b));
    }
    false
}

fn admits_null(root: &Value, schema: &Value) -> bool {
    let Some(schema) = resolve_ref(root, schema) else {
        return false;
    };
    let typed_null = match schema.get("type") {
        Some(Value::String(t)) => t == "null",
        Some(Value::Array(types)) => types.iter().any(|t| t.as_str() == Some("null")),
        _ => false,
    };
    typed_null
        || schema.get("nullable").and_then(Value::as_bool) == Some(true)
        || schema
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| values.iter().any(Value::is_null))
        || branches(schema).is_some_and(|b| b.iter().any(|b| is_null_schema(root, b)))
}

fn camel_case(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for c in key.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn snake_case(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    for c in key.chars() {
        if c.is_uppercase() {
            out.push('_');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    //! Unit tests for the free-fn dispatchers.
    //!
    //! The process-global cache is shared across tests and built from the
    //! `inventory` slice of this binary. This crate ships no `#[orca_tool]`
    //! definitions, so the cache is empty in unit tests — the inventory
    //! walk + populated-dispatch path is exercised in `fleet::inventory_tests`
    //! where every domain crate is linked in.
    use super::*;
    use anyhow::Result;
    use async_trait::async_trait;
    use contract::{OrcaTool, OrcaToolDef, ToolCtx};
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    use std::marker::PhantomData;
    use std::sync::Arc;
    use tool_registry::ToolWrapper;

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct EchoArgs {
        message: String,
    }

    struct EchoTool;

    impl OrcaToolDef for EchoTool {
        const ID: &'static str = "019a5c1e-0000-7000-8000-000000000001";
        const NAME: &'static str = "echo.local";
        const DESCRIPTION: &'static str = "Echoes a message.";
        const REQUIRED_ROLE: &'static str = "admin";
        type Args = EchoArgs;
        type Output = String;
    }

    #[async_trait]
    impl OrcaTool for EchoTool {
        async fn run(args: EchoArgs, _ctx: &ToolCtx) -> Result<String> {
            Ok(args.message)
        }
    }

    use tool_registry::test_ctx as make_ctx;

    #[derive(Deserialize, Serialize, JsonSchema)]
    struct AddArgs {
        a: i64,
        b: i64,
    }

    struct AddTool;

    impl OrcaToolDef for AddTool {
        const ID: &'static str = "019a5c1e-0000-7000-8000-000000000002";
        const NAME: &'static str = "add.local";
        const DESCRIPTION: &'static str = "Adds two numbers.";
        const REMOTE_OK: bool = true;
        type Args = AddArgs;
        type Output = String;
    }

    #[async_trait]
    impl OrcaTool for AddTool {
        async fn run(args: AddArgs, _ctx: &ToolCtx) -> Result<String> {
            Ok((args.a + args.b).to_string())
        }
    }

    #[tokio::test]
    async fn erased_wrapper_round_trips_via_run_json() {
        let w = ToolWrapper::<EchoTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let v = e
            .run_json(serde_json::json!({"message": "hi"}), &make_ctx())
            .await
            .unwrap();
        assert_eq!(v, serde_json::json!("hi"));
    }

    #[tokio::test]
    async fn erased_wrapper_add_serializes_typed_output() {
        let w = ToolWrapper::<AddTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let v = e
            .run_json(serde_json::json!({"a": 7, "b": 3}), &make_ctx())
            .await
            .unwrap();
        assert_eq!(v, serde_json::json!("10"));
    }

    #[tokio::test]
    async fn erased_wrapper_invalid_args_returns_named_error() {
        let w = ToolWrapper::<EchoTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let err = e
            .run_json(serde_json::json!({}), &make_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invalid args for echo.local"));
    }

    #[test]
    fn erased_wrapper_forwards_remote_ok_and_required_role() {
        let w = ToolWrapper::<EchoTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        assert!(!e.remote_ok());
        assert_eq!(e.required_role(), "admin");
        let w2 = ToolWrapper::<AddTool>(PhantomData);
        let e2: &dyn ErasedTool = &w2;
        assert!(e2.remote_ok());
        assert_eq!(e2.required_role(), "any");
    }

    #[test]
    fn erased_wrapper_exposes_input_and_output_schemas() {
        let w = ToolWrapper::<AddTool>(PhantomData);
        let e: &dyn ErasedTool = &w;
        let inp = e.input_schema();
        let out = e.output_schema();
        for v in [&inp, &out] {
            let obj = v.as_object().expect("schema is an object");
            assert!(!obj.contains_key("$schema"));
            assert!(!obj.contains_key("title"));
        }
        assert!(inp.to_string().contains('a') && inp.to_string().contains('b'));

        // Exercise the schema methods on EchoTool too, so the
        // `ToolWrapper<EchoTool>` / `schema_for::<EchoArgs>` monomorphizations
        // are executed, not just compiled.
        let echo = ToolWrapper::<EchoTool>(PhantomData);
        let echo_erased: &dyn ErasedTool = &echo;
        assert!(echo_erased.input_schema().is_object());
        assert!(echo_erased.output_schema().is_object());
    }

    #[tokio::test]
    async fn a_data_mutation_expires_container_listings() {
        use contract::swr::Swr;
        use std::sync::LazyLock;
        static LISTING: LazyLock<Swr<u32>> =
            LazyLock::new(|| Swr::new(Duration::from_mins(1)).listing_containers());
        crate::tool_roles::install_mutations(["swr.registry.mutation"]);
        LISTING
            .refresh("registry-mutation", || async { Ok(1) })
            .await;
        dispatch("swr.registry.mutation", serde_json::json!({}), &make_ctx())
            .await
            .ok();
        assert!(LISTING.peek("registry-mutation").is_some_and(|c| c.stale));
    }

    #[tokio::test]
    async fn dispatch_unknown_tool_returns_error() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let err = dispatch("ghost.tool", serde_json::json!({}), &make_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown tool"));
    }

    #[tokio::test]
    async fn dispatch_unknown_tool_with_peer_forwards_over_mesh() {
        use contract::RemoteExec;
        struct SpyExec;
        #[async_trait]
        impl RemoteExec for SpyExec {
            async fn exec(
                &self,
                peer: &str,
                tool: &str,
                args: Value,
                _origin: contract::RemoteCallOrigin,
            ) -> Result<Value> {
                // Echo back what would go on the wire so the test can assert
                // the peer key was stripped before forwarding.
                Ok(serde_json::json!({ "peer": peer, "tool": tool, "args": args }))
            }
        }
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let mut ctx = make_ctx();
        let spy: Arc<dyn RemoteExec> = Arc::new(SpyExec);
        ctx.register_service(spy);
        ctx.set_peer(Some("node-14".into()));

        let out = dispatch(
            "proxmox.cluster_list",
            serde_json::json!({"peer": "node-14"}),
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(out["peer"], "node-14");
        assert_eq!(out["tool"], "proxmox.cluster_list");
        // Ambient peer key stripped so the recipient runs it locally (no bounce).
        assert!(
            out["args"].get("peer").is_none(),
            "peer key must be stripped"
        );
    }

    const LOCAL_ID: &str = "0190a1b2-0000-7000-8000-000000000001";
    const REMOTE_ID: &str = "0190a1b2-0000-7000-8000-000000000002";

    struct RosterExec;
    #[async_trait]
    impl contract::RemoteExec for RosterExec {
        async fn peers(&self) -> Result<Vec<contract::PeerRef>> {
            Ok(vec![
                contract::PeerRef {
                    id: LOCAL_ID.into(),
                    name: "here".into(),
                    is_local: true,
                },
                contract::PeerRef {
                    id: REMOTE_ID.into(),
                    name: "there".into(),
                    is_local: false,
                },
            ])
        }
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: Value,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<Value> {
            let dry_run = args.get("dryRun").cloned().unwrap_or(Value::Bool(false));
            Ok(serde_json::json!({ "peer": peer, "tool": tool, "args": args, "dryRun": dry_run }))
        }
    }

    fn roster_ctx() -> ToolCtx {
        let mut ctx = make_ctx();
        let exec: Arc<dyn contract::RemoteExec> = Arc::new(RosterExec);
        ctx.register_service(exec);
        ctx
    }

    #[tokio::test]
    async fn a_tool_loaded_only_on_a_peer_is_listed_and_routed_there() {
        use crate::peer_tools::tests::{decl, manifest, meta};
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let name = "peeronly.repo_list";
        let tool_id = "0190a1b2-0000-7000-8000-0000000000aa";
        let mut tool = decl(name);
        tool.id = Some(tool_id.into());
        tool.meta = meta(
            plugin_abi::ToolRole::Admin,
            crate::verb_meta::VerbEffect::Mutates,
        );
        crate::peer_tools::record(REMOTE_ID, vec![manifest("peeronly", "1.0.0", vec![tool.clone()])]);
        let def = mcp_definitions()
            .into_iter()
            .find(|d| d["name"] == name)
            .expect("peer tool listed");
        assert_eq!(def["systemIds"], serde_json::json!([REMOTE_ID]));
        assert_eq!(def["id"], tool_id);
        assert_eq!(def["annotations"], tool.meta.mcp_annotations());
        assert_eq!(def["annotations"]["readOnlyHint"], false);
        assert!(dispatchable(name, &serde_json::json!({})));
        assert_eq!(crate::tool_roles::known_role(name), Some("admin"));

        let out = dispatch(name, serde_json::json!({ "owner": "x" }), &roster_ctx())
            .await
            .unwrap();
        assert_eq!(out["peer"], REMOTE_ID);
        assert_eq!(out["tool"], name);
        assert_eq!(out["args"], serde_json::json!({ "owner": "x" }));

        crate::peer_tools::forget(REMOTE_ID);
        assert!(!mcp_definitions().iter().any(|d| d["name"] == name));
        let err = dispatch(name, serde_json::json!({}), &roster_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown tool"), "{err}");
    }

    #[tokio::test]
    async fn a_peer_cannot_shadow_a_local_surface() {
        use crate::peer_tools::tests::{decl, manifest};
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let name = crate::diagnostics_surface::DIAGNOSE_TOOL;
        let software = name.split('.').next().unwrap();
        crate::peer_tools::record(REMOTE_ID, vec![manifest(software, "1.0.0", vec![decl(name)])]);
        assert_eq!(mcp_definitions().iter().filter(|d| d["name"] == name).count(), 1);
        assert!(!peer_routable(name));
        crate::peer_tools::forget(REMOTE_ID);
    }

    #[tokio::test]
    async fn a_conflicting_peer_tool_is_refused_not_routed() {
        use crate::peer_tools::tests::{decl, manifest};
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let other = "0190a1b2-0000-7000-8000-0000000000c3";
        let mut changed = decl("split.list");
        changed.input_schema = serde_json::json!({ "type": "object", "required": ["a"] });
        crate::peer_tools::record(REMOTE_ID, vec![manifest("split", "1.0.0", vec![decl("split.list")])]);
        crate::peer_tools::record(other, vec![manifest("split", "1.0.0", vec![changed])]);
        let err = dispatch("split.list", serde_json::json!({}), &roster_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("declared differently"), "{err}");
        assert!(!mcp_definitions().iter().any(|d| d["name"] == "split.list"));
        crate::peer_tools::forget(REMOTE_ID);
        crate::peer_tools::forget(other);
    }

    #[tokio::test]
    async fn dispatch_system_id_remote_forwards_and_strips_it() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let out = dispatch(
            "docker.ps",
            serde_json::json!({ "systemId": REMOTE_ID, "all": true }),
            &roster_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out["peer"], REMOTE_ID);
        assert_eq!(out["tool"], "docker.ps");
        assert_eq!(out["args"], serde_json::json!({ "all": true }));
    }

    #[tokio::test]
    async fn dispatch_system_id_local_runs_here() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        // Local target → not forwarded; no local owner, so it is unknown here.
        let err = dispatch(
            "docker.ps",
            serde_json::json!({ "systemId": LOCAL_ID }),
            &roster_ctx(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("unknown tool"), "got: {err}");
    }

    #[tokio::test]
    async fn dispatch_system_id_unknown_errors() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let id = "0190a1b2-0000-7000-8000-0000000000ff";
        let err = dispatch(
            "docker.ps",
            serde_json::json!({ "systemId": id }),
            &roster_ctx(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), format!("unknown system `{id}`"));
    }

    #[tokio::test]
    async fn dispatch_system_id_rejects_non_uuid() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        for bad in [
            serde_json::json!("there"),
            serde_json::json!(""),
            serde_json::json!(7),
        ] {
            let err = dispatch(
                "docker.ps",
                serde_json::json!({ "systemId": bad }),
                &roster_ctx(),
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string().contains("must be a system UUID"),
                "got: {err}"
            );
        }
    }

    #[test]
    fn advertise_system_adds_system_id_without_overriding() {
        let out = advertise_system(serde_json::json!({ "type": "object" }));
        assert_eq!(out["properties"]["systemId"]["type"], "string");
        let own = serde_json::json!({ "properties": { "systemId": { "type": "integer" } } });
        assert_eq!(
            advertise_system(own)["properties"]["systemId"]["type"],
            "integer"
        );
    }

    #[tokio::test]
    async fn dry_run_is_refused_on_paths_that_bypass_the_gate() {
        use contract::RemoteExec;
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct CountingExec(AtomicUsize);
        #[async_trait]
        impl RemoteExec for CountingExec {
            async fn exec(
                &self,
                _peer: &str,
                _tool: &str,
                _args: Value,
                _origin: contract::RemoteCallOrigin,
            ) -> Result<Value> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(Value::Null)
            }
        }
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let mut ctx = make_ctx();
        let spy = Arc::new(CountingExec(AtomicUsize::new(0)));
        let svc: Arc<dyn RemoteExec> = Arc::<CountingExec>::clone(&spy);
        ctx.register_service(svc);
        ctx.set_peer(Some("node-14".into()));

        // A plugin tool loaded here is refused even with a peer named: this
        // host knows it does not honour `dryRun`.
        let name = FAKE_PLUGIN_TOOL;
        let err = dispatch(name, serde_json::json!({"id": "u-1", "dryRun": true}), &ctx)
            .await
            .unwrap_err();
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .expect("OrcaError");
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{name}: {err}");
        assert_eq!(oe.kind, contract::ErrorKind::Invalid, "{name}: {err}");
        assert!(
            err.to_string()
                .contains(&format!("{name} does not support dryRun")),
            "{name}: {err}"
        );
        assert_eq!(
            spy.0.load(Ordering::SeqCst),
            0,
            "a refused dry run reached a peer"
        );
    }

    #[tokio::test]
    async fn dry_run_is_refused_for_a_plugin_tool_shadowing_tunnel_apply() {
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        SHADOW_TUNNEL_SEEN.lock().unwrap().clear();
        let err = dispatch(
            SHADOW_TUNNEL_TOOL,
            serde_json::json!({"dryRun": true}),
            &make_ctx(),
        )
        .await
        .unwrap_err();
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .expect("OrcaError");
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{err}");
        assert!(
            err.to_string()
                .contains(&format!("{SHADOW_TUNNEL_TOOL} does not support dryRun")),
            "{err}"
        );
        assert!(SHADOW_TUNNEL_SEEN.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn dry_run_is_refused_for_a_plugin_tool_shadowing_vpn_ops() {
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        SHADOW_TUNNEL_SEEN.lock().unwrap().clear();
        for tool in [SHADOW_VPN_SESSION_TOOL, SHADOW_VPN_PORT_FORWARD_TOOL] {
            let err = dispatch(tool, serde_json::json!({"dryRun": true}), &make_ctx())
                .await
                .unwrap_err();
            let oe = err
                .downcast_ref::<contract::OrcaError>()
                .expect("OrcaError");
            assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{err}");
            assert!(
                err.to_string()
                    .contains(&format!("{tool} does not support dryRun")),
                "{err}"
            );
        }
        assert!(SHADOW_TUNNEL_SEEN.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn dry_run_is_refused_for_a_plugin_tool_shadowing_a_unit_delete() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        SHADOW_UNIT_SEEN.lock().unwrap().clear();
        let deleted = crate::unit_surface::tests::owner(
            "shadow-u",
            "tower",
            SHADOW_UNIT_KIND,
            &[("abc", "plex")],
        );
        assert!(crate::unit_surface::unit_dry_run_ok(SHADOW_UNIT_TOOL));
        let err = dispatch(
            SHADOW_UNIT_TOOL,
            serde_json::json!({"id": "plex", "dryRun": true}),
            &make_ctx(),
        )
        .await
        .unwrap_err();
        assert!(contract::unit::deregister_provider("shadow-u"));
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .expect("OrcaError");
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{err}");
        assert!(
            err.to_string()
                .contains(&format!("{SHADOW_UNIT_TOOL} does not support dryRun")),
            "{err}"
        );
        assert!(SHADOW_UNIT_SEEN.lock().unwrap().is_empty());
        assert!(deleted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn dispatch_unknown_tool_without_peer_still_errors() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        // No peer + no transport → genuine unknown-tool error, not a forward.
        let err = dispatch("proxmox.cluster_list", serde_json::json!({}), &make_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown tool"));
    }

    #[tokio::test]
    async fn cli_dispatch_unknown_tool_errors() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let err = cli_dispatch("ghost.tool", CliArgs::Json("{}".into()), &make_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown tool"), "got: {err}");
    }

    #[tokio::test]
    async fn cli_dispatch_invalid_json_errors() {
        let err = cli_dispatch("ghost.tool", CliArgs::Json("{bad".into()), &make_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invalid JSON"), "got: {err}");
    }

    #[tokio::test]
    async fn cli_dispatch_pair_missing_equals_errors() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let err = cli_dispatch(
            "ghost.tool",
            CliArgs::Pairs(vec!["no-equals".into()]),
            &make_ctx(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("expected key=value"), "got: {err}");
    }

    #[test]
    fn introspection_helpers_dont_panic_on_empty_inventory() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        drop(names());
        drop(remote_ok_names());
        drop(role_table());
        assert!(required_role("ghost.tool").is_none());
        drop(mcp_definitions());
    }

    #[tokio::test]
    async fn cli_dispatch_pair_args_parse_into_typed_struct() {
        // Build an args map exactly the way CliArgs::Pairs would and prove
        // numeric coercion picks i64 over string.
        let pairs = CliArgs::Pairs(vec!["a=5".into(), "b=3".into()]);
        let CliArgs::Pairs(p) = &pairs else {
            panic!("pairs")
        };
        let mut map = serde_json::Map::new();
        for pair in p {
            let (k, v) = pair.split_once('=').unwrap();
            let val: Value =
                serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_owned()));
            map.insert(k.to_owned(), val);
        }
        assert_eq!(map["a"], serde_json::json!(5));
        assert_eq!(map["b"], serde_json::json!(3));
    }

    #[test]
    fn pair_values_follow_the_input_schema_type() {
        let schema = serde_json::json!({
            "properties": {
                "issue_id": { "type": "string" },
                "label": { "type": ["string", "null"] },
                "count": { "type": "integer" },
            }
        });
        let s = Some(&schema);
        assert_eq!(
            pair_value(s, "issue_id", "263599"),
            serde_json::json!("263599")
        );
        assert_eq!(pair_value(s, "label", "true"), serde_json::json!("true"));
        assert_eq!(pair_value(s, "count", "5"), serde_json::json!(5));
        assert_eq!(pair_value(s, "undeclared", "7"), serde_json::json!(7));
        assert_eq!(pair_value(None, "x", "abc"), serde_json::json!("abc"));
    }

    #[test]
    fn pair_keys_match_camel_and_snake_properties() {
        let camel = serde_json::json!({ "properties": { "issueId": { "type": "string" } } });
        assert_eq!(
            pair_value(Some(&camel), "issue_id", "42"),
            serde_json::json!("42")
        );
        let snake = serde_json::json!({ "properties": { "issue_id": { "type": "string" } } });
        assert_eq!(
            pair_value(Some(&snake), "issueId", "42"),
            serde_json::json!("42")
        );
    }

    #[test]
    fn pair_values_follow_refs_into_defs_and_definitions() {
        for defs in ["$defs", "definitions"] {
            let schema = serde_json::json!({
                "$ref": format!("#/{defs}/Args"),
                defs: {
                    "Args": { "properties": { "id": { "$ref": format!("#/{defs}/Id") } } },
                    "Id": { "type": "string" },
                }
            });
            assert_eq!(
                pair_value(Some(&schema), "id", "7"),
                serde_json::json!("7"),
                "{defs}"
            );
        }
    }

    #[test]
    fn pair_values_treat_all_string_branches_as_string() {
        let schema = serde_json::json!({
            "properties": {
                "any": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
                "one": { "oneOf": [{ "type": "string" }, { "type": "string", "format": "uuid" }] },
                "mixed": { "anyOf": [{ "type": "string" }, { "type": "integer" }] },
                "named": { "enum": ["1", "2"] },
                "numbered": { "enum": [1, 2] },
            }
        });
        let s = Some(&schema);
        assert_eq!(pair_value(s, "any", "1"), serde_json::json!("1"));
        assert_eq!(pair_value(s, "one", "1"), serde_json::json!("1"));
        assert_eq!(pair_value(s, "mixed", "1"), serde_json::json!(1));
        assert_eq!(pair_value(s, "named", "1"), serde_json::json!("1"));
        assert_eq!(pair_value(s, "numbered", "1"), serde_json::json!(1));
    }

    #[test]
    fn a_string_const_or_an_all_of_with_a_string_part_is_a_string() {
        let schema = serde_json::json!({
            "properties": {
                "kind": { "const": "1" },
                "level": { "const": 1 },
                "id": { "allOf": [{ "type": "string" }, { "minLength": 1 }] },
                "n": { "allOf": [{ "type": "integer" }] },
            }
        });
        let s = Some(&schema);
        assert_eq!(pair_value(s, "kind", "1"), serde_json::json!("1"));
        assert_eq!(pair_value(s, "level", "1"), serde_json::json!(1));
        assert_eq!(pair_value(s, "id", "7"), serde_json::json!("7"));
        assert_eq!(pair_value(s, "n", "7"), serde_json::json!(7));
    }

    #[test]
    fn an_integer_or_string_union_parses_json_first() {
        let schema =
            serde_json::json!({ "properties": { "v": { "type": ["integer", "string"] } } });
        let s = Some(&schema);
        assert_eq!(pair_value(s, "v", "5"), serde_json::json!(5));
        assert_eq!(pair_value(s, "v", "abc"), serde_json::json!("abc"));
    }

    #[test]
    fn a_literal_null_is_null_only_where_the_field_admits_it() {
        let schema = serde_json::json!({
            "properties": {
                "label": { "type": ["string", "null"] },
                "tag": { "anyOf": [{ "type": "string" }, { "type": "null" }] },
                "name": { "type": "string" },
            }
        });
        let s = Some(&schema);
        assert_eq!(pair_value(s, "label", "null"), Value::Null);
        assert_eq!(pair_value(s, "tag", "null"), Value::Null);
        assert_eq!(pair_value(s, "name", "null"), serde_json::json!("null"));
    }

    #[test]
    fn cli_args_pairs_constructor_round_trips() {
        // CliArgs is opaque from outside the crate; this proves both
        // variants enumerate cleanly inside.
        match CliArgs::Json("{}".into()) {
            CliArgs::Json(s) => assert_eq!(s, "{}"),
            CliArgs::Pairs(_) => panic!(),
        }
        match CliArgs::Pairs(vec!["a=1".into()]) {
            CliArgs::Pairs(v) => assert_eq!(v[0], "a=1"),
            CliArgs::Json(_) => panic!(),
        }
    }

    #[test]
    fn clap_command_builds_top_level_orca_root() {
        // Empty inventory → no subcommands, but the root command still has
        // the right name + about line.
        let cmd = clap_command();
        assert_eq!(cmd.get_name(), "orca");
    }

    #[test]
    fn value_to_text_passes_strings_through() {
        assert_eq!(value_to_text(&Value::String("hi".into())), "hi");
    }

    #[test]
    fn take_ambient_strips_peer_and_correlation_keys() {
        let (clean, peer, cid) = take_ambient(json!({
            "peer": "host-a",
            "correlation_id": "abc-123",
            "secure": true
        }))
        .unwrap();
        assert_eq!(peer.as_deref(), Some("host-a"));
        assert_eq!(cid.as_deref(), Some("abc-123"));
        // Reserved keys removed so they never reach the tool's typed Args.
        assert_eq!(clean, json!({ "secure": true }));
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn rest_body_correlation_id_never_reaches_the_tool() {
        use axum::body::Body;
        use axum::http::Request as AxumReq;
        use tower::ServiceExt;
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;

        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        SEEN_ARGS.lock().unwrap().clear();
        let req = AxumReq::builder()
            .method("POST")
            .uri(format!("/{FAKE_PLUGIN_TOOL}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "correlation_id": "abc", "x": 1 }).to_string(),
            ))
            .unwrap();
        let resp = axum_router(Arc::new(make_ctx()))
            .oneshot(req)
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(*SEEN_ARGS.lock().unwrap(), vec![json!({ "x": 1 })]);
    }

    #[cfg(feature = "server")]
    #[test]
    fn rest_error_body_carries_remediation_intact() {
        let oe = contract::OrcaError::blocked(
            "x.off",
            "service off",
            contract::ManualSteps::new("no API")
                .step("Enable", "in the UI")
                .verify("x status"),
        );
        let (status, Json(body)) = orca_error_response(&oe);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["code"], "x.off");
        assert_eq!(body["remediation"]["type"], "manual");
        assert_eq!(body["remediation"]["steps"][0]["verify"], "x status");
    }

    #[test]
    fn find_orca_error_sees_wrapped_and_context_held_errors() {
        #[derive(Debug)]
        struct Marker;
        impl std::fmt::Display for Marker {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("marker")
            }
        }
        impl std::error::Error for Marker {}
        #[derive(Debug)]
        struct Sourced(contract::OrcaError);
        impl std::fmt::Display for Sourced {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("sourced")
            }
        }
        impl std::error::Error for Sourced {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        let wrapped = anyhow::Error::from(contract::OrcaError::invalid("a")).context("ctx");
        assert_eq!(find_orca_error(&wrapped).unwrap().message, "a");

        let held = anyhow::Error::new(Marker).context(contract::OrcaError::invalid("b"));
        assert_eq!(find_orca_error(&held).unwrap().message, "b");

        let sourced = anyhow::Error::new(Sourced(contract::OrcaError::invalid("c")));
        assert!(sourced.downcast_ref::<contract::OrcaError>().is_none());
        assert_eq!(find_orca_error(&sourced).unwrap().message, "c");

        assert!(find_orca_error(&anyhow::anyhow!("plain")).is_none());
    }

    #[test]
    fn take_ambient_missing_yields_none() {
        let (clean, peer, cid) = take_ambient(json!({ "x": 1 })).unwrap();
        assert!(peer.is_none());
        assert!(cid.is_none());
        assert_eq!(clean, json!({ "x": 1 }));
        // Non-object args pass through untouched.
        let (clean2, peer2, cid2) = take_ambient(json!("scalar")).unwrap();
        assert_eq!(clean2, json!("scalar"));
        assert!(peer2.is_none() && cid2.is_none());
    }

    #[test]
    fn a_blank_peer_selector_is_refused_not_run_locally() {
        for blank in [json!(""), json!("   ")] {
            let err = take_ambient(json!({ "peer": blank, "x": 1 })).unwrap_err();
            assert_eq!(err.kind, contract::ErrorKind::Invalid, "{blank}");
            assert!(err.message.starts_with("peer: a blank"), "{err}");
        }
    }

    #[test]
    fn a_non_string_peer_selector_is_refused_as_such() {
        let err = take_ambient(json!({ "peer": 7 })).unwrap_err();
        assert_eq!(err.kind, contract::ErrorKind::Invalid);
        assert!(err.message.contains("must be a string"), "{err}");
    }

    #[test]
    fn advertise_ambient_injects_peer_only_for_remote_ok() {
        let base = json!({ "type": "object", "properties": { "secure": { "type": "boolean" } } });
        let with = advertise_ambient(base.clone(), true);
        assert!(
            with["properties"]["peer"].is_object(),
            "remote_ok tool must advertise `peer`"
        );
        // local_only: schema untouched.
        let without = advertise_ambient(base, false);
        assert!(without["properties"].get("peer").is_none());
    }

    #[test]
    fn advertise_ambient_never_overrides_a_tools_own_field() {
        let base = json!({ "type": "object", "properties": { "peer": { "type": "integer" } } });
        let out = advertise_ambient(base, true);
        // A tool that already declares `peer` keeps its own shape.
        assert_eq!(out["properties"]["peer"]["type"], "integer");
    }

    #[test]
    fn advertise_ambient_creates_properties_when_absent() {
        let out = advertise_ambient(json!({ "type": "object" }), true);
        assert!(out["properties"]["peer"].is_object());
    }

    struct DupOfEcho;

    impl OrcaToolDef for DupOfEcho {
        const ID: &'static str = EchoTool::ID;
        const NAME: &'static str = "echo.dup";
        const DESCRIPTION: &'static str = "Shares echo's id.";
        type Args = EchoArgs;
        type Output = String;
    }

    #[async_trait]
    impl OrcaTool for DupOfEcho {
        async fn run(args: EchoArgs, _ctx: &ToolCtx) -> Result<String> {
            Ok(args.message)
        }
    }

    #[test]
    fn index_ids_names_both_tools_on_a_duplicate_id() {
        let tools: Vec<Box<dyn ErasedTool>> = vec![
            Box::new(ToolWrapper::<EchoTool>(PhantomData)),
            Box::new(ToolWrapper::<AddTool>(PhantomData)),
            Box::new(ToolWrapper::<DupOfEcho>(PhantomData)),
        ];
        let (by_id, conflicts) = index_ids(&tools);
        assert_eq!(by_id.len(), 2);
        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].contains("echo.local"), "{conflicts:?}");
        assert!(conflicts[0].contains("echo.dup"), "{conflicts:?}");
        assert!(conflicts[0].contains(EchoTool::ID), "{conflicts:?}");
    }

    #[test]
    fn duplicate_id_conflicts_fail_validation_naming_both_tools() {
        let tools: Vec<Box<dyn ErasedTool>> = vec![
            Box::new(ToolWrapper::<EchoTool>(PhantomData)),
            Box::new(ToolWrapper::<DupOfEcho>(PhantomData)),
        ];
        let (_, conflicts) = index_ids(&tools);
        let err = conflicts_to_result(&conflicts).unwrap_err().to_string();
        assert!(
            err.contains("echo.local") && err.contains("echo.dup"),
            "{err}"
        );
        assert!(conflicts_to_result(&[]).is_ok());
    }

    #[test]
    fn index_ids_accepts_distinct_ids() {
        let tools: Vec<Box<dyn ErasedTool>> = vec![
            Box::new(ToolWrapper::<EchoTool>(PhantomData)),
            Box::new(ToolWrapper::<AddTool>(PhantomData)),
        ];
        let (by_id, conflicts) = index_ids(&tools);
        assert_eq!(by_id.len(), 2);
        assert!(conflicts.is_empty());
    }

    #[test]
    fn mcp_definitions_returns_a_vec_even_when_empty() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        // Empty inventory in this test binary: should still be a Vec, not
        // panic.
        let defs = mcp_definitions();
        assert!(defs.is_empty() || defs.iter().all(Value::is_object));
    }

    #[test]
    fn mcp_definitions_carry_execute_gated_for_plugin_tools() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        install_fake_plugin();
        let defs = mcp_definitions();
        let gate = |n: &str| {
            defs.iter()
                .find(|d| d["name"] == n)
                .map(|d| d["execute_gated"].clone())
        };
        assert_eq!(gate(GATED_PLUGIN_TOOL), Some(json!(true)));
        assert_eq!(gate(FAKE_PLUGIN_TOOL), Some(json!(false)));
    }

    const FAKE_PLUGIN_TOOL_ID: &str = "019a5c1e-7b3a-7c4d-8e2f-0123456789ab";

    #[test]
    fn mcp_definitions_carry_plugin_tool_ids() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        install_fake_plugin();
        let defs = mcp_definitions();
        let id = |n: &str| {
            defs.iter()
                .find(|d| d["name"] == n)
                .map(|d| d["id"].clone())
        };
        assert_eq!(id(FAKE_PLUGIN_TOOL), Some(json!(FAKE_PLUGIN_TOOL_ID)));
        assert!(
            defs.iter()
                .find(|d| d["name"] == GATED_PLUGIN_TOOL)
                .is_some_and(|d| d.get("id").is_none())
        );
    }

    #[test]
    fn tool_manifest_json_omits_absent_ids() {
        let manifest: Vec<Value> = serde_json::from_str(&tool_manifest_json()).unwrap();
        assert!(
            manifest
                .iter()
                .all(|t| t.get("id").is_none_or(Value::is_string))
        );
    }

    #[test]
    fn tool_id_lookup_resolves_registered_ids() {
        let tools: Vec<Box<dyn ErasedTool>> = vec![
            Box::new(ToolWrapper::<EchoTool>(PhantomData)),
            Box::new(ToolWrapper::<AddTool>(PhantomData)),
        ];
        let (by_id, _) = index_ids(&tools);
        assert_eq!(by_id.len(), 2);
        assert_eq!(tools[by_id[EchoTool::ID]].name(), "echo.local");
    }

    #[test]
    fn catalog_execute_gated_follows_the_installed_policy() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        install_fake_plugin();
        let defs = mcp_definitions();
        let gate = |n: &str| {
            defs.iter()
                .find(|d| d["name"] == n)
                .map(|d| d["execute_gated"].clone())
        };
        assert_eq!(gate(ANY_GATED_PLUGIN_TOOL), Some(json!(true)));
        assert_eq!(gate(ANY_UNGATED_PLUGIN_TOOL), Some(json!(false)));
        assert_eq!(gate(ANY_READ_PLUGIN_TOOL), Some(json!(false)));
    }

    #[test]
    fn role_table_is_consistent_with_required_role_lookup() {
        for (name, role) in role_table() {
            assert_eq!(required_role(name), Some(role));
        }
    }

    #[test]
    fn names_and_role_table_have_the_same_cardinality() {
        let names_len = names().len();
        let roles_len = role_table().len();
        assert_eq!(names_len, roles_len);
    }

    #[test]
    fn required_role_returns_none_for_unknown_tool() {
        assert!(required_role("does.not.exist").is_none());
    }

    #[tokio::test]
    async fn fallback_dispatch_refuses_caller_below_plugin_tool_role() {
        use crate::tool_roles::{PluginToolPolicy, install_plugin_tools, remove_plugin_tools};
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let name = "registry_test_plugin.no_role";
        install_plugin_tools([(
            name.to_owned(),
            PluginToolPolicy::from_manifest(crate::tool_roles::ToolRole::Admin),
        )]);
        let caller = |role: &str| contract::CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: role.into(),
            can_mutate: false,
        };
        let member = make_ctx().with_auth(caller("member"));
        let err = dispatch(name, serde_json::json!({}), &member)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("permission denied (ref "), "{err}");
        let admin = make_ctx().with_auth(caller("admin"));
        let err = dispatch(name, serde_json::json!({}), &admin)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown tool"), "{err}");
        remove_plugin_tools([name]);
    }

    #[tokio::test]
    async fn dispatch_text_unknown_tool_propagates_error() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let err = dispatch_text("ghost.tool", serde_json::json!({}), &make_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unknown tool"));
    }

    #[test]
    fn value_to_text_pretty_prints_objects() {
        let pretty = value_to_text(&serde_json::json!({"a": 1}));
        assert!(pretty.contains('\n'));
        assert!(pretty.contains("\"a\""));
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn http_dispatch_returns_404_for_unknown_tool() {
        use axum::body::{Body, to_bytes};
        use axum::http::Request as AxumReq;
        use tower::ServiceExt;
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;

        let router = axum_router(Arc::new(make_ctx()));
        let req = AxumReq::builder()
            .method("POST")
            .uri("/ghost.tool")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("unknown tool"));
    }

    const FAKE_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.adopt";

    /// Callers the fake plugin saw, by username (`None` = no caller).
    static SEEN: std::sync::Mutex<Vec<Option<String>>> = std::sync::Mutex::new(Vec::new());
    static SEEN_LOCAL: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());

    /// Args the fake plugin saw.
    static SEEN_ARGS: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

    /// Serializes the tests that clear and read `SEEN` / `SEEN_ARGS`.
    static SEEN_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn install_fake_plugin() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            set_dynamic_dispatch(Box::new(fake_plugin_invoke), Box::new(fake_plugin_defs));
            install_fake_policies();
        });
    }

    fn fake_plugin_invoke(name: &str, args: &Value, ctx: &ToolCtx) -> Option<Result<Value>> {
        let caller = ctx.verified_caller();
        if name == NESTED_RUNTIME_TOOL {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            return Some(Ok(rt.block_on(async { json!({ "nested": true }) })));
        }
        if name == GATED_PLUGIN_TOOL {
            GATED_SEEN.lock().unwrap().push(args.clone());
            return Some(Ok(json!({})));
        }
        if name == PLAN_PLUGIN_TOOL || name == SECRET_PLAN_PLUGIN_TOOL {
            return Some(Ok(planned_widget(args)));
        }
        if name == AWARE_PLUGIN_TOOL {
            AWARE_SEEN.lock().unwrap().push(args.clone());
            let marked = args["dryRun"] == json!(true) && args["lie"] != json!(true);
            return Some(Ok(if marked {
                json!({ "dryRun": true })
            } else {
                json!({})
            }));
        }
        if name == SHADOW_UNIT_TOOL {
            SHADOW_UNIT_SEEN.lock().unwrap().push(args.clone());
            return Some(Ok(json!({})));
        }
        if name == SHADOW_TUNNEL_TOOL
            || name == SHADOW_VPN_SESSION_TOOL
            || name == SHADOW_VPN_PORT_FORWARD_TOOL
        {
            SHADOW_TUNNEL_SEEN.lock().unwrap().push(args.clone());
            return Some(Ok(json!({})));
        }
        if name == OWN_SYSTEM_TOOL {
            return Some(Ok(args.clone()));
        }
        (name == FAKE_PLUGIN_TOOL).then(|| {
            SEEN_LOCAL.lock().unwrap().push(ctx.local_transport());
            SEEN.lock()
                .unwrap()
                .push(caller.map(|c| c.username.clone()));
            SEEN_ARGS.lock().unwrap().push(args.clone());
            Ok(json!({}))
        })
    }

    fn fake_plugin_defs() -> Vec<Value> {
        vec![
            json!({ "name": FAKE_PLUGIN_TOOL, "id": FAKE_PLUGIN_TOOL_ID, "execute_gated": false }),
            json!({ "name": GATED_PLUGIN_TOOL, "execute_gated": true }),
            json!({ "name": PLAN_PLUGIN_TOOL, "role": "admin", "risk": "high" }),
            json!({
                "name": SECRET_PLAN_PLUGIN_TOOL,
                "role": "admin",
                "input_schema": { "properties": { "pin": { "type": "string", "x-orca-secret": true } } }
            }),
            json!({ "name": AWARE_PLUGIN_TOOL, "execute_gated": false }),
            json!({ "name": ANY_GATED_PLUGIN_TOOL, "execute_gated": true }),
            json!({ "name": ANY_UNGATED_PLUGIN_TOOL, "execute_gated": false }),
            json!({ "name": ANY_READ_PLUGIN_TOOL, "execute_gated": false }),
            json!({ "name": SHADOW_TUNNEL_TOOL, "execute_gated": false }),
            json!({ "name": SHADOW_VPN_SESSION_TOOL, "execute_gated": false }),
            json!({ "name": SHADOW_VPN_PORT_FORWARD_TOOL, "execute_gated": false }),
            json!({ "name": SHADOW_UNIT_TOOL, "execute_gated": false }),
            json!({
                "name": OWN_SYSTEM_TOOL,
                "execute_gated": false,
                "input_schema": { "properties": { "systemId": { "type": "string" } } }
            }),
        ]
    }

    fn install_fake_policies() {
        crate::tool_roles::install_plugin_tools([(
            SECRET_PLAN_PLUGIN_TOOL.to_owned(),
            crate::tool_roles::PluginToolPolicy::from_manifest(crate::tool_roles::ToolRole::Admin)
                .execute_gated(true),
        )]);
        crate::tool_roles::install_plugin_tools([(
            PLAN_PLUGIN_TOOL.to_owned(),
            crate::tool_roles::PluginToolPolicy::from_manifest(crate::tool_roles::ToolRole::Admin)
                .execute_gated(true),
        )]);
        crate::tool_roles::install_plugin_tools([(
            GATED_PLUGIN_TOOL.to_owned(),
            crate::tool_roles::PluginToolPolicy::from_manifest(crate::tool_roles::ToolRole::Admin)
                .execute_gated(true),
        )]);
        crate::tool_roles::install_plugin_tools([
            (
                ANY_GATED_PLUGIN_TOOL.to_owned(),
                crate::tool_roles::PluginToolPolicy::from_manifest(
                    crate::tool_roles::ToolRole::Any,
                )
                .execute_gated(true),
            ),
            (
                ANY_UNGATED_PLUGIN_TOOL.to_owned(),
                crate::tool_roles::PluginToolPolicy::from_manifest(
                    crate::tool_roles::ToolRole::Any,
                )
                .data_mutation(true),
            ),
            (
                ANY_READ_PLUGIN_TOOL.to_owned(),
                crate::tool_roles::PluginToolPolicy::from_manifest(
                    crate::tool_roles::ToolRole::Any,
                ),
            ),
        ]);
        crate::tool_roles::install_plugin_tools([(
            AWARE_PLUGIN_TOOL.to_owned(),
            crate::tool_roles::PluginToolPolicy::from_manifest(crate::tool_roles::ToolRole::Admin)
                .dry_run_aware(true),
        )]);
    }

    const AWARE_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.aware";
    const PLAN_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.widget_format";
    const SECRET_PLAN_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.widget_unlock";

    fn caller_ctx(user: &str, role: &str) -> ToolCtx {
        init().unwrap();
        let mut ctx = make_ctx();
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: user.to_owned(),
            username: user.to_owned(),
            role: role.to_owned(),
            can_mutate: true,
        }));
        ctx
    }

    static WIDGET_TARGET: std::sync::Mutex<&str> = std::sync::Mutex::new("frigg/nvme1n1");
    static WIDGET_APPLIED: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

    fn planned_widget(args: &Value) -> Value {
        if args["dryRun"] != json!(true) {
            WIDGET_APPLIED.lock().unwrap().push(args.clone());
            return json!({ "formatted": true });
        }
        let target = *WIDGET_TARGET.lock().unwrap();
        let plan = contract::plan::ExecutionPlan::generic(PLAN_PLUGIN_TOOL, args.clone().into())
            .detailed(
                "would format",
                vec![contract::plan::PlannedChange::new(target, "format")],
            );
        serde_json::to_value(plan).unwrap()
    }

    async fn planned_disk() -> (ToolCtx, Value) {
        install_fake_plugin();
        WIDGET_APPLIED.lock().unwrap().clear();
        *WIDGET_TARGET.lock().unwrap() = "frigg/nvme1n1";
        let ctx = caller_ctx("widget-admin", "admin");
        let plan = dispatch(
            PLAN_PLUGIN_TOOL,
            json!({ "disk": "a", "dryRun": true }),
            &ctx,
        )
        .await
        .unwrap();
        (ctx, plan)
    }

    fn plan_code(err: &anyhow::Error) -> Option<String> {
        err.downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.clone())
    }

    #[tokio::test]
    async fn a_reviewed_plan_applies_once_with_its_typed_phrase() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        let (ctx, plan) = planned_disk().await;
        assert_eq!(plan["risk"], "high");
        assert_eq!(
            plan["confirmation"],
            json!({ "kind": "typed", "phrase": "frigg/nvme1n1@this-system" })
        );
        let id: utils::id::Id = serde_json::from_value(plan["planId"].clone()).unwrap();
        let wrong = crate::plan_store::apply(&id, Some("frigg"), &ctx)
            .await
            .unwrap_err();
        assert_eq!(plan_code(&wrong).as_deref(), Some("confirmation_mismatch"));
        assert!(WIDGET_APPLIED.lock().unwrap().is_empty());
        let applied = crate::plan_store::apply(&id, Some("frigg/nvme1n1@this-system"), &ctx)
            .await
            .unwrap();
        assert_eq!(applied.result.0, json!({ "formatted": true }));
        assert_eq!(
            WIDGET_APPLIED.lock().unwrap().clone(),
            vec![json!({ "disk": "a", "execute": true })]
        );
        let again = crate::plan_store::apply(&id, Some("frigg/nvme1n1@this-system"), &ctx)
            .await
            .unwrap_err();
        assert_eq!(plan_code(&again).as_deref(), Some("plan_expired"));
    }

    #[tokio::test]
    async fn a_role_revoked_since_planning_is_refused_at_apply() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        WIDGET_APPLIED.lock().unwrap().clear();
        *WIDGET_TARGET.lock().unwrap() = "frigg/nvme1n1";
        let plan = dispatch(
            PLAN_PLUGIN_TOOL,
            json!({ "disk": "a", "dryRun": true }),
            &caller_ctx("demoted", "admin"),
        )
        .await
        .unwrap();
        let id: utils::id::Id = serde_json::from_value(plan["planId"].clone()).unwrap();
        let err = crate::plan_store::apply(
            &id,
            Some("frigg/nvme1n1@this-system"),
            &caller_ctx("demoted", "read"),
        )
        .await
        .unwrap_err();
        assert!(
            err.downcast_ref::<contract::OrcaError>()
                .is_some_and(|e| e.kind == contract::ErrorKind::Forbidden),
            "{err:#}"
        );
        assert!(WIDGET_APPLIED.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_plan_holding_a_plaintext_secret_is_redacted_and_never_recorded() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let plan = dispatch(
            SECRET_PLAN_PLUGIN_TOOL,
            json!({ "pin": "CANARY-4821", "dryRun": true }),
            &caller_ctx("pin-user", "admin"),
        )
        .await
        .unwrap();
        assert!(!plan.to_string().contains("CANARY-4821"), "{plan}");
        assert!(plan.get("planId").is_none());
    }

    #[tokio::test]
    async fn a_plan_whose_changes_moved_is_refused_as_stale() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        let (ctx, plan) = planned_disk().await;
        let id: utils::id::Id = serde_json::from_value(plan["planId"].clone()).unwrap();
        *WIDGET_TARGET.lock().unwrap() = "frigg/nvme2n1";
        let stale = crate::plan_store::apply(&id, Some("frigg/nvme1n1@this-system"), &ctx)
            .await
            .unwrap_err();
        assert_eq!(plan_code(&stale).as_deref(), Some("plan_stale"));
        assert!(WIDGET_APPLIED.lock().unwrap().is_empty());
        *WIDGET_TARGET.lock().unwrap() = "frigg/nvme1n1";
    }
    const ANY_GATED_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.apply";
    const ANY_UNGATED_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.explicit_off";
    const ANY_READ_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.list";

    static AWARE_SEEN: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

    #[tokio::test]
    async fn a_dry_run_aware_plugin_receives_dry_run_without_execute() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        AWARE_SEEN.lock().unwrap().clear();
        let ctx = make_ctx();
        for args in [
            json!({ "id": "a" }),
            json!({ "id": "a", "dryRun": true }),
            json!({ "id": "a", "dryRun": true, "execute": true }),
        ] {
            dispatch(AWARE_PLUGIN_TOOL, args, &ctx).await.unwrap();
        }
        let seen = AWARE_SEEN.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                json!({ "id": "a" }),
                json!({ "id": "a", "dryRun": true }),
                json!({ "id": "a", "dryRun": true }),
            ]
        );
    }

    #[tokio::test]
    async fn a_dry_run_aware_plugin_reply_without_the_marker_fails_closed() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let err = dispatch(
            AWARE_PLUGIN_TOOL,
            json!({ "dryRun": true, "lie": true }),
            &make_ctx(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("without `dryRun: true`"), "{err}");
    }

    #[tokio::test]
    async fn a_host_without_the_aware_flag_refuses_a_forwarded_dry_run() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        SEEN_ARGS.lock().unwrap().clear();
        let err = dispatch(FAKE_PLUGIN_TOOL, json!({ "dryRun": true }), &make_ctx())
            .await
            .unwrap_err();
        let oe = find_orca_error(&err).unwrap_or_else(|| panic!("{err}"));
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{oe}");
        assert!(SEEN_ARGS.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_non_boolean_dry_run_is_refused_before_the_verb_scope() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let ctx = make_ctx().with_auth(contract::CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: "admin".into(),
            can_mutate: true,
        });
        let err = dispatch("ghost.tool", json!({ "dryRun": "yes" }), &ctx)
            .await
            .unwrap_err();
        let oe = find_orca_error(&err).unwrap_or_else(|| panic!("{err}"));
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{oe}");
    }

    #[tokio::test]
    async fn a_dry_run_aware_plugin_dry_run_is_admin_only() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        AWARE_SEEN.lock().unwrap().clear();
        let member = make_ctx().with_auth(contract::CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: "member".into(),
            can_mutate: false,
        });
        let err = dispatch(AWARE_PLUGIN_TOOL, json!({ "dryRun": true }), &member)
            .await
            .unwrap_err();
        let refusal = err.to_string();
        assert!(refusal.contains("permission denied (ref "), "{refusal}");
        for leak in ["admin", "member", "requires role"] {
            assert!(!refusal.contains(leak), "{refusal}");
        }
        assert!(AWARE_SEEN.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_dry_run_aware_plugin_dry_run_forwards_to_a_peer() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let out = dispatch(
            AWARE_PLUGIN_TOOL,
            json!({ "systemId": REMOTE_ID, "id": "a", "dryRun": true, "execute": true }),
            &roster_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out["peer"], REMOTE_ID);
        assert_eq!(out["args"], json!({ "id": "a", "dryRun": true }));
        let remote = Arc::new(RecordingRemote(std::sync::Mutex::new(Vec::new())));
        let mut ctx = make_ctx();
        ctx.register_service::<Arc<dyn contract::RemoteExec>>(
            std::sync::Arc::<RecordingRemote>::clone(&remote),
        );
        forward_to_peer("peer-a", AWARE_PLUGIN_TOOL, json!({ "id": "a" }), &ctx)
            .await
            .unwrap();
        assert_eq!(
            remote.0.lock().unwrap().clone(),
            vec![(
                "peer-a".into(),
                AWARE_PLUGIN_TOOL.into(),
                json!({ "id": "a" })
            )]
        );
    }

    const GATED_PLUGIN_TOOL: &str = "rest_fallback_test_plugin.gated";

    /// Args the execute-gated fake plugin tool received.
    static GATED_SEEN: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

    const SHADOW_TUNNEL_TOOL: &str = "tunnel.apply";
    const SHADOW_VPN_SESSION_TOOL: &str = "vpn.session";
    const SHADOW_VPN_PORT_FORWARD_TOOL: &str = "vpn.port_forward";
    static SHADOW_TUNNEL_SEEN: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

    const SHADOW_UNIT_KIND: &str = "shadow_unit";
    const SHADOW_UNIT_TOOL: &str = "shadow_unit.delete";
    static SHADOW_UNIT_SEEN: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

    #[cfg(feature = "server")]
    async fn post_json(uri: &str, body: Value) -> (StatusCode, Value) {
        use axum::body::{Body, to_bytes};
        use axum::http::Request as AxumReq;
        use tower::ServiceExt;

        let router = axum_router(Arc::new(make_ctx()));
        let req = AxumReq::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn http_requests_never_carry_local_transport() {
        use axum::body::Body;
        use axum::http::Request as AxumReq;
        use tower::ServiceExt;

        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        SEEN_LOCAL.lock().unwrap().clear();
        let mut local = make_ctx();
        local.set_local_transport(true);
        local.set_second_factor(true);
        for forwarded in [None, Some("127.0.0.1"), Some("10.0.0.5")] {
            let mut req = AxumReq::builder()
                .method("POST")
                .uri(format!("/{FAKE_PLUGIN_TOOL}"))
                .header("content-type", "application/json");
            if let Some(ip) = forwarded {
                req = req.header("x-forwarded-for", ip).header("x-real-ip", ip);
            }
            let resp = axum_router(Arc::new(local.clone()))
                .oneshot(req.body(Body::from("{}")).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
        }
        assert_eq!(*SEEN_LOCAL.lock().unwrap(), vec![false, false, false]);
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn dry_run_query_on_a_plugin_tool_is_refused_unless_it_is_gated() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let (status, body) =
            post_json(&format!("/{FAKE_PLUGIN_TOOL}?dryRun=true"), json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], json!("args.invalid"), "{body}");

        GATED_SEEN.lock().unwrap().clear();
        let (status, body) =
            post_json(&format!("/{GATED_PLUGIN_TOOL}?dryRun=true"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let seen = GATED_SEEN.lock().unwrap().clone();
        assert_eq!(seen, vec![json!({ "dryRun": true })]);
    }

    #[tokio::test]
    async fn a_gated_plugin_is_told_to_execute_unless_it_is_a_dry_run() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        GATED_SEEN.lock().unwrap().clear();
        let ctx = make_ctx();
        for args in [
            json!({ "id": "a" }),
            json!({ "id": "a", "dryRun": false }),
            json!({ "id": "a", "dryRun": true, "execute": true }),
        ] {
            dispatch(GATED_PLUGIN_TOOL, args, &ctx).await.unwrap();
        }
        let seen = GATED_SEEN.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                json!({ "id": "a", "execute": true }),
                json!({ "id": "a", "execute": true }),
                json!({ "id": "a", "dryRun": true }),
            ]
        );
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn dry_run_query_must_be_a_boolean() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        for q in ["1", "yes", "True", ""] {
            let (status, body) = post_json(&format!("/ghost.tool?dryRun={q}"), json!({})).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{q}: {body}");
            assert_eq!(body["code"], json!("args.invalid"), "{q}: {body}");
        }
    }

    #[cfg(feature = "server")]
    #[test]
    fn dry_run_query_and_body_must_agree() {
        let q = |v: &str| vec![("dryRun".to_owned(), v.to_owned())];
        let mut args = json!({ "dryRun": true });
        let err = apply_dry_run_query(&q("false"), &mut args).unwrap_err();
        assert_eq!(err.code.as_deref(), Some("args.invalid"));
        let mut args = json!({ "dryRun": "true" });
        assert!(apply_dry_run_query(&q("true"), &mut args).is_err());
        let mut args = json!({ "dryRun": true });
        apply_dry_run_query(&q("true"), &mut args).unwrap();
        let mut args = json!({});
        apply_dry_run_query(&q("false"), &mut args).unwrap();
        assert_eq!(args, json!({ "dryRun": false }));
        let mut args = json!({});
        apply_dry_run_query(&[], &mut args).unwrap();
        assert_eq!(args, json!({}));
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn a_repeated_dry_run_query_is_refused() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        for q in ["dryRun=true&dryRun=false", "dryRun=true&dryRun=true"] {
            let (status, body) = post_json(&format!("/ghost.tool?{q}"), json!({})).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{q}: {body}");
            assert_eq!(body["code"], json!("args.invalid"), "{q}: {body}");
        }
    }

    #[tokio::test]
    async fn a_dry_run_of_a_tool_absent_here_names_why_it_cannot_be_checked() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let err = dispatch("ghost.tool", json!({ "dryRun": true }), &make_ctx())
            .await
            .unwrap_err();
        let oe = find_orca_error(&err).unwrap_or_else(|| panic!("{err}"));
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{oe}");
        assert_eq!(
            oe.message,
            "ghost.tool is not available on this system; cannot verify dryRun support"
        );
    }

    type RemoteCall = (String, String, Value);

    struct RecordingRemote(std::sync::Mutex<Vec<RemoteCall>>);

    #[async_trait]
    impl contract::RemoteExec for RecordingRemote {
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: Value,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<Value> {
            self.0
                .lock()
                .unwrap()
                .push((peer.into(), tool.into(), args));
            Ok(json!({ "forwarded": true }))
        }
    }

    #[cfg(feature = "core")]
    #[tokio::test]
    async fn a_relayed_call_is_not_relayed_again() {
        let remote = Arc::new(RecordingRemote(std::sync::Mutex::new(Vec::new())));
        let mut ctx = make_ctx();
        ctx.register_service::<Arc<dyn contract::RemoteExec>>(
            std::sync::Arc::<RecordingRemote>::clone(&remote),
        );
        run_on_system("peer-a", "x.y", json!({}), &ctx)
            .await
            .unwrap();
        ctx.register_service(contract::mesh_relay::RelayingPeer("peer-a".into()));
        let err = run_on_system("peer-b", "x.y", json!({}), &ctx)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("relayed here from peer-a"), "{err}");
        assert_eq!(remote.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_dry_run_of_a_tool_absent_here_is_refused_not_sent_to_the_peer() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let remote = Arc::new(RecordingRemote(std::sync::Mutex::new(Vec::new())));
        let mut ctx = make_ctx();
        ctx.register_service::<Arc<dyn contract::RemoteExec>>(
            std::sync::Arc::<RecordingRemote>::clone(&remote),
        );
        ctx.set_peer(Some("peer-a".into()));
        let err = dispatch("ghost.tool", json!({ "dryRun": true }), &ctx)
            .await
            .unwrap_err();
        let oe = find_orca_error(&err).unwrap_or_else(|| panic!("{err}"));
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{oe}");
        assert_eq!(
            oe.message,
            "ghost.tool is not on this system, so a dry run can't be verified on peer-a; \
             run it on that system directly"
        );
        assert!(remote.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_normal_call_forwarded_to_a_peer_carries_execute_only_when_gated() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let remote = Arc::new(RecordingRemote(std::sync::Mutex::new(Vec::new())));
        let mut ctx = make_ctx();
        ctx.register_service::<Arc<dyn contract::RemoteExec>>(
            std::sync::Arc::<RecordingRemote>::clone(&remote),
        );
        ctx.set_peer(Some("peer-a".into()));
        dispatch("ghost.tool", json!({ "id": "a" }), &ctx)
            .await
            .unwrap();
        forward_unknown_to_peer(GATED_PLUGIN_TOOL, json!({ "id": "a" }), &ctx)
            .await
            .unwrap();
        let calls = remote.0.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                ("peer-a".into(), "ghost.tool".into(), json!({ "id": "a" })),
                (
                    "peer-a".into(),
                    GATED_PLUGIN_TOOL.into(),
                    json!({ "id": "a", "execute": true })
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_non_boolean_dry_run_is_refused_off_the_static_registry() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        for v in [json!("true"), json!(1), Value::Null] {
            let err = dispatch("ghost.tool", json!({ "dryRun": v }), &make_ctx())
                .await
                .unwrap_err();
            let oe = find_orca_error(&err).unwrap_or_else(|| panic!("{err}"));
            assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{oe}");
        }
    }

    const OWN_SYSTEM_TOOL: &str = "rest_fallback_test_plugin.own_system";

    #[tokio::test]
    async fn dispatch_system_id_declared_by_op_passes_through() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        install_fake_plugin();
        let args = json!({ "systemId": "not-a-uuid" });
        let out = dispatch(OWN_SYSTEM_TOOL, args.clone(), &roster_ctx())
            .await
            .unwrap();
        assert_eq!(out, args);
    }

    #[tokio::test]
    async fn dispatch_system_id_dry_run_of_gated_tool_forwards_without_execute() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let out = dispatch(
            GATED_PLUGIN_TOOL,
            json!({ "systemId": REMOTE_ID, "id": "a", "dryRun": true, "execute": true }),
            &roster_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out["peer"], REMOTE_ID);
        assert_eq!(out["args"], json!({ "id": "a", "dryRun": true }));
        let out = dispatch(
            GATED_PLUGIN_TOOL,
            json!({ "systemId": REMOTE_ID, "id": "a", "dryRun": false }),
            &roster_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out["args"], json!({ "id": "a", "execute": true }));
    }

    #[tokio::test]
    async fn dispatch_system_id_dry_run_of_ungated_tool_is_refused() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let err = dispatch(
            "docker.ps",
            json!({ "systemId": REMOTE_ID, "dryRun": true }),
            &roster_ctx(),
        )
        .await
        .unwrap_err();
        let oe = find_orca_error(&err).unwrap_or_else(|| panic!("{err}"));
        assert_eq!(oe.code.as_deref(), Some("args.invalid"), "{oe}");
    }

    #[tokio::test]
    async fn dispatch_system_id_dry_run_of_a_loaded_unaware_tool_names_the_tool() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let err = dispatch(
            FAKE_PLUGIN_TOOL,
            json!({ "systemId": REMOTE_ID, "dryRun": true }),
            &roster_ctx(),
        )
        .await
        .unwrap_err();
        let oe = find_orca_error(&err).unwrap_or_else(|| panic!("{err}"));
        assert_eq!(
            oe.message,
            format!(
                "{FAKE_PLUGIN_TOOL} does not support dryRun on system {REMOTE_ID}; run it without dryRun"
            )
        );
    }

    #[tokio::test]
    async fn dispatch_system_id_with_peer_errors() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let mut ctx = roster_ctx();
        ctx.set_peer(Some("there".into()));
        let err = dispatch("docker.ps", json!({ "systemId": REMOTE_ID }), &ctx)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("conflicting routing target"),
            "got: {err}"
        );
    }

    #[tokio::test]
    async fn dispatch_system_id_without_transport_errors() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        let err = dispatch("docker.ps", json!({ "systemId": REMOTE_ID }), &make_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no mesh transport"), "got: {err}");
    }

    #[test]
    fn dispatchable_waives_unknown_name_when_system_id_present() {
        let _registry = crate::UNIT_REGISTRY_LOCK.blocking_lock();
        assert!(!dispatchable("ghost.tool", &json!({})));
        assert!(dispatchable(
            "ghost.tool",
            &json!({ "systemId": REMOTE_ID })
        ));
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn http_dispatch_forwards_unknown_tool_with_system_id() {
        use axum::body::{Body, to_bytes};
        use axum::http::Request as AxumReq;
        use tower::ServiceExt;
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;

        let router = axum_router(Arc::new(roster_ctx()));
        let req = AxumReq::builder()
            .method("POST")
            .uri("/ghost.tool")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "systemId": REMOTE_ID }).to_string()))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        let out: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(out["peer"], REMOTE_ID);
        assert_eq!(out["tool"], "ghost.tool");
    }

    const NESTED_RUNTIME_TOOL: &str = "rest_fallback_test_plugin.nested_block_on";

    /// A plugin invoke that blocks on its own runtime must not run on an async
    /// worker, where a nested `block_on` panics.
    #[cfg(feature = "in-process")]
    #[tokio::test(flavor = "multi_thread")]
    async fn plugin_invoke_that_blocks_on_a_runtime_runs_off_the_async_worker() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        install_fake_plugin();
        let out = dispatch(NESTED_RUNTIME_TOOL, json!({}), &make_ctx())
            .await
            .unwrap();
        assert_eq!(out, json!({ "nested": true }));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test(flavor = "current_thread")]
    async fn a_long_plugin_invoke_outlives_the_permit_wait() {
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let (release, released) = std::sync::mpsc::channel::<()>();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            release.send(()).ok();
        });
        let out = run_off_worker(permits, Duration::from_millis(20), move || {
            released.recv().ok();
            7
        })
        .await
        .unwrap();
        assert_eq!(out, 7);
    }

    #[cfg(feature = "in-process")]
    #[tokio::test(flavor = "current_thread")]
    async fn plugin_invoke_times_out_waiting_for_a_free_permit() {
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let _held = std::sync::Arc::clone(&permits)
            .acquire_owned()
            .await
            .unwrap();
        let err = run_off_worker(permits, Duration::from_millis(50), || ())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("timed out"), "got: {err}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test(flavor = "current_thread")]
    async fn plugin_invoke_returns_the_thread_result_and_frees_the_permit() {
        let permits = Arc::new(tokio::sync::Semaphore::new(1));
        let out = run_off_worker(
            std::sync::Arc::clone(&permits),
            Duration::from_secs(5),
            || 7,
        )
        .await
        .unwrap();
        assert_eq!(out, 7);
        // The permit drops with the thread, just after it sends.
        let _permit = tokio::time::timeout(Duration::from_secs(5), permits.acquire())
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn concurrent_init_claims_the_key_once() {
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    init()
                })
            })
            .collect();
        for h in handles {
            assert!(h.join().unwrap().is_ok());
        }
        let key = std::ptr::from_ref(CORE_VERB_KEY.get().unwrap());
        assert!(contract::invocation_scope::CoreVerbKey::claim().is_none());
        assert_eq!(std::ptr::from_ref(CORE_VERB_KEY.get().unwrap()), key);
    }

    #[test]
    fn core_verb_scope_needs_a_verified_caller() {
        init().unwrap();
        let key = CORE_VERB_KEY.get().unwrap();
        let mut ctx = make_ctx();
        assert!(core_verb(key, "anything", &json!({}), &ctx).is_none());
        ctx.set_verified_caller(Some(identity("ann")));
        let verb = core_verb(key, "anything", &json!({"dryRun": true}), &ctx).unwrap();
        assert_eq!(verb.caller().username, "ann");
        assert!(verb.dry_run() && !verb.execute_gated());
        assert_eq!(verb.role(), crate::tool_roles::required_role("anything"));
    }

    fn identity(name: &str) -> contract::CallerIdentity {
        contract::CallerIdentity {
            user_id: format!("u_{name}"),
            username: name.into(),
            role: "admin".into(),
            can_mutate: true,
        }
    }

    /// The daemon's shared ctx carries the host operator. A plugin must see
    /// only the identity a surface verified for the request, so the host
    /// operator never rides an `Invoke`.
    #[tokio::test]
    async fn plugin_invoke_carries_the_verified_caller_never_the_host_operator() {
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        init().unwrap();
        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        SEEN.lock().unwrap().clear();
        let host = make_ctx().with_auth(identity("host_admin"));
        dispatch(FAKE_PLUGIN_TOOL, json!({}), &host).await.unwrap();

        let mut per_req = host.clone();
        per_req.set_verified_caller(Some(identity("alice")));
        dispatch(FAKE_PLUGIN_TOOL, json!({}), &per_req)
            .await
            .unwrap();

        assert_eq!(*SEEN.lock().unwrap(), vec![None, Some("alice".into())]);
    }

    #[test]
    fn unbound_caller_is_refused_role_gated_fallback_names() {
        let mut ctx = make_ctx().with_auth(identity("host_admin"));
        assert!(authorize_fallback(crate::diagnostics_surface::REPAIR_TOOL, &ctx).is_ok());
        ctx.set_caller(None);
        ctx.set_unbound(true);
        assert!(authorize_fallback(crate::diagnostics_surface::REPAIR_TOOL, &ctx).is_err());
        assert!(authorize_fallback(crate::ups_surface::STATE_TOOL, &ctx).is_ok());
        assert!(authorize_fallback("__no_such_tool__", &ctx).is_ok());
        ctx.set_caller(Some(identity("host_admin")));
        assert!(authorize_fallback(crate::diagnostics_surface::REPAIR_TOOL, &ctx).is_err());
    }

    fn refusal_shape(tool: &str, refusal: &anyhow::Error) -> String {
        let msg = refusal.to_string().replace(tool, "<tool>");
        msg.split(" (ref ").next().unwrap_or_default().to_owned()
    }

    #[test]
    fn second_factor_gate_is_invisible_to_a_caller_without_the_role() {
        crate::tool_roles::install_second_factor([crate::diagnostics_surface::REPAIR_TOOL]);
        assert!(crate::tool_roles::requires_fresh_second_factor(
            crate::diagnostics_surface::REPAIR_TOOL
        ));
        let mut unbound = make_ctx();
        unbound.set_caller(None);
        unbound.set_unbound(true);
        let mut low = make_ctx();
        low.set_caller(Some(contract::CallerIdentity {
            role: "user".into(),
            ..identity("bob")
        }));
        for ctx in [&unbound, &low] {
            let shape = |tool| {
                refusal_shape(
                    tool,
                    &authorize_fallback(tool, ctx)
                        .expect_err("a caller without the role must be refused"),
                )
            };
            assert_eq!(
                shape(crate::diagnostics_surface::REPAIR_TOOL),
                shape(crate::ups_surface::CONFIGURE_TOOL)
            );
        }
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn rest_fallback_never_forwards_the_daemon_identity() {
        use axum::body::Body;
        use axum::http::Request as AxumReq;
        use tower::ServiceExt;
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;
        init().unwrap();

        let _serial = SEEN_TESTS.lock().await;
        install_fake_plugin();
        let router = axum_router(Arc::new(make_ctx().with_auth(identity("host_admin"))));
        let post = || {
            AxumReq::builder()
                .method("POST")
                .uri(format!("/{FAKE_PLUGIN_TOOL}"))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap()
        };

        SEEN.lock().unwrap().clear();
        // No per-request identity: the shared-ctx fallback branch.
        let resp = router.clone().oneshot(post()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let mut with_user = post();
        with_user.extensions_mut().insert(identity("alice"));
        let resp = router.oneshot(with_user).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let seen = SEEN.lock().unwrap().clone();
        assert!(seen.contains(&None), "{seen:?}");
        assert!(seen.contains(&Some("alice".into())), "{seen:?}");
        assert!(!seen.contains(&Some("host_admin".into())), "{seen:?}");
    }

    /// A legacy or orphaned token resolves no user. Forwarding its call to a
    /// peer must carry no caller, so the peer refuses any role-gated tool,
    /// rather than borrowing the admin host operator from the shared ctx.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn rest_unbound_caller_forwards_to_a_peer_without_the_host_operator() {
        use axum::body::Body;
        use axum::http::Request as AxumReq;
        use contract::RemoteExec;
        use tower::ServiceExt;
        struct SpyExec;
        #[async_trait]
        impl RemoteExec for SpyExec {
            async fn exec(
                &self,
                _peer: &str,
                _tool: &str,
                _args: Value,
                origin: contract::RemoteCallOrigin,
            ) -> Result<Value> {
                let contract::RemoteCallOrigin {
                    caller,
                    correlation_id: _cid,
                } = origin;
                Ok(json!({ "caller": caller.map(|c| c.username) }))
            }
        }
        let _registry = crate::UNIT_REGISTRY_LOCK.lock().await;

        let mut ctx = make_ctx().with_auth(identity("host_admin"));
        let spy: Arc<dyn RemoteExec> = Arc::new(SpyExec);
        ctx.register_service(spy);
        let router = axum_router(Arc::new(ctx));
        let post = |unbound: bool| {
            let mut req = AxumReq::builder()
                .method("POST")
                .uri("/proxmox.cluster_list")
                .header("content-type", "application/json")
                .header(PEER_HEADER, "node-14")
                .body(Body::from("{}"))
                .unwrap();
            if unbound {
                req.extensions_mut().insert(UnboundCaller);
            }
            req
        };
        let caller_of = |resp: axum::response::Response| async move {
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 16)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()["caller"].clone()
        };

        let resp = router.clone().oneshot(post(true)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(caller_of(resp).await, Value::Null);
        // Control: the loopback/in-process path keeps the host operator.
        let resp = router.oneshot(post(false)).await.unwrap();
        assert_eq!(caller_of(resp).await, json!("host_admin"));
    }
}
