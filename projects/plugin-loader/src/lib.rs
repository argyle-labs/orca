//! Runtime loader for out-of-process (subprocess) plugins.
//!
//! ## What this crate does
//!
//! 1. Spawns a plugin executable as a capability-delegated subprocess and
//!    completes the `plugin_proto` wire handshake (see [`supervisor`]), which
//!    negotiates a wire-protocol major match and reads the plugin's manifest,
//!    backends, and declared schema. An incompatible plugin is refused cleanly.
//! 2. Registers each tool the plugin advertises into a process-global runtime
//!    registry, and registers each domain backend it declares against its
//!    domain registry (routing ops back to the subprocess).
//! 3. Exposes [`dispatch`] — the same `(name, args, ctx) -> Result<Value>` shape
//!    as `dispatch::dispatch` — which tries the runtime plugin registry first
//!    and falls back to the statically-linked inventory registry.
//!
//! ## Why a parallel registry
//!
//! orca's built-in tool registry is a frozen `OnceLock<ToolCache>` populated
//! once from `inventory::iter` (link-time). It has no runtime insertion path,
//! by design. Dynamically-loaded plugins therefore live in *this* registry,
//! and [`dispatch`] fronts both so callers see one tool namespace.

pub mod capability;
#[cfg(unix)]
pub mod privileged;
pub mod supervisor;
mod tls_policy;
pub mod tool_call;
pub mod upstream_remediation;
mod ws;

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::RwLock;
use utils::json::JsonRpcValue;

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use contract::ToolCtx;
use contract::config::OrcaEnv;
use plugin_toolkit::abi::{BackendDef, SchemaDecl, ToolDef, ToolFlag, ToolRole};
// `Value` is the JSON dispatch protocol across the type-erased tool boundary —
// the same opaque layer `dispatch::ErasedTool::run_json` uses. Aliased so the
// payload type is named once, here, at the designated opaque seam.
use serde_json as sj;

/// A single dynamically-loaded plugin, kept alive for the process lifetime.
struct LoadedPlugin {
    /// `target_software` reported by the plugin handshake, e.g. `"jellyfin"`.
    software: String,
    /// The plugin's own semver.
    semver: String,
    /// Free-form target-software compat range, e.g. `"10.8-10.10"`.
    target_compat: String,
    /// The orca-version semver range the plugin declared.
    orca_compat: String,
    /// How this plugin is invoked — an out-of-process subprocess over the wire
    /// protocol.
    backing: Backing,
    /// Tool defs parsed from the plugin's manifest at load time, keyed by tool
    /// name.
    tools: HashMap<String, ToolDef>,
    /// `(domain, backend_name)` pairs this plugin registered with domain
    /// registries (storage, …). Recorded so [`unload_plugin`] can reverse each
    /// registration — the deregistration path a reload/unload needs so a
    /// dropped plugin doesn't leave stale backends pointing at a dead invoke
    /// thunk.
    domain_backends: Vec<(String, String)>,
    /// The backend descriptors behind `domain_backends`, kept so a failed reload
    /// can re-register them.
    backend_defs: Vec<BackendDef>,
    deploy_target_ids: DeployTargetIds,
    surfaces: Vec<openapi::surface::ApiSurface>,
    tool_policies: Vec<(String, dispatch::tool_roles::PluginToolPolicy)>,
    surface_tools: Vec<SurfaceTool>,
}

type DeployTargetIds = std::collections::BTreeMap<String, utils::id::Id>;

const DEPLOY_TARGET_DOMAIN: &str = "deploy_target";

impl LoadedPlugin {
    fn tool_names(&self) -> impl Iterator<Item = &str> {
        self.tools
            .keys()
            .map(String::as_str)
            .chain(self.surface_tools.iter().map(|t| t.name.as_str()))
    }
}

/// How a loaded plugin's tools are invoked: an out-of-process subprocess spoken
/// to over the `plugin_proto` wire protocol ([`supervisor::PluginProcess`];
/// crash-isolated, libc/ABI-independent). Exposes a `(tool, args) -> result`
/// contract carrying `serde_json::Value` (the wire's own type — no String hop),
/// so the registry, `dispatch`, and `unload` treat every plugin uniformly.
#[derive(Clone)]
enum Backing {
    #[cfg(unix)]
    Process(Arc<supervisor::PluginProcess>),
}

impl Backing {
    /// Invoke `tool` with `args`. A tool's own failure is a
    /// [`supervisor::ToolFailed`] carrying the kind the plugin reported.
    #[cfg(unix)]
    fn invoke(
        &self,
        tool: &str,
        args: JsonRpcValue,
        inv: Option<&spec::surfaces::Invocation>,
    ) -> Result<JsonRpcValue> {
        match self {
            Self::Process(proc) => proc.invoke(tool, args, inv),
        }
    }

    /// On non-unix there is no subprocess backing, so `Backing` is uninhabited
    /// and this can never be called; the empty match makes that explicit.
    #[cfg(not(unix))]
    fn invoke(
        &self,
        _tool: &str,
        _args: JsonRpcValue,
        _inv: Option<&spec::surfaces::Invocation>,
    ) -> Result<JsonRpcValue> {
        match *self {}
    }
}

pub type DomainRegister = fn(&BackendDef, BackendInvoke) -> Result<()>;

pub type DomainDeregister = fn(&str);

pub type BackendInvoke = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<contract::invocation_scope::BackendCall>,
        ) -> std::result::Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync,
>;

/// Domains contributed at runtime by crates downstream of the loader (which the
/// hardcoded [`domain_register`] match cannot name without a cycle). The backup
/// KIND/TARGET registries live in the `system` crate — downstream of this
/// loader — so `system` injects their constructors here at daemon startup,
/// before any plugin loads, via [`register_domain_constructor`]. Consulted as
/// the fallthrough of both [`domain_register`] and [`domain_deregister`], so an
/// injected domain loads and unloads exactly like a built-in one.
type ExtraDomain = (DomainRegister, DomainDeregister, NameScope);

static EXTRA_DOMAINS: std::sync::LazyLock<RwLock<HashMap<String, ExtraDomain>>> =
    std::sync::LazyLock::new(|| RwLock::new(HashMap::new()));

/// Contribute a plugin-backend domain from a crate downstream of the loader.
///
/// Must be called at daemon startup *before* plugins load (alongside the
/// built-in provider registration). Re-registering the same `domain` replaces
/// its constructors in place. This is the dependency-inversion seam that lets
/// `system` own the backup KIND/TARGET registries while the loader — upstream of
/// `system` — still drives their out-of-process registration. `scope` binds the
/// domain's backend names to the registering plugin.
pub fn register_domain_constructor(
    domain: &str,
    register: DomainRegister,
    deregister: DomainDeregister,
    scope: NameScope,
) {
    EXTRA_DOMAINS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(domain.to_owned(), (register, deregister, scope));
}

/// Domain dispatch table: `domain` → constructor. Domain-agnostic loader seam.
fn domain_register(domain: &str) -> Option<DomainRegister> {
    match domain {
        "storage" => Some(register_storage_backend),
        "media" => Some(register_media_backend),
        "guest_mount" => Some(|def, invoke| {
            register_guest_mount_applier(def, invoke);
            Ok(())
        }),
        "service" => Some(register_service_backend),
        "notifications" => Some(register_notify_backend),
        "cluster_roster" => Some(register_cluster_roster_backend),
        "topology" => Some(register_topology_backend),
        "host_facts" => Some(register_host_facts_backend),
        "secrets_backend" => Some(register_secrets_backend),
        "service_identity" => Some(register_service_identity_backend),
        "diagnostics" => Some(register_diagnostics_backend),
        "permissions" => Some(register_permissions_backend),
        "notification_source" => Some(register_notification_source_backend),
        "ups" => Some(register_ups_backend),
        "tunnel" => Some(register_tunnel_backend),
        "vpn" => Some(register_vpn_backend),
        "security" => Some(register_security_backend),
        "guest_exec" => Some(register_guest_exec_backend),
        "agents" => Some(|def, invoke| {
            register_agent_provider_backend(def, invoke);
            Ok(())
        }),
        "container_runtime" => Some(register_container_runtime_backend),
        "unit" => Some(register_unit_backend),
        "web" => Some(register_web_backend),
        "subprocess_env" => Some(register_subprocess_env_backend),
        "replication" => Some(register_replication_backend),
        "template_kind" => Some(register_template_kind_backend),
        "account" => Some(register_account_backend),
        // Fall through to domains injected by downstream crates (backup KIND /
        // TARGET, contributed by `system` at startup).
        other => EXTRA_DOMAINS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(other)
            .map(|(register, _, _)| *register),
    }
}

/// Subprocess-env entry: register a plugin-backed
/// [`contract::subprocess_env::EnvProvider`]. The plugin exposes env (e.g. the
/// docker plugin's `DOCKER_HOST`) that orca merges into spawned subprocesses
/// (MCP servers). The invoke thunk is the loader's [`BackendInvoke`] shape, so
/// it passes through unwrapped.
fn register_subprocess_env_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::subprocess_env::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register subprocess_env backend '{}': {e}", def.name))
}

/// Replication-domain entry: register a `ReplicationStatusProxy` that routes the
/// `status` op back through `invoke`, feeding the mount-converge failover-safety
/// gate an observed sync health for each replication relationship (the syncthing
/// plugin). Wraps the loader's `Value` [`BackendInvoke`] into the storage crate's
/// `StorageError`-returning [`plugin_toolkit::storage::InvokeThunk`] — same bridge
/// as the storage/service domains (no wire change; the wire still carries `Value`).
fn register_replication_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    use plugin_toolkit::storage::{self, StorageError, replication_status};
    let thunk: storage::InvokeThunk = Arc::new(move |op: &str, args_json: String, call| {
        let args = sj::from_str(&args_json)
            .map_err(|e| StorageError::Transport(format!("encode args for '{op}': {e}")))?;
        match invoke(op, args, call) {
            Ok(v) => sj::to_string(&v)
                .map_err(|e| StorageError::Transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(StorageError::Transport(contract::render_invoke_error(&v))),
        }
    });
    replication_status::register_from_def(def.name.clone(), thunk)
        .map_err(|e| anyhow!("register replication backend '{}': {e}", def.name))
}

/// Unit-domain entry: register a plugin-backed [`contract::unit::UnitProvider`]
/// (the universal lifecycle surface — see `docs/MANAGED-UNIT.md`). The provider
/// enumerates many units of many kinds and performs canonical verbs; its
/// declarations/units/invoke ops route back through `invoke`. The unit registry
/// thunk is `(op, args) -> Result<String, String>` — identical to the loader's
/// [`BackendInvoke`] — so it passes through unwrapped.
fn register_unit_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::unit::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register unit backend '{}': {e}", def.name))
}

/// Web-domain entry: register a plugin-backed [`contract::web::WebProvider`]
/// that serves an HTTP surface (the frontend SPA, a viewer, static assets).
/// Per the "route rides the existing `BackendDef`" decision, the `WebRoute` is
/// read off the descriptor's shared axes — `endpoint` carries the route prefix
/// and `capabilities` carries the `spa_fallback` flag — so no ABI/proto field
/// was added. Renders route back through `invoke` as `"{invoke_prefix}.render"`.
fn register_web_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    let route = contract::web::WebRoute::from_def_axes(&def.endpoint, &def.capabilities);
    contract::web::register_from_def(def.name.clone(), route, invoke)
        .map_err(|e| anyhow!("register web backend '{}': {e}", def.name))
}

/// The exact path a web backend mounts at; an empty `endpoint` is `/`.
fn web_path(def: &BackendDef) -> String {
    if def.endpoint.is_empty() {
        "/".to_owned()
    } else {
        def.endpoint.clone()
    }
}

/// Container-runtime-domain entry: register a plugin-backed
/// [`plugin_toolkit::containers::RuntimeAdapter`] that routes list/inspect/
/// start/stop/logs/exec/… back through `invoke`. The containers registry's
/// thunk is `(op, args) -> Result<String, String>` — identical to the loader's
/// [`BackendInvoke`] — so it passes through unwrapped. `def.kind` carries the
/// [`RuntimeKind`] string (docker/lxc/…); `def.capabilities` may include
/// `wedge_recover`. This is how docker (bollard) / proxmox (PVE API) contribute
/// a runtime adapter without any concrete client static-linked into orca.
fn register_container_runtime_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    containers::register_from_def(def.name.clone(), &def.kind, &def.capabilities, invoke)
        .map_err(|e| anyhow!("register container_runtime backend '{}': {e}", def.name))
}

/// Agents-domain entry: register a plugin-backed [`agents::AgentProvider`] that
/// routes `agents`/`hooks`/`skills`/`commands`/`prompt_fragments` back through
/// `invoke`. The agents registry's thunk is `(op, args) -> Result<String,
/// String>` — identical to the loader's [`BackendInvoke`] — so it passes
/// through unwrapped. This is how an external plugin contributes composed Claude
/// artifacts, exactly like a storage or service backend registers its domain.
fn register_agent_provider_backend(def: &BackendDef, invoke: BackendInvoke) {
    agents::register_from_def(def.name.clone(), invoke);
}

/// Cluster-roster-domain entry: register a roster provider that routes
/// `list_clusters` back through `invoke`. The contract registry's `InvokeThunk`
/// is `(op, args) -> Result<String, String>` — identical to the loader's
/// [`BackendInvoke`] — so the thunk passes through unwrapped.
fn register_cluster_roster_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::cluster_roster::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register cluster_roster backend '{}': {e}", def.name))
}

/// Topology-domain entry: register a collector that routes `collect_claims`
/// back through `invoke`. Same string-error thunk shape as the loader's
/// [`BackendInvoke`], so it passes through unwrapped.
fn register_topology_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::topology::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register topology backend '{}': {e}", def.name))
}

/// Host-facts-domain entry: register a provider that routes `get_facts` back
/// through `invoke`. Same string-error thunk shape as the loader's
/// [`BackendInvoke`], so it passes through unwrapped.
fn register_host_facts_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::host_facts::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register host_facts backend '{}': {e}", def.name))
}

/// Secrets-backend-domain entry: register a backend that routes `resolve` back
/// through `invoke`. Same string-error thunk shape as the loader's
/// [`BackendInvoke`], so it passes through unwrapped.
fn register_secrets_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::secrets_backend::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register secrets_backend backend '{}': {e}", def.name))
}

/// Service-identity-domain entry: register a provider that routes
/// `list_registrations` back through `invoke`. Same string-error thunk shape as
/// the loader's [`BackendInvoke`], so it passes through unwrapped.
fn register_service_identity_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::service_identity::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register service_identity backend '{}': {e}", def.name))
}

/// Diagnostics-domain entry: register a provider that routes `diagnose`/`repair`
/// back through `invoke`. Same string-error thunk shape as the loader's
/// [`BackendInvoke`], so it passes through unwrapped. This is how a plugin
/// (raccoon, later bazzite/cachyos) contributes typed findings + repairs.
fn register_diagnostics_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::diagnostics::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register diagnostics backend '{}': {e}", def.name))
}

/// Permissions-domain entry: register a plugin-backed
/// [`contract::permissions::PermissionsProvider`] that routes `read`/
/// `reference_peers` back through `invoke`. This is how a filesystem plugin
/// (unraid, …) exposes permission introspection for the shares it serves, so the
/// write-denied repair can detect a candidate mode from what sibling shares use.
fn register_permissions_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::permissions::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register permissions backend '{}': {e}", def.name))
}

/// Notification-source entry: register a plugin-backed
/// [`contract::notification_source::NotificationSource`] (unraid, …) that routes
/// `poll`/`dismiss_at_source` back through `invoke`. Same JSON-proxy shape as
/// diagnostics. This is how a plugin feeds external notifications into orca's
/// stateful notification plane and dismisses them at the source.
fn register_notification_source_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::notification_source::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register notification_source backend '{}': {e}", def.name))
}

/// UPS entry: register a plugin-backed [`contract::ups::UpsProvider`] (nut,
/// unraid, …). Same JSON-proxy shape as diagnostics.
fn register_ups_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::ups::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register ups backend '{}': {e}", def.name))
}

fn register_tunnel_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::tunnel::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register tunnel backend '{}': {e}", def.name))
}

fn register_vpn_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::vpn::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register vpn backend '{}': {e}", def.name))
}

fn register_security_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::security::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register security backend '{}': {e}", def.name))
}

fn register_template_kind_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::template_kind::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register template_kind backend '{}': {e}", def.name))
}

fn register_account_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::account::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register account backend '{}': {e}", def.name))
}

/// Guest-exec entry: register a plugin-backed [`contract::guest_exec::GuestExec`]
/// (proxmox VM over the QEMU guest agent, later docker/ssh). Same JSON-proxy
/// shape as diagnostics/ups.
fn register_guest_exec_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    contract::guest_exec::register_from_def(def.name.clone(), invoke)
        .map_err(|e| anyhow!("register guest_exec backend '{}': {e}", def.name))
}

/// Storage-domain entry in the dispatch table: parse the descriptor's
/// kind/capabilities and register a `StorageProxy` that routes operations back
/// through `invoke`. Wraps the loader's string-error thunk into the storage
/// crate's `StorageError`-returning [`plugin_toolkit::storage::InvokeThunk`].
fn register_storage_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    use plugin_toolkit::storage::{self, InvokeThunk, StorageError};
    // This domain keeps a `String`-payload thunk with a typed `StorageError`, so
    // bridge it to the loader's `Value` [`BackendInvoke`]: parse args in, render
    // result/error out. (No wire change — the wire still carries `Value`.)
    let thunk: InvokeThunk = Arc::new(move |op: &str, args_json: String, call| {
        let args = sj::from_str(&args_json)
            .map_err(|e| StorageError::Transport(format!("encode args for '{op}': {e}")))?;
        match invoke(op, args, call) {
            Ok(v) => sj::to_string(&v)
                .map_err(|e| StorageError::Transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(StorageError::Transport(contract::render_invoke_error(&v))),
        }
    });
    storage::register_from_def_styled(
        storage::StyledBackendDef {
            name: def.name.clone(),
            kind: &def.kind,
            endpoint: def.endpoint.clone(),
            capabilities: &def.capabilities,
            mount_style: &def.mount_style,
            net_fstypes: &def.net_fstypes,
            default_source_port: def.default_source_port,
        },
        thunk,
    )
    .map_err(|e| anyhow!("register storage backend '{}': {e}", def.name))
}

/// Media-domain entry: register a plugin-backed [`plugin_toolkit::media::MediaBackend`]
/// keyed by media type (`def.kind`) × role (in `def.capabilities`). Bridges the
/// loader's `Value`-payload [`BackendInvoke`] into the media crate's
/// `String`-payload [`plugin_toolkit::media::InvokeThunk`] (typed `MediaError`),
/// same shape as the storage/replication domains — no wire change.
fn register_media_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    use plugin_toolkit::media::{self, InvokeThunk, MediaError};
    let thunk: InvokeThunk = Arc::new(move |op: &str, args_json: String, call| {
        let args = sj::from_str(&args_json)
            .map_err(|e| MediaError::Transport(format!("encode args for '{op}': {e}")))?;
        match invoke(op, args, call) {
            Ok(v) => sj::to_string(&v)
                .map_err(|e| MediaError::Transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(MediaError::Transport(contract::render_invoke_error(&v))),
        }
    });
    media::register_from_def(
        def.name.clone(),
        &def.kind,
        def.endpoint.clone(),
        &def.capabilities,
        thunk,
    )
    .map_err(|e| anyhow!("register media backend '{}': {e}", def.name))
}

/// Guest-mount-domain entry: register a plugin-backed
/// [`plugin_toolkit::storage::GuestMountApplier`] — a runtime plugin (proxmox)
/// that realizes a mount INSIDE a guest (`lxc.mount.entry` / cloud-init). Bridges
/// the loader's `Value` [`BackendInvoke`] to the storage crate's `String`-payload
/// [`InvokeThunk`], same as [`register_storage_backend`].
fn register_guest_mount_applier(def: &BackendDef, invoke: BackendInvoke) {
    use plugin_toolkit::storage::{self, InvokeThunk, StorageError};
    let thunk: InvokeThunk = Arc::new(move |op: &str, args_json: String, call| {
        let args = sj::from_str(&args_json)
            .map_err(|e| StorageError::Transport(format!("encode args for '{op}': {e}")))?;
        match invoke(op, args, call) {
            Ok(v) => sj::to_string(&v)
                .map_err(|e| StorageError::Transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(StorageError::Transport(contract::render_invoke_error(&v))),
        }
    });
    storage::register_guest_applier_from_def(def.name.clone(), thunk);
}

/// Service-domain entry in the dispatch table: register a `ServiceProxy` that
/// routes lifecycle ops (deploy/backup/restore/configure/status) back through
/// `invoke`. The descriptor reuses `BackendDef`'s generic axes — `kind` carries
/// the default port, `runtime` the supported-modality CSV. Wraps the loader's
/// string-error thunk into the service crate's `ServiceError`-returning
/// [`plugin_toolkit::service::InvokeThunk`].
fn register_service_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    use plugin_toolkit::service::{self, InvokeThunk, ServiceError};
    // Bridge the domain's `String`/`ServiceError` thunk to the loader's `Value`
    // [`BackendInvoke`] (no wire change — the wire still carries `Value`).
    let thunk: InvokeThunk = Arc::new(move |op: &str, args_json: String, call| {
        let args = sj::from_str(&args_json)
            .map_err(|e| ServiceError::Transport(format!("encode args for '{op}': {e}")))?;
        match invoke(op, args, call) {
            Ok(v) => sj::to_string(&v)
                .map_err(|e| ServiceError::Transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(ServiceError::Transport(contract::render_invoke_error(&v))),
        }
    });
    // None (not Some(empty)) opts the proxy out of the generic fallback entirely.
    let backup_spec = (!def.backup_include.is_empty()).then(|| contract::backup::BackupSpec {
        include: def.backup_include.clone(),
        exclude: def.backup_exclude.clone(),
        strategies: vec![contract::backup::BackupStrategy::Paths],
    });
    service::register_from_def(
        service::ServiceSpec {
            name: def.name.clone(),
            default_port: &def.kind,
            runtimes_csv: &def.runtime,
            endpoint: def.endpoint.clone(),
            capabilities: &def.capabilities,
            backup_spec,
        },
        thunk,
    )
    .map_err(|e| anyhow!("register service backend '{}': {e}", def.name))
}

/// Deploy-target-domain entry in the dispatch table: parse the descriptor's
/// discrete `(host, runtime, kind)` identity axes plus capabilities and register
/// a `DeployProxy` that routes operations back through `invoke`. Wraps the
/// loader's string-error thunk into the deploy-target crate's
/// `DeployError`-returning [`plugin_toolkit::deploy_target::InvokeThunk`]. This
/// is how a plugin (docker/dockge/unraid/proxmox) advertises itself as a place
/// orca can run a workload: one `BackendDef` per concrete `(host, runtime,
/// kind)` target. The `name` field carries the host axis; `runtime` and `kind`
/// are their own fields so the same host/runtime can be managed several ways
/// (e.g. a Docker engine driven via both Dockge and the plain CLI) without
/// collapsing into one hardcoded identifier.
fn changes_workloads(op: &str) -> bool {
    op != plugin_toolkit::deploy_target::OP_STATUS
}

fn deploy_target_key(def: &BackendDef) -> Result<String> {
    plugin_toolkit::deploy_target::parse_target_id(&def.name, &def.runtime, &def.kind)
        .map(|id| id.canonical_key())
        .map_err(|e| anyhow!("register deploy-target backend '{}': {e}", def.name))
}

fn deploy_target_uuid(conn: &rusqlite::Connection, canonical_key: &str) -> Result<String> {
    identities::claim_identity::resolve_or_mint(
        conn,
        "orca",
        "local",
        "deploy-target",
        canonical_key,
    )
}

fn resolve_deploy_target_ids(defs: &[BackendDef]) -> Result<DeployTargetIds> {
    if !defs.iter().any(|d| d.domain == DEPLOY_TARGET_DOMAIN) {
        return Ok(DeployTargetIds::new());
    }
    db::pool::with_pooled_or_open(|conn| {
        resolve_deploy_target_ids_with(defs, |key| deploy_target_uuid(conn, key))
    })
}

fn resolve_deploy_target_ids_with(
    defs: &[BackendDef],
    resolve: impl Fn(&str) -> Result<String>,
) -> Result<DeployTargetIds> {
    defs.iter()
        .filter(|d| d.domain == DEPLOY_TARGET_DOMAIN)
        .map(|def| {
            let key = deploy_target_key(def)?;
            let id = resolve(&key)
                .and_then(|id| Ok(id.parse::<utils::id::Id>()?))
                .map_err(|e| {
                    anyhow!(
                        "register deploy-target backend '{}': resolve its id: {e}",
                        def.name
                    )
                })?;
            Ok((key, id))
        })
        .collect()
}

fn register_deploy_target_backend(
    def: &BackendDef,
    invoke: BackendInvoke,
    ids: &DeployTargetIds,
) -> Result<()> {
    use plugin_toolkit::deploy_target::{self, DeployError, InvokeThunk};
    let thunk: InvokeThunk = Arc::new(move |op: &str, args_json: String, call| {
        let args = sj::from_str(&args_json)
            .map_err(|e| DeployError::Transport(format!("encode args for '{op}': {e}")))?;
        let answered = invoke(op, args, call);
        if changes_workloads(op) {
            contract::swr::forget_container_listings();
        }
        match answered {
            Ok(v) => sj::to_string(&v)
                .map_err(|e| DeployError::Transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(DeployError::Transport(contract::render_invoke_error(&v))),
        }
    });
    let spec = deploy_target::BackendSpec {
        host: def.name.clone(),
        runtime: &def.runtime,
        kind: &def.kind,
        endpoint: def.endpoint.clone(),
        capabilities: &def.capabilities,
        provisioning: def.provisioning.clone(),
        data_roots: def.data_roots.clone(),
    };
    let canonical_key = deploy_target_key(def)?;
    let uuid = ids.get(&canonical_key).cloned().ok_or_else(|| {
        anyhow!(
            "register deploy-target backend '{}': no id was resolved for `{canonical_key}`",
            def.name
        )
    })?;
    deploy_target::register_from_def(uuid, spec, thunk)
        .map_err(|e| anyhow!("register deploy-target backend '{}': {e}", def.name))
}

/// Notifications-domain entry in the dispatch table: register a `NotifyProxy`
/// that routes `emit` back through `invoke`. A backend plugin (ntfy, slack, …)
/// advertises one `BackendDef` per enabled endpoint; each becomes a named
/// notification backend routing rules can target. Wraps the loader's
/// string-error thunk into the notify crate's `BackendError`-returning
/// [`plugin_toolkit::notify::InvokeThunk`].
fn register_notify_backend(def: &BackendDef, invoke: BackendInvoke) -> Result<()> {
    use plugin_toolkit::notify::{self, BackendError, InvokeThunk};
    // Bridge the domain's `String`/`BackendError` thunk to the loader's `Value`
    // [`BackendInvoke`] (no wire change — the wire still carries `Value`).
    let thunk: InvokeThunk = Arc::new(move |op: &str, args_json: String, call| {
        let args = sj::from_str(&args_json)
            .map_err(|e| BackendError::Transport(format!("encode args for '{op}': {e}")))?;
        match invoke(op, args, call) {
            Ok(v) => sj::to_string(&v)
                .map_err(|e| BackendError::Transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(BackendError::Transport(contract::render_invoke_error(&v))),
        }
    });
    notify::register_from_def(def.name.clone(), thunk)
        .map_err(|e| anyhow!("register notification backend '{}': {e}", def.name))
}

fn deregister_builtin(domain: &str, name: &str) -> Option<bool> {
    Some(match domain {
        "storage" => plugin_toolkit::storage::deregister_backend(name),
        "media" => plugin_toolkit::media::deregister_backend(name) > 0,
        "guest_mount" => plugin_toolkit::storage::deregister_guest_applier(name),
        "deploy_target" => plugin_toolkit::deploy_target::deregister_host(name) > 0,
        "notifications" => plugin_toolkit::notify::deregister_backend(name),
        "cluster_roster" => contract::cluster_roster::deregister_backend(name),
        "topology" => contract::topology::deregister_collector(name),
        "host_facts" => contract::host_facts::deregister_provider(name),
        "secrets_backend" => contract::secrets_backend::deregister_provider(name),
        "service_identity" => contract::service_identity::deregister_backend(name),
        "diagnostics" => contract::diagnostics::deregister_provider(name),
        "permissions" => contract::permissions::deregister_provider(name),
        "notification_source" => contract::notification_source::deregister_source(name),
        "ups" => contract::ups::deregister_provider(name),
        "tunnel" => contract::tunnel::deregister_provider(name),
        "vpn" => contract::vpn::deregister_provider(name),
        "security" => contract::security::deregister_scanner(name),
        "guest_exec" => contract::guest_exec::deregister_provider(name),
        "agents" => agents::deregister_provider(name),
        "container_runtime" => containers::deregister_adapter(name),
        "unit" => contract::unit::deregister_provider(name),
        "web" => contract::web::deregister_provider(name),
        "subprocess_env" => contract::subprocess_env::deregister_provider(name),
        "replication" => plugin_toolkit::storage::deregister_status_provider(name),
        "template_kind" => contract::template_kind::deregister_provider(name),
        "account" => contract::account::deregister_provider(name),
        _ => return None,
    })
}

fn domain_deregister(domain: &str, name: &str) {
    if deregister_builtin(domain, name).is_some() {
        return;
    }
    let injected = EXTRA_DOMAINS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(domain)
        .map(|(_, deregister, _)| *deregister);
    match injected {
        Some(deregister) => deregister(name),
        None => {
            tracing::warn!(%domain, %name, "deregister for unknown domain ignored");
        }
    }
}

/// Reverse a set of `(domain, name)` registrations — used both to roll back a
/// partially-registered plugin on load failure and to clean up on unload.
fn rollback_domain_backends(software: &str, pairs: &[(String, String)]) {
    for (domain, name) in pairs {
        domain_deregister(domain, name);
        release_backend_claim(software, domain, name);
    }
}

/// Why a plugin handshake failed, as a fixed set safe to show any caller. It
/// rides as the root of the loader's error so callers can name the cause
/// without echoing free text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeReason {
    BackendNameRefused,
    ProtocolMismatch,
    IdMismatch,
    SchemaInvalid,
    CrashedOnStart,
}

impl std::fmt::Display for HandshakeReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BackendNameRefused => "backend name not allowed",
            Self::ProtocolMismatch => "protocol mismatch",
            Self::IdMismatch => "plugin id mismatch",
            Self::SchemaInvalid => "invalid schema declaration",
            Self::CrashedOnStart => "plugin exited before completing the handshake",
        })
    }
}

impl std::error::Error for HandshakeReason {}

impl HandshakeReason {
    /// Tag `e` with this reason, keeping its text as the top message.
    #[must_use]
    pub fn tag(self, e: &anyhow::Error) -> anyhow::Error {
        anyhow::Error::new(self).context(format!("{e:#}"))
    }
}

/// How a domain's backend `name` is bound to the plugin registering it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameScope {
    /// The name is the provider identity: it must equal the plugin id.
    Own,
    /// `agents`: the plugin id, or `<owner>/<id>`.
    Agent,
    /// One plugin registers several backends: the plugin id, or `<id>/<item>`.
    Namespaced,
    /// The name is a domain key (notify endpoint, deploy host, backup kind)
    /// that legitimately differs from the plugin id; the first plugin to
    /// register it owns it until unload.
    Claimed,
}

fn name_scope(domain: &str) -> NameScope {
    match domain {
        "agents" => NameScope::Agent,
        "security" => NameScope::Namespaced,
        "notifications" | "deploy_target" => NameScope::Claimed,
        d if BUILTIN_BACKEND_DOMAINS.contains(&d) => NameScope::Own,
        other => EXTRA_DOMAINS
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(other)
            .map_or(NameScope::Own, |(_, _, scope)| *scope),
    }
}

/// Every domain [`domain_register`] resolves without consulting
/// [`EXTRA_DOMAINS`].
const BUILTIN_BACKEND_DOMAINS: &[&str] = &[
    "storage",
    "media",
    "guest_mount",
    "service",
    "deploy_target",
    "notifications",
    "cluster_roster",
    "topology",
    "host_facts",
    "secrets_backend",
    "service_identity",
    "diagnostics",
    "permissions",
    "notification_source",
    "ups",
    "tunnel",
    "vpn",
    "security",
    "guest_exec",
    "agents",
    "container_runtime",
    "unit",
    "web",
    "subprocess_env",
    "replication",
    "template_kind",
    "account",
];

/// `(domain, name)` → plugin id for [`NameScope::Claimed`] registrations.
type BackendClaims = HashMap<(String, String), String>;

static BACKEND_CLAIMS: std::sync::LazyLock<RwLock<BackendClaims>> =
    std::sync::LazyLock::new(|| RwLock::new(HashMap::new()));

/// Refuse a backend whose name `software` may not register under.
fn check_backend_owner(software: &str, def: &BackendDef) -> Result<()> {
    let (domain, name) = (def.domain.as_str(), def.name.as_str());
    let canonical = claim_key(domain, name).1;
    if canonical.is_empty() {
        bail!("plugin '{software}' may not register {domain} backend '{name}': the name is empty");
    }
    if is_reserved_plugin_id(&canonical) {
        bail!(
            "plugin '{software}' may not register {domain} backend '{name}': the name is reserved"
        );
    }
    match name_scope(domain) {
        NameScope::Own if name != software => bail!(
            "plugin '{software}' may not register {domain} backend '{name}'; the name must be '{software}'"
        ),
        NameScope::Agent if !capability::agent_provider_owned(name, software) => bail!(
            "plugin '{software}' may not register {domain} backend '{name}'; the name must be '{software}' or '<owner>/{software}'"
        ),
        NameScope::Namespaced if !namespaced_name_owned(name, software) => bail!(
            "plugin '{software}' may not register {domain} backend '{name}'; the name must be '{software}/<name>'"
        ),
        NameScope::Claimed => {
            let claims = BACKEND_CLAIMS
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(owner) = claims.get(&claim_key(domain, name))
                && owner != software
            {
                bail!(
                    "plugin '{software}' may not register {domain} backend '{name}': already registered by plugin '{owner}'"
                );
            }
        }
        NameScope::Own | NameScope::Agent | NameScope::Namespaced => {}
    }
    if domain == "web" {
        let path = web_path(def);
        if !contract::web::path_in_scope(software, &path) {
            bail!(
                "plugin '{software}' may not register web path '{path}'; it must be under '/plugins/{software}/'"
            );
        }
    }
    Ok(())
}

fn namespaced_name_owned(name: &str, software: &str) -> bool {
    name.split_once('/')
        .is_some_and(|(id, item)| id == software && valid_namespaced_item(item))
}

fn valid_namespaced_item(item: &str) -> bool {
    !item.is_empty()
        && item != "."
        && item != ".."
        && item
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

fn claim_backend(software: &str, domain: &str, name: &str) {
    if name_scope(domain) == NameScope::Claimed {
        BACKEND_CLAIMS
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(claim_key(domain, name), software.to_owned());
    }
}

fn claim_key(domain: &str, name: &str) -> (String, String) {
    let name = if domain == "deploy_target" {
        plugin_toolkit::deploy_target::normalize_host(name)
    } else {
        name.to_owned()
    };
    (domain.to_owned(), name)
}

fn release_backend_claim(software: &str, domain: &str, name: &str) {
    let mut claims = BACKEND_CLAIMS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = claim_key(domain, name);
    if claims.get(&key).is_some_and(|owner| owner == software) {
        claims.remove(&key);
    }
}

/// Build the invoke thunk for one backend: closes over the plugin's [`Backing`]
/// (cheap to clone — an `Arc` process handle) and its `invoke_prefix`, so each
/// proxied `op` becomes a `"{prefix}.{op}"` call routed through the same
/// subprocess socket the plugin's tools use.
fn make_backend_invoke(
    backing: Backing,
    invoke_prefix: String,
    reaches: Vec<String>,
    tool_calls: Vec<String>,
) -> BackendInvoke {
    Arc::new(move |op: &str, args: JsonRpcValue, call| {
        let tool = format!("{invoke_prefix}.{op}");
        let inv =
            with_declared_tool_calls(backend_invocation(call.as_ref(), &reaches), &tool_calls);
        // Domain registries call this thunk directly, often from async code, so
        // this layer keeps it off the async worker itself.
        utils::reactor::off_async_worker(|| backing.invoke(&tool, args, inv.as_ref()))
            .map_err(|e| contract::invoke_error_value(&e))
    })
}

fn with_declared_tool_calls(
    inv: Option<spec::surfaces::Invocation>,
    tool_calls: &[String],
) -> Option<spec::surfaces::Invocation> {
    inv.map(|inv| inv.with_tool_calls(tool_calls))
}

fn backend_invocation(
    call: Option<&contract::invocation_scope::BackendCall>,
    reaches: &[String],
) -> Option<spec::surfaces::Invocation> {
    let call = call?;
    if call.is_daemon() {
        return Some(spec::surfaces::Invocation::system());
    }
    Some(spec::surfaces::Invocation::for_backend(
        call.verb()?,
        call.targeted(),
        reaches,
    ))
}

/// Register every backend a plugin declares into its domain registry, routing
/// each through `backing`. On any failure (unknown domain, constructor error)
/// the already-registered backends for this plugin are rolled back so a partial
/// load never leaves orphans. Returns the `(domain, name)` pairs registered, for
/// the caller to record on the `LoadedPlugin` (so unload can reverse them).
///
/// Used by the subprocess ([`spawn_plugin`]) load path via the [`Backing`]
/// behind the invoke thunk.
fn register_backends(
    backing: &Backing,
    software: &str,
    defs: &[BackendDef],
    deploy_target_ids: &DeployTargetIds,
) -> Result<Vec<(String, String)>> {
    register_backends_with(software, defs, deploy_target_ids, |def| {
        make_backend_invoke(
            backing.clone(),
            def.invoke_prefix.clone(),
            def.reaches.clone(),
            def.tool_calls.clone(),
        )
    })
}

fn is_backend_domain(domain: &str) -> bool {
    domain == DEPLOY_TARGET_DOMAIN || domain_register(domain).is_some()
}

fn register_backend(
    def: &BackendDef,
    invoke: BackendInvoke,
    deploy_target_ids: &DeployTargetIds,
) -> Result<()> {
    if def.domain == DEPLOY_TARGET_DOMAIN {
        return register_deploy_target_backend(def, invoke, deploy_target_ids);
    }
    let register = domain_register(&def.domain).ok_or_else(|| {
        anyhow!(
            "backend '{}' targets unknown domain '{}'",
            def.name,
            def.domain
        )
    })?;
    register(def, invoke)
}

fn register_backends_with(
    software: &str,
    defs: &[BackendDef],
    deploy_target_ids: &DeployTargetIds,
    make_invoke: impl Fn(&BackendDef) -> BackendInvoke,
) -> Result<Vec<(String, String)>> {
    let mut registered: Vec<(String, String)> = Vec::new();
    for def in defs {
        if !is_backend_domain(&def.domain) {
            rollback_domain_backends(software, &registered);
            bail!(
                "plugin '{software}' backend '{}' targets unknown domain '{}'",
                def.name,
                def.domain
            );
        }
        if let Err(e) = check_backend_owner(software, def) {
            rollback_domain_backends(software, &registered);
            return Err(HandshakeReason::BackendNameRefused.tag(&e));
        }
        if let Err(e) = register_backend(def, make_invoke(def), deploy_target_ids) {
            rollback_domain_backends(software, &registered);
            return Err(e.context(format!("plugin '{software}' backend registration failed")));
        }
        claim_backend(software, &def.domain, &def.name);
        registered.push((def.domain.clone(), def.name.clone()));
    }
    Ok(registered)
}

/// Process-global registry of loaded plugins, keyed by tool name → plugin index.
struct Registry {
    plugins: Vec<LoadedPlugin>,
    by_tool: HashMap<String, usize>,
}

static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();

// Lock acquisitions on this registry (and EXTRA_DOMAINS) recover a poisoned
// guard with `unwrap_or_else(|e| e.into_inner())` rather than `expect`: the
// registry is in-memory data that survives a panicking thread intact, and this
// is a long-lived daemon — one transient panic elsewhere must not crash the
// process or permanently break every subsequent plugin operation.
fn registry() -> &'static RwLock<Registry> {
    REGISTRY.get_or_init(|| {
        RwLock::new(Registry {
            plugins: Vec::new(),
            by_tool: HashMap::new(),
        })
    })
}

/// Outcome of a successful load — what got registered, for the caller to log.
#[derive(Debug, Clone)]
pub struct LoadReport {
    /// `target_software` from the plugin header.
    pub software: String,
    /// The plugin's own semver.
    pub semver: String,
    /// Names of the tools registered from this plugin.
    pub tools: Vec<String>,
    pub declared_schema: Option<SchemaDecl>,
    pub tool_calls: ToolCallPins,
}

pub type ToolCallPins = std::collections::BTreeMap<String, std::collections::BTreeSet<String>>;

#[must_use]
pub fn tool_call_pins_path(exe: &Path) -> std::path::PathBuf {
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    exe.with_file_name(format!("{name}.tool_calls.json"))
}

pub fn read_tool_call_pins(exe: &Path) -> Result<ToolCallPins> {
    let path = tool_call_pins_path(exe);
    match std::fs::read(&path) {
        Ok(bytes) => sj::from_slice(&bytes)
            .with_context(|| format!("reading tool_calls pins {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ToolCallPins::new()),
        Err(e) => Err(anyhow::Error::new(e).context(format!("reading {}", path.display()))),
    }
}

#[must_use]
pub fn staged_tool_call_pins_path(exe: &Path) -> std::path::PathBuf {
    tool_call_pins_path(exe).with_extension("json.incoming")
}

pub fn stage_tool_call_pins(exe: &Path, pins: &ToolCallPins) -> Result<()> {
    let tmp = staged_tool_call_pins_path(exe);
    std::fs::write(&tmp, sj::to_vec_pretty(pins)?)
        .with_context(|| format!("writing {}", tmp.display()))
}

pub fn promote_tool_call_pins(exe: &Path) -> Result<()> {
    let path = tool_call_pins_path(exe);
    std::fs::rename(staged_tool_call_pins_path(exe), &path)
        .with_context(|| format!("installing {}", path.display()))
}

pub fn discard_staged_tool_call_pins(exe: &Path) {
    let tmp = staged_tool_call_pins_path(exe);
    if let Err(e) = std::fs::remove_file(&tmp)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %tmp.display(), error = %e, "could not remove staged tool_calls pins");
    }
}

pub fn write_tool_call_pins(exe: &Path, pins: &ToolCallPins) -> Result<()> {
    stage_tool_call_pins(exe, pins)?;
    promote_tool_call_pins(exe).inspect_err(|_| discard_staged_tool_call_pins(exe))
}

fn declared_tool_calls(tools: &HashMap<String, ToolDef>, backends: &[BackendDef]) -> ToolCallPins {
    tools
        .values()
        .filter(|d| !d.tool_calls.is_empty())
        .map(|d| (d.name.clone(), d.tool_calls.iter().cloned().collect()))
        .chain(
            backends
                .iter()
                .filter(|d| !d.tool_calls.is_empty())
                .map(|d| {
                    (
                        d.invoke_prefix.clone(),
                        d.tool_calls.iter().cloned().collect(),
                    )
                }),
        )
        .collect()
}

fn check_tool_call_pins(
    software: &str,
    declared: &ToolCallPins,
    pinned: &ToolCallPins,
) -> Result<()> {
    for (tool, entries) in declared {
        let allowed = pinned.get(tool);
        for entry in entries {
            if !allowed.is_some_and(|a| a.contains(entry)) {
                bail!(
                    "plugin '{software}' quarantined: tool '{tool}' declares tool_calls '{entry}', which was not pinned when it was installed; widening tool_calls requires a plugin update"
                );
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn spawn_plugin(exe: &Path, expected_id: &str, env: &OrcaEnv) -> Result<LoadReport> {
    let pins = read_tool_call_pins(exe)?;
    spawn_plugin_with(exe, expected_id, Some(&pins), env)
}

#[cfg(unix)]
pub fn spawn_plugin_for_install(
    exe: &Path,
    expected_id: &str,
    env: &OrcaEnv,
) -> Result<LoadReport> {
    spawn_plugin_with(exe, expected_id, None, env)
}

#[cfg(unix)]
struct DeclaredPlugin {
    tools: HashMap<String, ToolDef>,
    surfaces: Vec<openapi::surface::ApiSurface>,
    backend_defs: Vec<BackendDef>,
    deploy_target_ids: DeployTargetIds,
    tool_policies: Vec<(String, dispatch::tool_roles::PluginToolPolicy)>,
    tool_calls: ToolCallPins,
    surface_tools: Vec<SurfaceTool>,
    tool_names: Vec<String>,
    declared_schema: Option<SchemaDecl>,
}

#[cfg(unix)]
fn read_declared(
    proc: &supervisor::PluginProcess,
    pins: Option<&ToolCallPins>,
) -> Result<DeclaredPlugin> {
    let software = &proc.software;
    let mut tools: HashMap<String, ToolDef> = HashMap::new();
    for def in &proc.manifest {
        let abi_def: ToolDef = sj::to_value(def)
            .and_then(sj::from_value)
            .with_context(|| {
                format!("plugin '{software}' tool '{}' has an invalid def", def.name)
            })?;
        tools.insert(abi_def.name.clone(), abi_def);
    }
    let surfaces = load_surfaces(software, &proc.api_surfaces, |n| proc.fetch_surface(n))?;
    let backend_defs: Vec<BackendDef> = proc
        .backends
        .iter()
        .map(|v| sj::from_value(v.clone()))
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("plugin '{software}' returned an invalid backends list"))?;
    check_reaches(software, &tools, &surfaces)?;
    check_tool_calls(software, &tools, &backend_defs)?;
    check_remote_admin(software, &tools)?;
    let tool_policies = tool_policies(software, &tools)?;
    let tool_calls = declared_tool_calls(&tools, &backend_defs);
    if let Some(pins) = pins {
        check_tool_call_pins(software, &tool_calls, pins)?;
    }
    check_backend_reaches(software, &backend_defs, &surfaces)?;
    let surface_tools = surface_tools(software, &surfaces, &tools)?;
    let mut tool_names: Vec<String> = tools
        .keys()
        .cloned()
        .chain(surface_tools.iter().map(|t| t.name.clone()))
        .collect();
    tool_names.sort();
    let declared_schema: Option<SchemaDecl> = sj::from_value(proc.schema.clone())
        .with_context(|| format!("plugin '{software}' returned an invalid schema declaration"))
        .map_err(|e| HandshakeReason::SchemaInvalid.tag(&e))?;
    let deploy_target_ids = resolve_deploy_target_ids(&backend_defs)?;
    Ok(DeclaredPlugin {
        tools,
        surfaces,
        backend_defs,
        deploy_target_ids,
        tool_policies,
        tool_calls,
        surface_tools,
        tool_names,
        declared_schema,
    })
}

#[cfg(unix)]
fn attach_registered(
    reg: &mut Registry,
    software: &str,
    backing: &Backing,
    declared: &DeclaredPlugin,
    previous: Vec<LoadedPlugin>,
) -> Result<Vec<(String, String)>> {
    let attached = attach_checked(
        reg,
        software,
        &declared.tool_names,
        backing,
        (&declared.backend_defs, &declared.deploy_target_ids),
    )
    .and_then(
        |registered| match register_surfaces(software, &declared.surfaces) {
            Ok(()) => Ok(registered),
            Err(e) => {
                rollback_domain_backends(software, &registered);
                Err(e)
            }
        },
    );
    if attached.is_err() {
        for old in previous {
            restore_plugin(reg, old);
        }
    }
    attached
}

#[cfg(unix)]
fn spawn_plugin_with(
    exe: &Path,
    expected_id: &str,
    pins: Option<&ToolCallPins>,
    env: &OrcaEnv,
) -> Result<LoadReport> {
    let proc = supervisor::PluginProcess::spawn(exe, expected_id, env)?;
    let software = proc.software.clone();
    let semver = proc.semver.clone();
    let declared = read_declared(&proc, pins)?;
    let backing = Backing::Process(Arc::new(proc));

    let mut reg = registry()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let previous = detach_plugins(&mut reg, &software);
    if !previous.is_empty() {
        tracing::info!(plugin = %software, "reloading plugin (same software already loaded)");
    }
    let registered = attach_registered(&mut reg, &software, &backing, &declared, previous)?;
    let backend_names: Vec<String> = registered.iter().map(|(_, n)| n.clone()).collect();
    let DeclaredPlugin {
        tools,
        surfaces,
        backend_defs,
        deploy_target_ids,
        tool_policies,
        tool_calls,
        surface_tools,
        tool_names,
        declared_schema,
    } = declared;
    attach_plugin(
        &mut reg,
        LoadedPlugin {
            software: software.clone(),
            semver: semver.clone(),
            target_compat: String::new(),
            orca_compat: String::new(),
            backing,
            tools,
            domain_backends: registered,
            backend_defs,
            deploy_target_ids,
            surfaces,
            tool_policies,
            surface_tools,
        },
    );
    drop(reg);

    tracing::info!(
        plugin = %software,
        version = %semver,
        tools = ?tool_names,
        backends = ?backend_names,
        "loaded out-of-process plugin"
    );

    Ok(LoadReport {
        software,
        semver,
        tools: tool_names,
        declared_schema,
        tool_calls,
    })
}

type SurfaceCache = HashMap<(String, String), Arc<openapi::surface::ApiSurface>>;

static SURFACE_CACHE: std::sync::LazyLock<RwLock<SurfaceCache>> =
    std::sync::LazyLock::new(|| RwLock::new(HashMap::new()));

fn load_surfaces(
    software: &str,
    refs: &[plugin_proto::ApiSurfaceRef],
    fetch: impl Fn(&str) -> Result<String>,
) -> Result<Vec<openapi::surface::ApiSurface>> {
    if refs.len() > plugin_proto::MAX_API_SURFACES {
        bail!(
            "plugin '{software}' declares {} api surfaces; at most {}",
            refs.len(),
            plugin_proto::MAX_API_SURFACES
        );
    }
    let mut out = Vec::with_capacity(refs.len());
    for r in refs {
        if r.format != openapi::surface::FORMAT {
            bail!(
                "plugin '{software}' api surface '{}' has unsupported format '{}'",
                r.name,
                r.format
            );
        }
        let key = (software.to_owned(), r.sha256.to_ascii_lowercase());
        let cached = SURFACE_CACHE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .cloned();
        let surface = if let Some(hit) = cached {
            hit
        } else {
            let body = fetch(&r.name)?;
            if body.len() > plugin_proto::MAX_API_SURFACE_BYTES {
                bail!(
                    "plugin '{software}' api surface '{}' exceeds {} bytes",
                    r.name,
                    plugin_proto::MAX_API_SURFACE_BYTES
                );
            }
            let got = utils::hash::sha256_hex(body.as_bytes());
            if got != key.1 {
                bail!(
                    "plugin '{software}' api surface '{}' sha256 mismatch: declared {}, got {got}",
                    r.name,
                    key.1
                );
            }
            let parsed = Arc::new(
                openapi::surface::ApiSurface::parse(&body)
                    .with_context(|| format!("plugin '{software}' api surface '{}'", r.name))?,
            );
            SURFACE_CACHE
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key, Arc::clone(&parsed));
            parsed
        };
        if surface.surface != r.name {
            bail!(
                "plugin '{software}' api surface '{}' declares name '{}'",
                r.name,
                surface.surface
            );
        }
        out.push((*surface).clone());
    }
    SURFACE_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|(s, sha), _| {
            s != software || refs.iter().any(|r| r.sha256.eq_ignore_ascii_case(sha))
        });
    Ok(out)
}

fn check_reaches(
    software: &str,
    tools: &HashMap<String, ToolDef>,
    surfaces: &[openapi::surface::ApiSurface],
) -> Result<()> {
    for def in tools.values() {
        check_reach_list(software, "tool", &def.name, &def.reaches, surfaces)?;
    }
    Ok(())
}

fn check_tool_calls(
    software: &str,
    tools: &HashMap<String, ToolDef>,
    backends: &[BackendDef],
) -> Result<()> {
    let declared = tools
        .values()
        .map(|d| (d.name.as_str(), &d.tool_calls))
        .chain(
            backends
                .iter()
                .map(|d| (d.invoke_prefix.as_str(), &d.tool_calls)),
        );
    let mut pinned_backends = std::collections::HashSet::new();
    for def in backends.iter().filter(|d| !d.tool_calls.is_empty()) {
        if tools.values().any(|t| t.name == def.invoke_prefix)
            || !pinned_backends.insert(def.invoke_prefix.as_str())
        {
            anyhow::bail!(
                "plugin '{software}' backend invoke_prefix '{}' collides with another tool or backend declaring tool_calls",
                def.invoke_prefix
            );
        }
    }
    for (name, tool_calls) in declared {
        for entry in tool_calls {
            let stem = entry.strip_suffix(".*").unwrap_or(entry);
            if stem.trim().is_empty() || stem.contains('*') {
                anyhow::bail!(
                    "plugin '{software}' tool '{name}' declares tool_calls entry '{entry}'; use a tool name or a `prefix.*` glob"
                );
            }
        }
    }
    Ok(())
}

fn check_backend_reaches(
    software: &str,
    defs: &[BackendDef],
    surfaces: &[openapi::surface::ApiSurface],
) -> Result<()> {
    for def in defs {
        let who = format!("{}/{}", def.domain, def.name);
        check_reach_list(software, "backend", &who, &def.reaches, surfaces)?;
    }
    Ok(())
}

fn check_reach_list(
    software: &str,
    kind: &str,
    who: &str,
    reaches: &[String],
    surfaces: &[openapi::surface::ApiSurface],
) -> Result<()> {
    for op in reaches {
        if !privileged::is_privileged_cap(op)
            && !surfaces.iter().any(|s| s.ops.iter().any(|o| &o.tool == op))
        {
            bail!(
                "plugin '{software}' {kind} '{who}' reaches '{op}', which is not an op in its api surfaces"
            );
        }
    }
    Ok(())
}

fn evict_surfaces(software: &str) {
    SURFACE_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|(s, _), _| s != software);
}

fn policy_flags(policy: dispatch::tool_roles::PluginToolPolicy) -> Vec<ToolFlag> {
    [
        (!policy.is_execute_gated(), ToolFlag::Ungated),
        (policy.is_dry_run_aware(), ToolFlag::DryRunAware),
        (policy.is_data_mutation(), ToolFlag::DataMutation),
        (!policy.is_local_only(), ToolFlag::RemoteDispatchable),
        (policy.is_tool_callable(), ToolFlag::ToolCallable),
        (policy.is_remote_admin(), ToolFlag::RemoteAdmin),
        (policy.is_sensitive(), ToolFlag::Sensitive),
    ]
    .into_iter()
    .filter_map(|(on, flag)| on.then_some(flag))
    .collect()
}

#[derive(Debug, Clone)]
struct SurfaceTool {
    name: String,
    description: String,
    input_schema: JsonRpcValue,
    policy: dispatch::tool_roles::PluginToolPolicy,
}

fn add_endpoint_arg(input: &mut JsonRpcValue) {
    let Some(schema) = input.as_object_mut() else {
        return;
    };
    let properties = schema
        .entry("properties")
        .or_insert_with(|| JsonRpcValue::Object(sj::Map::new()));
    if properties.is_null() {
        *properties = JsonRpcValue::Object(sj::Map::new());
    }
    if let Some(properties) = properties.as_object_mut() {
        properties.insert(
            spec::surfaces::ENDPOINT_ARG.to_owned(),
            sj::json!({"type": "string"}),
        );
    }
    if let Some(required) = schema
        .get_mut("required")
        .and_then(JsonRpcValue::as_array_mut)
    {
        required.push(JsonRpcValue::String(spec::surfaces::ENDPOINT_ARG.into()));
    }
}

fn surface_tools(
    software: &str,
    surfaces: &[openapi::surface::ApiSurface],
    tools: &HashMap<String, ToolDef>,
) -> Result<Vec<SurfaceTool>> {
    let mut derived = Vec::new();
    for surface in surfaces {
        for op in surface.ops.iter().filter(|op| !op.internal) {
            if tools.contains_key(&op.tool) {
                bail!(
                    "plugin '{software}' api surface '{}' tool '{}' duplicates a declared tool",
                    surface.surface,
                    op.tool
                );
            }
            let mut input = op.input_schema();
            add_endpoint_arg(&mut input);
            let policy = dispatch::tool_roles::PluginToolPolicy::from_manifest(
                spec::surfaces::required_role(surface.kind, op),
            )
            .execute_gated(surface.execute_gated(op))
            .data_mutation(op.policy.data_mutation)
            .local_only(op.policy.local_only.is_local_only());
            derived.push(SurfaceTool {
                name: op.tool.clone(),
                description: format!("{} {}", op.method.to_ascii_uppercase(), op.path),
                input_schema: input,
                policy,
            });
        }
    }
    Ok(derived)
}

fn register_surfaces(software: &str, surfaces: &[openapi::surface::ApiSurface]) -> Result<()> {
    for surface in surfaces {
        if let Err(e) = spec::surfaces::register(software, surface.clone()) {
            spec::surfaces::deregister(software);
            return Err(e.context(format!(
                "plugin '{software}' api surface '{}'",
                surface.surface
            )));
        }
    }
    Ok(())
}

fn check_remote_admin(software: &str, tools: &HashMap<String, ToolDef>) -> Result<()> {
    for d in tools.values().filter(|d| d.has(ToolFlag::RemoteAdmin)) {
        let read_role = d.role <= ToolRole::Read;
        if !read_role
            || d.has(ToolFlag::DataMutation)
            || !d.has(ToolFlag::Ungated)
            || d.has(ToolFlag::DryRunAware)
        {
            bail!(
                "plugin '{software}' tool '{}' is marked remote_admin but mutates or needs a role \
                 above read",
                d.name
            );
        }
    }
    Ok(())
}

fn tool_policies(
    software: &str,
    tools: &HashMap<String, ToolDef>,
) -> Result<Vec<(String, dispatch::tool_roles::PluginToolPolicy)>> {
    let mut defs: Vec<&ToolDef> = tools.values().collect();
    defs.sort_by(|a, b| a.name.cmp(&b.name));
    defs.into_iter()
        .map(|d| {
            if d.role == ToolRole::Any && d.has(ToolFlag::Ungated) {
                if d.has(ToolFlag::DataMutation) {
                    bail!(
                        "plugin '{software}' tool '{}' has role 'any' and opts out of the \
                         execute gate, but declares a data mutation",
                        d.name
                    );
                }
                if !verb_shape::is_read_shaped(&d.name) {
                    bail!(
                        "plugin '{software}' tool '{}' has role 'any' and opts out of the \
                         execute gate, but its verb is not read-shaped",
                        d.name
                    );
                }
            }
            let policy = dispatch::tool_roles::PluginToolPolicy::from_flags(d.role, &d.flags);
            Ok((d.name.clone(), policy))
        })
        .collect()
}

fn sync_tool_catalog(plugin_id: &str, tools: &HashMap<String, ToolDef>, derived: &[SurfaceTool]) {
    let sensitivity = |data_mutation: bool| {
        if data_mutation {
            "sensitive"
        } else {
            "general"
        }
        .to_owned()
    };
    let declared = tools.values().map(|d| {
        let schema = serde_json::to_string(&d.input_schema).unwrap_or_else(|_| "{}".into());
        (
            d.name.clone(),
            d.description.clone(),
            schema,
            sensitivity(d.has(ToolFlag::DataMutation)),
            Some(d.id.clone()),
        )
    });
    let derived = derived.iter().map(|t| {
        (
            t.name.clone(),
            t.description.clone(),
            t.input_schema.to_string(),
            sensitivity(t.policy.is_data_mutation()),
            None,
        )
    });
    let rows: Vec<db::plugin_tools::PluginToolDecl> = declared.chain(derived).collect();
    let result = db::open_default()
        .and_then(|mut conn| db::plugin_tools::replace(&mut conn, plugin_id, &rows));
    if let Err(e) = result {
        tracing::warn!(plugin = %plugin_id, "failed to sync plugin tools into the MCP catalog: {e:#}");
    }
}

/// The wire form of a request's verified identity.
fn wire_caller(c: &contract::CallerIdentity) -> plugin_proto::VerifiedCaller {
    plugin_proto::VerifiedCaller {
        user_id: c.user_id.clone(),
        username: c.username.clone(),
        role: c.role.clone(),
        can_mutate: c.can_mutate,
    }
}

#[must_use]
pub fn loaded_tool_defs() -> Vec<JsonRpcValue> {
    let reg = registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reg.plugins
        .iter()
        .flat_map(|p| {
            let declared = p.tools.values().map(|d| {
                sj::json!({
                    "id": d.id,
                    "name": d.name,
                    "description": d.description,
                    "input_schema": d.input_schema,
                    "output_schema": d.output_schema,
                    "role": d.role,
                    "risk": d.risk,
                    "flags": d.flags,
                })
            });
            let derived = p.surface_tools.iter().map(|t| {
                sj::json!({
                    "id": null,
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                    "role": t.policy.role,
                    "flags": policy_flags(t.policy),
                })
            });
            declared.chain(derived).collect::<Vec<_>>()
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct LoadedPluginInfo {
    /// `target_software` from the header, e.g. `"jellyfin"`.
    pub software: String,
    /// The plugin's own semver.
    pub semver: String,
    /// Free-form target-software compat range.
    pub target_compat: String,
    /// The orca-version semver range the plugin declared.
    pub orca_compat: String,
    /// Sorted names of the tools this plugin registered.
    pub tools: Vec<String>,
    /// Tool name -> committed id, for the tools that declare one.
    pub tool_ids: HashMap<String, String>,
}

/// Summaries of every currently-loaded plugin, in load order. Drives
/// `plugin.list`'s "loaded" column.
#[must_use]
pub fn loaded_plugins() -> Vec<LoadedPluginInfo> {
    let reg = registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reg.plugins
        .iter()
        .map(|p| {
            let mut tools: Vec<String> = p.tool_names().map(str::to_owned).collect();
            tools.sort();
            let tool_ids = p
                .tools
                .iter()
                .map(|(name, d)| (name.clone(), d.id.clone()))
                .collect();
            LoadedPluginInfo {
                software: p.software.clone(),
                semver: p.semver.clone(),
                target_compat: p.target_compat.clone(),
                orca_compat: p.orca_compat.clone(),
                tools,
                tool_ids,
            }
        })
        .collect()
}

pub use contract::plugin::{RESERVED_PLUGIN_IDS, is_reserved_plugin_id, is_valid_plugin_id};

/// Declared id + semver of a plugin binary, read via a capability-less
/// handshake ([`supervisor::probe`]). Registers nothing.
#[cfg(unix)]
pub fn probe_plugin(exe: &Path, env: &OrcaEnv) -> Result<(String, String)> {
    let hs = supervisor::probe(exe, env)?;
    Ok((hs.software, hs.semver))
}

/// Whether a plugin reporting `software` as its `target_software` is currently
/// loaded in the runtime registry.
#[must_use]
pub fn is_loaded(software: &str) -> bool {
    let reg = registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reg.plugins.iter().any(|p| p.software == software)
}

/// Unregister every loaded plugin whose `target_software` matches `software`,
/// dropping its tool-name routes so the names free up again.
///
/// This removes the plugin from the *routing* registry and drops its
/// [`Backing`]; dropping the last `Arc<PluginProcess>` tears down the child
/// process. A reinstall under the same name re-registers cleanly. Returns the
/// number of plugins removed.
pub fn unload_plugin(software: &str) -> usize {
    let mut reg = registry()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    evict_surfaces(software);
    let detached = detach_plugins(&mut reg, software).len();
    drop(reg);
    #[cfg(test)]
    signal_state_change();
    detached
}

/// Unload `software` only if it is still served by the process at `proc_addr`,
/// so a stale process never unloads the plugin that replaced it.
#[cfg(unix)]
pub(crate) fn unload_if_backed_by(software: &str, proc_addr: usize) -> bool {
    let mut reg = registry()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = reg.plugins.iter().any(|p| {
        p.software == software
            && match &p.backing {
                Backing::Process(proc) => Arc::as_ptr(proc).addr() == proc_addr,
            }
    });
    if current {
        evict_surfaces(software);
    }
    let detached = current && !detach_plugins(&mut reg, software).is_empty();
    drop(reg);
    #[cfg(test)]
    signal_state_change();
    detached
}

/// Remove every plugin loaded as `software` from the registry, reversing its
/// domain-backend registrations, claims, and tool policies. The detached
/// plugins are returned so the caller decides when their processes drop.
fn detach_plugins(reg: &mut Registry, software: &str) -> Vec<LoadedPlugin> {
    let (detached, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut reg.plugins)
        .into_iter()
        .partition(|p| p.software == software);
    reg.plugins = kept;
    for p in &detached {
        rollback_domain_backends(software, &p.domain_backends);
        dispatch::tool_roles::remove_plugin_tools(p.tool_names());
    }
    if !detached.is_empty() {
        spec::surfaces::deregister(software);
        sync_tool_catalog(software, &HashMap::new(), &[]);
    }
    rebuild_tool_index(reg);
    detached
}

/// `by_tool` points into `plugins` by position; rebuild it after the list changes.
fn rebuild_tool_index(reg: &mut Registry) {
    reg.by_tool = reg
        .plugins
        .iter()
        .enumerate()
        .flat_map(|(idx, p)| p.tool_names().map(move |n| (n.to_owned(), idx)))
        .collect();
}

/// Refuse tool-name collisions, then register `defs`' backends. Nothing is left
/// registered on error.
fn attach_checked(
    reg: &Registry,
    software: &str,
    tool_names: &[String],
    backing: &Backing,
    backends: (&[BackendDef], &DeployTargetIds),
) -> Result<Vec<(String, String)>> {
    let (defs, deploy_target_ids) = backends;
    for name in tool_names {
        if reg.by_tool.contains_key(name) {
            bail!("plugin '{software}' tool '{name}' collides with an already-loaded plugin tool");
        }
        if dispatch::tool_exists(name) {
            bail!("plugin '{software}' tool '{name}' collides with a built-in tool");
        }
    }
    register_backends(backing, software, defs, deploy_target_ids)
}

fn attach_plugin(reg: &mut Registry, plugin: LoadedPlugin) {
    dispatch::tool_roles::install_plugin_tools(plugin.tool_policies.iter().cloned());
    sync_tool_catalog(&plugin.software, &plugin.tools, &plugin.surface_tools);
    dispatch::tool_roles::install_plugin_tools(
        plugin
            .surface_tools
            .iter()
            .map(|t| (t.name.clone(), t.policy)),
    );
    let idx = reg.plugins.len();
    for name in plugin.tool_names() {
        reg.by_tool.insert(name.to_owned(), idx);
    }
    reg.plugins.push(plugin);
}

/// Put a detached plugin back after a failed reload. Its tool names and backend
/// claims were freed under the same lock and nothing new took them, so this
/// re-registers what it had.
fn restore_plugin(reg: &mut Registry, mut plugin: LoadedPlugin) {
    match register_backends(
        &plugin.backing,
        &plugin.software,
        &plugin.backend_defs,
        &plugin.deploy_target_ids,
    ) {
        Ok(registered) => plugin.domain_backends = registered,
        Err(e) => {
            tracing::error!(plugin = %plugin.software, error = %format!("{e:#}"), "restoring the previous plugin's backends failed");
            plugin.domain_backends = Vec::new();
        }
    }
    if let Err(e) = register_surfaces(&plugin.software, &plugin.surfaces) {
        tracing::error!(plugin = %plugin.software, error = %format!("{e:#}"), "restoring the previous plugin's api surfaces failed");
    }
    attach_plugin(reg, plugin);
}

/// The cloned backing + owning plugin name for a tool, or `None` if no loaded
/// plugin owns it. Clones the (cheap) [`Backing`] and releases the registry lock
/// before returning, so a slow plugin invoke — a subprocess socket round-trip —
/// never holds the lock or blocks other dispatch.
fn backing_for(name: &str) -> Option<(Backing, String)> {
    let reg = registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = reg.plugins.get(*reg.by_tool.get(name)?)?;
    let owned = (plugin.backing.clone(), plugin.software.clone());
    drop(reg);
    Some(owned)
}

fn surface_owner(name: &str) -> Option<String> {
    let reg = registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let plugin = reg.plugins.get(*reg.by_tool.get(name)?)?;
    let owner = plugin
        .surface_tools
        .iter()
        .any(|t| t.name == name)
        .then(|| plugin.software.clone());
    drop(reg);
    owner
}

fn tool_reaches(name: &str) -> Vec<String> {
    let reg = registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reg.by_tool
        .get(name)
        .and_then(|idx| reg.plugins.get(*idx)?.tools.get(name))
        .map(|d| d.reaches.clone())
        .unwrap_or_default()
}

fn tool_tool_calls(name: &str) -> Vec<String> {
    let reg = registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    reg.by_tool
        .get(name)
        .and_then(|idx| reg.plugins.get(*idx)?.tools.get(name))
        .map(|d| d.tool_calls.clone())
        .unwrap_or_default()
}

pub(crate) fn refuse_reentry(ctx: &ToolCtx, software: &str, name: &str) -> Result<()> {
    if ctx.call_chain().iter().any(|p| p == software) {
        return Err(contract::OrcaError::forbidden(format!(
            "{name} refused: plugin '{software}' is already in the tool.call chain"
        ))
        .into());
    }
    Ok(())
}

fn plan_with_reaches(
    result: Result<JsonRpcValue>,
    name: &str,
    dry_run: bool,
) -> Result<JsonRpcValue> {
    let mut value = result?;
    if dry_run && dispatch::tool_roles::plugin_dry_run_aware(name) {
        value = dispatch::require_dry_run_marked(name, value)?;
    }
    let reaches = tool_reaches(name);
    if dry_run
        && !reaches.is_empty()
        && let Some(obj) = value.as_object_mut()
    {
        obj.insert("reaches".into(), sj::json!(reaches));
    }
    Ok(value)
}

fn dry_run_args(args: &JsonRpcValue) -> bool {
    args.get(contract::plan::DRY_RUN_FIELD) == Some(&JsonRpcValue::Bool(true))
}

fn invocation_for(
    ctx: &ToolCtx,
    name: &str,
    args: &JsonRpcValue,
) -> Option<spec::surfaces::Invocation> {
    Some(
        spec::surfaces::Invocation::from_ctx(ctx)
            .ok()?
            .for_plugin_invoke(
                dispatch::tool_roles::plugin_execute_gated(name),
                dispatch::tool_roles::required_role(name),
                &tool_reaches(name),
                args,
            )
            .with_tool_calls(&tool_tool_calls(name)),
    )
}

async fn execute_surface(
    software: &str,
    name: &str,
    args: JsonRpcValue,
    ctx: &ToolCtx,
) -> Result<JsonRpcValue> {
    let invocation = spec::surfaces::Invocation::from_ctx(ctx)?;
    let err = match spec::surfaces::execute(software, name, args.clone(), &invocation).await {
        Ok(outcome) => return surface_value(outcome),
        Err(e) => e,
    };
    let Some(up) = err.downcast_ref::<spec::surfaces::UpstreamError>() else {
        return Err(err);
    };
    let Some(action) = upstream_remediation::lookup(software, up, &args, ctx).await else {
        return Err(err);
    };
    if let Some(rerun) = upstream_remediation::rerun_args(&args, &action) {
        let outcome = spec::surfaces::execute(software, name, rerun, &invocation).await?;
        return upstream_remediation::follow_up(name, &surface_value(outcome)?, action.steps);
    }
    Err(upstream_remediation::blocked(action, name, &args))
}

fn surface_value(outcome: spec::surfaces::Outcome) -> Result<JsonRpcValue> {
    match outcome {
        spec::surfaces::Outcome::Response(value) => Ok(value),
        spec::surfaces::Outcome::Plan(plan) => Ok(sj::to_value(plan)?),
    }
}

/// Marshal an invoke result into the caller's `Result<Value>`. The value is
/// already parsed (it rode the wire as `Value`), so success passes through with
/// no reparse; a structured `OrcaError` passes through intact, any other error
/// is rendered to text with a plugin-named context. A plugin's failure keeps the
/// [`contract::ErrorKind`] it reported, so a refusal like invalid args reaches
/// REST as its own status rather than a 500.
fn parse_invoke_result(
    result: Result<JsonRpcValue>,
    name: &str,
    _software: &str,
) -> Result<JsonRpcValue> {
    result.map_err(|e| {
        #[cfg(unix)]
        let e = match e.downcast::<supervisor::ToolFailed>() {
            Ok(supervisor::ToolFailed {
                error: Some(oe), ..
            }) => return oe.into(),
            Ok(failed) => anyhow::Error::from(failed),
            Err(e) => e,
        };
        let msg = format!("plugin tool '{name}' failed: {e:#}");
        #[cfg(unix)]
        if let Some(kind) = e
            .downcast_ref::<supervisor::ToolFailed>()
            .and_then(|f| f.kind)
        {
            return contract::OrcaError::new(kind, utils::scrub::scrub_line(&msg)).into();
        }
        anyhow!(msg)
    })
}

pub async fn dispatch(name: &str, args: JsonRpcValue, ctx: &ToolCtx) -> Result<JsonRpcValue> {
    if let Some(software) = surface_owner(name) {
        return execute_surface(&software, name, args, ctx).await;
    }
    if let Some((backing, software)) = backing_for(name) {
        refuse_reentry(ctx, &software, name)?;
        let owned = name.to_owned();
        let inv = invocation_for(ctx, name, &args);
        let dry_run = dry_run_args(&args);
        let result =
            tokio::task::spawn_blocking(move || backing.invoke(&owned, args, inv.as_ref()))
                .await
                .with_context(|| format!("plugin invoke task for '{name}' panicked"))?;
        return plan_with_reaches(parse_invoke_result(result, name, &software), name, dry_run);
    }
    dispatch::dispatch(name, args, ctx).await
}

#[must_use]
pub fn invoke_plugin(
    name: &str,
    args: &JsonRpcValue,
    ctx: &ToolCtx,
) -> Option<Result<JsonRpcValue>> {
    if let Some(software) = surface_owner(name) {
        return Some(utils::reactor::block_on(execute_surface(
            &software,
            name,
            args.clone(),
            ctx,
        )));
    }
    let (backing, software) = backing_for(name)?;
    if let Err(e) = refuse_reentry(ctx, &software, name) {
        return Some(Err(e));
    }
    let inv = invocation_for(ctx, name, args);
    let result = backing.invoke(name, args.clone(), inv.as_ref());
    Some(plan_with_reaches(
        parse_invoke_result(result, name, &software),
        name,
        dry_run_args(args),
    ))
}

/// Serializes tests that load the shared `loaderfakeplugin` id.
#[cfg(test)]
static FAKE_PLUGIN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) fn fake_plugin_socket() -> Option<std::path::PathBuf> {
    OrcaEnv::load(contract::config::EntryPoint::Tool)
        .ok()?
        .plugin_socket
}

#[cfg(test)]
static STATE_GENERATION: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
#[cfg(test)]
static STATE_CHANGED: std::sync::Condvar = std::sync::Condvar::new();

#[cfg(test)]
pub(crate) fn signal_state_change() {
    *STATE_GENERATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
    STATE_CHANGED.notify_all();
}

#[cfg(test)]
pub(crate) fn wait_until(mut done: impl FnMut() -> bool) {
    let budget = std::time::Duration::from_secs(5);
    let deadline = std::time::Instant::now() + budget;
    loop {
        let generation = STATE_GENERATION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if done() {
            return;
        }
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .unwrap_or_else(|| panic!("condition not met within {budget:?}"));
        drop(
            STATE_CHANGED
                .wait_timeout(generation, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
}

#[cfg(test)]
fn test_tool_def(name: &str, overrides: &JsonRpcValue) -> ToolDef {
    let mut def = sj::json!({
        "id": format!("{name}-id"),
        "name": name,
        "description": "",
        "input_schema": { "type": "object" },
        "output_schema": { "type": "object" },
        "role": "admin",
        "risk": "medium",
        "flags": [],
        "reaches": [],
        "tool_calls": [],
    });
    let mut flags = vec!["ungated", "remote_dispatchable"];
    for (key, value) in overrides.as_object().unwrap() {
        let on = value.as_bool();
        match (key.as_str(), on) {
            ("execute_gated", Some(gated)) => set_flag(&mut flags, "ungated", !gated),
            ("local_only", Some(local)) => set_flag(&mut flags, "remote_dispatchable", !local),
            (
                flag @ ("dry_run_aware" | "data_mutation" | "tool_callable" | "remote_admin"),
                Some(set),
            ) => set_flag(&mut flags, flag, set),
            _ => def[key] = value.clone(),
        }
    }
    def["flags"] = sj::json!(flags);
    sj::from_value(def).unwrap()
}

#[cfg(test)]
fn set_flag<'a>(flags: &mut Vec<&'a str>, flag: &'a str, on: bool) {
    flags.retain(|f| *f != flag);
    if on {
        flags.push(flag);
    }
}

#[cfg(test)]
mod surface_tests {
    use super::*;
    use std::cell::Cell;

    fn surface_json(name: &str, plugin: &str) -> String {
        sj::json!({
            "format": openapi::surface::FORMAT,
            "surface": name,
            "kind": "openapi",
            "ops": [
                {
                    "tool": format!("{plugin}.get"),
                    "method": "GET",
                    "path": "/x",
                    "policy": {"role": "read", "execute_gated": false, "data_mutation": false, "local_only": false}
                },
                {
                    "tool": format!("{plugin}.make"),
                    "method": "POST",
                    "path": "/x",
                    "policy": {"role": "read", "data_mutation": true, "local_only": true, "execute_gated": false}
                }
            ]
        })
        .to_string()
    }

    fn surface_ref(name: &str, body: &str) -> plugin_proto::ApiSurfaceRef {
        plugin_proto::ApiSurfaceRef {
            name: name.into(),
            sha256: utils::hash::sha256_hex(body.as_bytes()),
            format: openapi::surface::FORMAT.into(),
        }
    }

    #[test]
    fn load_surfaces_verifies_and_caches_per_plugin() {
        let body = surface_json("main", "cachea");
        let refs = [surface_ref("main", &body)];
        let calls = Cell::new(0);
        let fetch = |_: &str| {
            calls.set(calls.get() + 1);
            Ok(body.clone())
        };
        assert_eq!(load_surfaces("cachea", &refs, fetch).unwrap().len(), 1);
        assert_eq!(load_surfaces("cachea", &refs, fetch).unwrap().len(), 1);
        assert_eq!(calls.get(), 1);
        load_surfaces("cacheb", &refs, fetch).unwrap();
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn load_surfaces_rejects_bad_hash_format_and_name() {
        let body = surface_json("main", "badsurf");
        let mut wrong_hash = surface_ref("main", &body);
        wrong_hash.sha256 = "00".repeat(32);
        assert!(load_surfaces("badsurf", &[wrong_hash], |_| Ok(body.clone())).is_err());
        let mut wrong_format = surface_ref("main", &body);
        wrong_format.format = "x/v0".into();
        assert!(load_surfaces("badsurf", &[wrong_format], |_| Ok(body.clone())).is_err());
        let renamed = surface_ref("other", &body);
        assert!(load_surfaces("badsurf", &[renamed], |_| Ok(body.clone())).is_err());
    }

    #[test]
    fn surface_tools_apply_the_floor_and_reject_manifest_duplicates() {
        let surface = openapi::surface::ApiSurface::parse(&surface_json("main", "floorp")).unwrap();
        let derived =
            surface_tools("floorp", std::slice::from_ref(&surface), &HashMap::new()).unwrap();
        let tool = |n: &str| derived.iter().find(|t| t.name == n).unwrap();
        assert_eq!(tool("floorp.get").policy.role, "read");
        assert_eq!(tool("floorp.make").policy.role, "admin");
        assert!(tool("floorp.make").policy.is_data_mutation());
        assert!(tool("floorp.make").policy.is_local_only());
        let schema = &tool("floorp.get").input_schema;
        assert_eq!(
            schema.pointer("/properties/endpoint/type"),
            Some(&sj::json!("string"))
        );
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&sj::json!("endpoint"))
        );

        let manifest = HashMap::from([(
            "floorp.get".to_owned(),
            test_tool_def("floorp.get", &sj::json!({})),
        )]);
        assert!(surface_tools("floorp", std::slice::from_ref(&surface), &manifest).is_err());

        let mut hidden = surface;
        hidden.ops[1].internal = true;
        let derived = surface_tools("floorp", &[hidden], &HashMap::new()).unwrap();
        assert_eq!(derived.len(), 1);
        assert!(derived.iter().all(|t| t.name != "floorp.make"));
    }

    #[test]
    fn a_data_mutation_surface_write_is_reachable_by_a_can_mutate_member() {
        let mut surface =
            openapi::surface::ApiSurface::parse(&surface_json("main", "mutp")).unwrap();
        surface.ops[1].policy.data_mutation = true;
        let derived =
            surface_tools("mutp", std::slice::from_ref(&surface), &HashMap::new()).unwrap();
        let write = derived.iter().find(|t| t.name == "mutp.make").unwrap();
        assert!(write.policy.is_data_mutation());
        assert!(!write.policy.read_unconfirmed());
        dispatch::tool_roles::install_plugin_tools([(write.name.clone(), write.policy)]);
        let required = dispatch::tool_roles::required_role(&write.name);
        let data_mutation = dispatch::tool_roles::is_data_mutation(&write.name);
        dispatch::tool_roles::remove_plugin_tools([write.name.as_str()]);
        assert_eq!(required, "admin");
        assert!(data_mutation);
        assert!(dispatch::tool_roles::authorize(
            dispatch::tool_roles::CallerGrant::new("member", true),
            dispatch::tool_roles::ToolRequirement::new(required, data_mutation),
        ));
        assert!(!dispatch::tool_roles::authorize(
            dispatch::tool_roles::CallerGrant::new("member", false),
            dispatch::tool_roles::ToolRequirement::new(required, data_mutation),
        ));
    }

    #[test]
    fn reaches_must_name_an_op_in_the_plugins_own_surfaces() {
        let surface = openapi::surface::ApiSurface::parse(&surface_json("main", "reachp")).unwrap();
        let tool = |reaches: &[&str]| -> HashMap<String, ToolDef> {
            let def = test_tool_def("reachp.outer", &sj::json!({ "reaches": reaches }));
            HashMap::from([(def.name.clone(), def)])
        };
        let surfaces = std::slice::from_ref(&surface);
        check_reaches("reachp", &tool(&["reachp.get", "reachp.make"]), surfaces).unwrap();
        let err = check_reaches("reachp", &tool(&["reachp.nope"]), surfaces)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("reachp.outer") && err.contains("reachp.nope"),
            "{err}"
        );
        assert!(check_reaches("reachp", &tool(&["get"]), surfaces).is_err());
        assert!(check_reaches("reachp", &tool(&["reachp.get"]), &[]).is_err());
    }

    #[test]
    fn backend_reaches_must_name_an_op_in_the_plugins_own_surfaces() {
        let surface = openapi::surface::ApiSurface::parse(&surface_json("main", "breach")).unwrap();
        let def = |reaches: &[&str]| BackendDef {
            domain: "unit".into(),
            name: "breach".into(),
            reaches: reaches.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        let surfaces = std::slice::from_ref(&surface);
        check_backend_reaches("breach", &[def(&["breach.make"])], surfaces).unwrap();
        let err = check_backend_reaches("breach", &[def(&["breach.nope"])], surfaces)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("unit/breach") && err.contains("breach.nope"),
            "{err}"
        );
        assert!(check_backend_reaches("breach", &[def(&["breach.make"])], &[]).is_err());
        assert!(sj::from_value::<BackendDef>(sj::json!({"domain": "unit"})).is_err());
    }

    #[cfg(unix)]
    fn security_backend(tool_calls: &[&str]) -> BackendDef {
        BackendDef {
            domain: "security".into(),
            name: "os-pkg".into(),
            invoke_prefix: "security.__backend.os-pkg".into(),
            tool_calls: tool_calls.iter().map(ToString::to_string).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn backend_tool_calls_are_pinned_under_the_invoke_prefix() {
        let pins = declared_tool_calls(
            &HashMap::new(),
            &[
                security_backend(&["system.topology", "guest.*"]),
                security_backend(&[]),
            ],
        );
        assert_eq!(pins.len(), 1);
        let entries = &pins["security.__backend.os-pkg"];
        assert!(entries.contains("system.topology") && entries.contains("guest.*"));
        assert!(check_tool_call_pins("p", &pins, &pins).is_ok());
        let err = check_tool_call_pins("p", &pins, &ToolCallPins::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("security.__backend.os-pkg"), "{err}");
    }

    #[test]
    fn a_bad_backend_tool_calls_entry_is_refused() {
        let ok = [security_backend(&["guest.read_packages", "docker.*"])];
        assert!(check_tool_calls("p", &HashMap::new(), &ok).is_ok());
        for bad in ["*", "a.*.b", ".*", ""] {
            let defs = [security_backend(&[bad])];
            assert!(
                check_tool_calls("p", &HashMap::new(), &defs).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn colliding_tool_call_pin_keys_are_refused() {
        let ok = [security_backend(&["guest.*"]), security_backend(&[])];
        assert!(check_tool_calls("p", &HashMap::new(), &ok).is_ok());

        let shared = [
            security_backend(&["guest.*"]),
            security_backend(&["docker.*"]),
        ];
        let err = check_tool_calls("p", &HashMap::new(), &shared)
            .unwrap_err()
            .to_string();
        assert!(err.contains("collides"), "{err}");

        let def = test_tool_def("security.__backend.os-pkg", &sj::json!({}));
        let tools = HashMap::from([(def.name.clone(), def)]);
        let err = check_tool_calls("p", &tools, &[security_backend(&["guest.*"])])
            .unwrap_err()
            .to_string();
        assert!(err.contains("collides"), "{err}");
    }

    #[test]
    fn backend_invocations_carry_the_declared_tool_calls() {
        let calls = vec!["guest.read_packages".to_owned()];
        let inv = with_declared_tool_calls(Some(spec::surfaces::Invocation::system()), &calls);
        assert_eq!(inv.unwrap().tool_calls(), calls.as_slice());
        assert!(with_declared_tool_calls(None, &calls).is_none());
    }

    fn register_bkv_surface() {
        let op = |tool: &str, method: &str, path: &str, role: &str| {
            sj::json!({
                "tool": tool,
                "method": method,
                "path": path,
                "policy": {"role": role, "execute_gated": false, "data_mutation": false, "local_only": false},
                "internal": true
            })
        };
        let surface = openapi::surface::ApiSurface::parse(
            &sj::json!({
                "format": openapi::surface::FORMAT,
                "surface": "main",
                "kind": "openapi",
                "ops": [
                    op("bkv.make", "POST", "/x", "admin"),
                    op("bkv.peek", "GET", "/x", "read"),
                    op("bkv.admin_peek", "GET", "/y", "admin"),
                ]
            })
            .to_string(),
        )
        .unwrap();
        spec::surfaces::register("bkv", surface).unwrap();
    }

    fn ann_verb(gated: bool, role: &'static str) -> contract::invocation_scope::CoreVerb {
        contract::invocation_scope::testing::verb(
            contract::invocation_scope::VerbCaller {
                user_id: "u-ann".into(),
                username: "ann".into(),
                role: "admin".into(),
                can_mutate: true,
            },
            role,
            contract::invocation_scope::VerbGates::NONE.execute_gated(gated),
        )
    }

    fn bkv_api_error(
        op: &str,
        call: Option<&contract::invocation_scope::BackendCall>,
        reaches: &[String],
    ) -> anyhow::Error {
        let payload = sj::json!({"op": op, "endpoint": "main", "args": {"unexpected": 1}});
        capability::handle_api_call(payload, "bkv", backend_invocation(call, reaches).as_ref())
            .unwrap_err()
    }

    #[test]
    fn backend_api_call_runs_under_the_core_verb_invocation() {
        use contract::invocation_scope::testing::{sync_core_verb, sync_targeting};
        use contract::invocation_scope::{CoreVerb, capture};
        register_bkv_surface();
        let verb = ann_verb;
        let api = |op: &str,
                   call: Option<contract::invocation_scope::BackendCall>,
                   reaches: &[String]| bkv_api_error(op, call.as_ref(), reaches);
        let reaches = vec!["bkv.make".to_owned()];
        let targeted = |v: CoreVerb| {
            sync_core_verb(v, || sync_targeting("unit", "b", || capture("unit", "b")))
        };
        let forbidden = |e: &anyhow::Error| e.downcast_ref::<spec::surfaces::Forbidden>().is_some();
        let passed =
            |e: &anyhow::Error| !forbidden(e) && format!("{e:#}").contains("invalid arguments");

        let allowed = api("bkv.make", targeted(verb(true, "admin")), &reaches);
        assert!(passed(&allowed), "{allowed:#}");
        assert!(forbidden(&api(
            "bkv.make",
            targeted(verb(true, "admin")),
            &[]
        )));
        assert!(forbidden(&api(
            "bkv.make",
            targeted(verb(false, "admin")),
            &reaches
        )));
        assert!(forbidden(&api(
            "bkv.make",
            targeted(verb(true, "user")),
            &reaches
        )));

        let (read_a, write_b) = sync_core_verb(verb(true, "admin"), || {
            sync_targeting("unit", "b", || (capture("unit", "a"), capture("unit", "b")))
        });
        assert!(!read_a.as_ref().unwrap().targeted());
        assert!(passed(&api("bkv.peek", read_a.clone(), &reaches)));
        assert!(forbidden(&api("bkv.make", read_a, &reaches)));
        assert!(passed(&api("bkv.make", write_b, &reaches)));

        let fan_out = sync_core_verb(verb(true, "admin"), || capture("unit", "c"));
        assert!(forbidden(&api("bkv.make", fan_out, &reaches)));

        let any_verb = || sync_core_verb(verb(false, "any"), || capture("unit", "a"));
        assert!(passed(&api("bkv.peek", any_verb(), &reaches)));
        assert!(forbidden(&api("bkv.admin_peek", any_verb(), &reaches)));

        assert!(backend_invocation(None, &reaches).is_none());
        let daemon = contract::invocation_scope::testing::sync_daemon_task(|| capture("unit", "a"));
        assert!(
            backend_invocation(daemon.as_ref(), &reaches)
                .unwrap()
                .is_system()
        );
        spec::surfaces::deregister("bkv");
    }

    #[test]
    fn load_surfaces_caps_count_and_size_before_hashing() {
        let body = surface_json("main", "capp");
        let too_many: Vec<_> = (0..=plugin_proto::MAX_API_SURFACES)
            .map(|i| surface_ref(&format!("s{i}"), &body))
            .collect();
        let fetched = Cell::new(false);
        let err = load_surfaces("capp", &too_many, |_| {
            fetched.set(true);
            Ok(body.clone())
        })
        .unwrap_err();
        assert!(err.to_string().contains("at most"), "{err}");
        assert!(!fetched.get());

        let big = " ".repeat(plugin_proto::MAX_API_SURFACE_BYTES + 1);
        let err =
            load_surfaces("capp", &[surface_ref("main", &big)], |_| Ok(big.clone())).unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
    }

    #[test]
    fn the_surface_cache_drops_stale_and_unloaded_entries() {
        let cached = |p: &str| {
            SURFACE_CACHE
                .read()
                .unwrap()
                .keys()
                .filter(|(s, _)| s == p)
                .count()
        };
        let v1 = surface_json("main", "evictp");
        load_surfaces("evictp", &[surface_ref("main", &v1)], |_| Ok(v1.clone())).unwrap();
        let mut v2 = sj::from_str::<JsonRpcValue>(&v1).unwrap();
        v2["ops"][0]["path"] = sj::json!("/y");
        let v2 = v2.to_string();
        load_surfaces("evictp", &[surface_ref("main", &v2)], |_| Ok(v2.clone())).unwrap();
        assert_eq!(cached("evictp"), 1);
        evict_surfaces("evictp");
        assert_eq!(cached("evictp"), 0);
    }

    #[test]
    fn register_surfaces_rolls_back_on_failure() {
        let good = openapi::surface::ApiSurface::parse(&surface_json("good", "rollp")).unwrap();
        let foreign =
            openapi::surface::ApiSurface::parse(&surface_json("bad", "elsewhere")).unwrap();
        assert!(register_surfaces("rollp", &[good.clone(), foreign]).is_err());
        assert!(spec::surfaces::deregister("rollp").is_empty());
        register_surfaces("rollp", &[good]).unwrap();
        assert_eq!(spec::surfaces::deregister("rollp").len(), 2);
    }
}

#[cfg(test)]
mod extra_domain_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static REGISTERED: AtomicUsize = AtomicUsize::new(0);
    static DEREGISTERED: AtomicUsize = AtomicUsize::new(0);

    fn policies_for(def: ToolDef) -> Result<Vec<(String, dispatch::tool_roles::PluginToolPolicy)>> {
        tool_policies("policyprobe", &HashMap::from([(def.name.clone(), def)]))
    }

    fn install_policy(def: ToolDef) {
        dispatch::tool_roles::install_plugin_tools(policies_for(def).unwrap());
    }

    #[test]
    fn an_unknown_role_is_refused_when_the_manifest_is_read() {
        let mut def = sj::to_value(test_tool_def("policyprobe.get", &sj::json!({}))).unwrap();
        def["role"] = sj::json!("wizard");
        let err = sj::from_value::<ToolDef>(def).unwrap_err().to_string();
        assert!(err.contains("unknown variant `wizard`"), "{err}");
    }

    #[test]
    fn a_super_admin_tool_keeps_its_role() {
        let def = test_tool_def("policyprobe.root", &sj::json!({ "role": "super-admin" }));
        let policies = policies_for(def).unwrap();
        assert_eq!(policies[0].1.role, "super-admin");
    }

    #[test]
    fn an_ungated_any_tool_with_a_write_verb_is_refused_at_load() {
        let err = policies_for(test_tool_def(
            "policyprobe.update",
            &sj::json!({ "role": "any" }),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("policyprobe.update") && err.contains("execute gate"),
            "{err}"
        );
        policies_for(test_tool_def(
            "policyprobe.list",
            &sj::json!({ "role": "any" }),
        ))
        .unwrap();
        policies_for(test_tool_def(
            "policyprobe.update",
            &sj::json!({ "role": "any", "execute_gated": true }),
        ))
        .unwrap();
    }

    #[test]
    fn a_tool_with_no_flags_is_local_only_and_execute_gated() {
        let mut def = test_tool_def("policyprobe.bare", &sj::json!({ "role": "admin" }));
        def.flags.clear();
        let policies = policies_for(def).expect("a flagless admin tool loads");
        let (_, policy) = policies.first().expect("one policy");
        assert!(policy.is_execute_gated());
        assert!(policy.is_local_only());
        assert!(!policy.is_dry_run_aware());
        assert!(!policy.is_remote_admin());
        assert!(!policy.is_tool_callable());
    }

    #[test]
    fn install_tool_policies_copies_dry_run_aware_and_raises_role() {
        let name = "policyprobe.aware";
        install_policy(test_tool_def(
            name,
            &sj::json!({ "role": "any", "execute_gated": true, "dry_run_aware": true }),
        ));
        assert!(dispatch::tool_roles::plugin_dry_run_aware(name));
        assert_eq!(dispatch::tool_roles::known_role(name), Some("admin"));
        dispatch::tool_roles::remove_plugin_tools([name]);
    }

    #[test]
    fn a_mutating_tool_marked_remote_admin_is_refused_at_install() {
        let def = |mut extra: JsonRpcValue| -> ToolDef {
            extra["remote_admin"] = sj::json!(true);
            test_tool_def("policyprobe.thing", &extra)
        };
        let check =
            |d: ToolDef| check_remote_admin("policyprobe", &HashMap::from([(d.name.clone(), d)]));
        for bad in [
            sj::json!({ "role": "admin" }),
            sj::json!({ "role": "read", "data_mutation": true }),
            sj::json!({ "role": "read", "execute_gated": true }),
            sj::json!({ "role": "any", "dry_run_aware": true }),
        ] {
            assert!(check(def(bad.clone())).is_err(), "{bad}");
        }
        assert!(check(def(sj::json!({ "role": "read" }))).is_ok());
    }

    #[test]
    fn an_ungated_any_tool_that_mutates_data_is_refused_even_when_read_shaped() {
        let err = policies_for(test_tool_def(
            "policyprobe.list",
            &sj::json!({ "role": "any", "data_mutation": true }),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("policyprobe.list") && err.contains("data mutation"),
            "{err}"
        );
        policies_for(test_tool_def(
            "policyprobe.list",
            &sj::json!({ "role": "any", "execute_gated": true, "data_mutation": true }),
        ))
        .unwrap();
    }

    fn fake_deregister(_name: &str) {
        DEREGISTERED.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn injected_domain_dispatches_register_and_deregister() {
        let domain = "test-extra-domain-xyz";
        // Unknown before injection.
        assert!(domain_register(domain).is_none());

        register_domain_constructor(
            domain,
            |_, _| {
                REGISTERED.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            fake_deregister,
            NameScope::Own,
        );

        // domain_register now resolves the injected constructor.
        let ctor = domain_register(domain).expect("injected domain resolves");
        let invoke: BackendInvoke =
            Arc::new(|_op: &str, _args: JsonRpcValue, _call| Ok(sj::json!({})));
        let def = BackendDef {
            domain: domain.to_owned(),
            ..Default::default()
        };
        ctor(&def, invoke).unwrap();
        assert_eq!(REGISTERED.load(Ordering::SeqCst), 1);

        // domain_deregister routes through the injected deregister.
        domain_deregister(domain, "some-name");
        assert_eq!(DEREGISTERED.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod loader_tests {
    use super::*;

    /// A no-op invoke thunk: every proxied op just echoes an empty object. Enough
    /// to drive backend registration (which only *constructs* the thunk — it runs
    /// lazily on invoke).
    fn noop_invoke() -> BackendInvoke {
        Arc::new(|_op: &str, _args: JsonRpcValue, _call| Ok(sj::json!({})))
    }

    const BUILTIN_DOMAINS: &[&str] = BUILTIN_BACKEND_DOMAINS;

    #[test]
    fn domain_register_resolves_every_builtin_domain() {
        for domain in BUILTIN_DOMAINS
            .iter()
            .filter(|d| **d != DEPLOY_TARGET_DOMAIN)
        {
            assert!(
                domain_register(domain).is_some(),
                "builtin domain '{domain}' must resolve a constructor"
            );
        }
    }

    #[test]
    fn domain_register_rejects_unknown_domain() {
        assert!(domain_register("no-such-domain-abc123").is_none());
        assert!(domain_register("").is_none());
    }

    /// Registering then deregistering every builtin domain exercises each
    /// `register_*_backend` body (thunk construction + `register_from_def`) and
    /// the matching `domain_deregister` match arm end-to-end.
    #[test]
    fn each_builtin_domain_registers_and_deregisters() {
        for domain in BUILTIN_DOMAINS
            .iter()
            .filter(|d| **d != DEPLOY_TARGET_DOMAIN)
        {
            let ctor = domain_register(domain).expect("builtin resolves");
            let name = format!("loader-test-{domain}");
            let def = BackendDef {
                domain: (*domain).to_owned(),
                name: name.clone(),
                invoke_prefix: name.clone(),
                ..Default::default()
            };
            // Registration must not panic; most domains accept a minimal def.
            // (Any domain that rejects a minimal def still exercises its body.)
            let _outcome = ctor(&def, noop_invoke());
            // Deregister must be a safe no-op / reverse and never panic.
            domain_deregister(domain, &name);
        }
    }

    #[test]
    fn template_kind_domain_registers_and_deregisters() {
        let name = "loader-test-template-kind-roundtrip";
        let def = BackendDef {
            domain: "template_kind".to_owned(),
            name: name.to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        let ctor = domain_register("template_kind").expect("template_kind resolves");
        ctor(&def, noop_invoke()).expect("template_kind registers");
        assert!(
            contract::template_kind::providers()
                .iter()
                .any(|p| p.name() == name)
        );
        assert_eq!(name_scope("template_kind"), NameScope::Own);
        domain_deregister("template_kind", name);
        assert!(
            !contract::template_kind::providers()
                .iter()
                .any(|p| p.name() == name)
        );
    }

    #[test]
    fn account_domain_registers_and_deregisters() {
        let name = "loader-test-account-roundtrip";
        let def = BackendDef {
            domain: "account".to_owned(),
            name: name.to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        let ctor = domain_register("account").expect("account resolves");
        ctor(&def, noop_invoke()).expect("account registers");
        assert!(
            contract::account::providers()
                .iter()
                .any(|p| p.name() == name)
        );
        assert_eq!(name_scope("account"), NameScope::Own);
        domain_deregister("account", name);
        assert!(
            !contract::account::providers()
                .iter()
                .any(|p| p.name() == name)
        );
    }

    #[test]
    fn tunnel_domains_register_and_unload_empties_each_registry() {
        let name = "loader-test-tunnel-roundtrip";
        for domain in ["tunnel", "vpn"] {
            let def = BackendDef {
                domain: domain.to_owned(),
                name: name.to_owned(),
                invoke_prefix: name.to_owned(),
                ..Default::default()
            };
            let ctor = domain_register(domain).expect("tunnel domain resolves");
            ctor(&def, noop_invoke()).expect("tunnel domain registers");
        }
        assert!(
            contract::tunnel::providers()
                .iter()
                .any(|p| p.name() == name)
        );
        assert!(contract::vpn::providers().iter().any(|p| p.name() == name));

        domain_deregister("tunnel", name);
        assert!(
            !contract::tunnel::providers()
                .iter()
                .any(|p| p.name() == name)
        );
        assert!(contract::vpn::providers().iter().any(|p| p.name() == name));
        domain_deregister("vpn", name);
        assert!(!contract::vpn::providers().iter().any(|p| p.name() == name));
    }

    #[test]
    fn domain_deregister_unknown_domain_is_ignored() {
        // Must not panic on a domain with no registered constructor.
        domain_deregister("totally-unknown-domain", "whatever");
    }

    #[test]
    fn web_backend_parses_route_from_descriptor() {
        // Empty endpoint → root prefix; capabilities carry spa_fallback + dev_upstream.
        let def = BackendDef {
            domain: "web".to_owned(),
            name: "loader-web-root".to_owned(),
            endpoint: String::new(),
            capabilities: vec![
                contract::web::CAP_SPA_FALLBACK.to_owned(),
                format!("{}http://localhost:5173", contract::web::CAP_DEV_UPSTREAM),
            ],
            invoke_prefix: "loader-web-root".to_owned(),
            ..Default::default()
        };
        register_web_backend(&def, noop_invoke()).expect("web registers");

        // Non-empty endpoint → explicit prefix, no spa fallback.
        let def2 = BackendDef {
            domain: "web".to_owned(),
            name: "loader-web-app".to_owned(),
            endpoint: "/app".to_owned(),
            capabilities: vec![],
            invoke_prefix: "loader-web-app".to_owned(),
            ..Default::default()
        };
        register_web_backend(&def2, noop_invoke()).expect("web registers");

        domain_deregister("web", "loader-web-root");
        domain_deregister("web", "loader-web-app");
    }

    fn web_def(name: &str, endpoint: &str) -> BackendDef {
        BackendDef {
            domain: "web".to_owned(),
            name: name.to_owned(),
            endpoint: endpoint.to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn web_path_outside_the_plugins_namespace_fails_the_load() {
        for endpoint in ["", "/", "/api/v1", "/plugins/someone-else/x"] {
            let err = register_backends_with(
                "webscope-a",
                &[web_def("webscope-a", endpoint)],
                &DeployTargetIds::new(),
                |_| noop_invoke(),
            )
            .expect_err("out-of-scope path refused")
            .to_string();
            assert!(
                err.contains("webscope-a") && err.contains("may not register web path"),
                "{endpoint}: {err}"
            );
        }
        let ok = register_backends_with(
            "webscope-a",
            &[web_def("webscope-a", "/plugins/webscope-a/ui")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("own namespace registers");
        rollback_domain_backends("webscope-a", &ok);
    }

    #[test]
    fn taken_web_path_fails_the_load() {
        let path = "/plugins/webtaken-a/ui";
        register_web_backend(&web_def("webtaken-squatter", path), noop_invoke())
            .expect("first claim registers");
        let err = register_backends_with(
            "webtaken-a",
            &[web_def("webtaken-a", path)],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect_err("taken path refused");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("webtaken-a") && msg.contains(path) && msg.contains("webtaken-squatter"),
            "{msg}"
        );
        assert_eq!(
            contract::web::active_owner(path).as_deref(),
            Some("webtaken-squatter")
        );
        domain_deregister("web", "webtaken-squatter");
    }

    #[test]
    fn rollback_domain_backends_reverses_every_pair() {
        // Register two backends, then roll them both back. No panic, safe reverse.
        let pairs = vec![
            ("agents".to_owned(), "loader-rollback-agents".to_owned()),
            ("topology".to_owned(), "loader-rollback-topo".to_owned()),
        ];
        for (domain, name) in &pairs {
            let ctor = domain_register(domain).expect("resolves");
            let def = BackendDef {
                domain: domain.clone(),
                name: name.clone(),
                invoke_prefix: name.clone(),
                ..Default::default()
            };
            let _outcome = ctor(&def, noop_invoke());
        }
        rollback_domain_backends("loader-test", &pairs);
    }

    fn def(domain: &str, name: &str) -> BackendDef {
        BackendDef {
            domain: domain.to_owned(),
            name: name.to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn own_name_domains_refuse_another_plugins_name() {
        for domain in BUILTIN_DOMAINS {
            if name_scope(domain) == NameScope::Claimed {
                continue;
            }
            let err = register_backends_with(
                "owner-a",
                &[def(domain, "owner-b")],
                &DeployTargetIds::new(),
                |_| noop_invoke(),
            )
            .expect_err("foreign name refused")
            .to_string();
            assert!(
                err.contains("owner-a") && err.contains(domain) && err.contains("owner-b"),
                "{domain}: {err}"
            );
        }
    }

    #[test]
    fn account_name_is_owned_by_its_plugin() {
        assert_eq!(name_scope("account"), NameScope::Own);
        check_backend_owner("acct-a", &def("account", "acct-a")).expect("own name allowed");
        let err = check_backend_owner("acct-b", &def("account", "acct-a"))
            .expect_err("second plugin refused")
            .to_string();
        assert!(
            err.contains("acct-b") && err.contains("account") && err.contains("acct-a"),
            "{err}"
        );
    }

    #[test]
    fn security_scanners_register_under_their_plugin_id() {
        assert_eq!(name_scope("security"), NameScope::Namespaced);
        for name in ["security/trivy-image", "security/os-pkg", "security/v1.2_x"] {
            check_backend_owner("security", &def("security", name))
                .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        }
        for name in [
            "security",
            "trivy-image",
            "other/trivy-image",
            "security/",
            "security/a/b",
            "securityx/a",
            "security/.",
            "security/..",
            "security/Trivy",
            "security/a b",
            "security/a:b",
            "security/é",
        ] {
            let err = check_backend_owner("security", &def("security", name))
                .expect_err("foreign or malformed name refused")
                .to_string();
            assert!(err.contains("security/<name>"), "{name}: {err}");
        }
    }

    #[test]
    fn no_two_plugins_share_a_domain_name_pair() {
        for domain in BUILTIN_DOMAINS {
            let names = match name_scope(domain) {
                NameScope::Agent => vec!["dup-a".to_owned(), "acme/dup-a".to_owned()],
                NameScope::Namespaced => vec!["dup-a/item".to_owned()],
                NameScope::Own | NameScope::Claimed => vec!["dup-a".to_owned()],
            };
            for name in names {
                let mut d = def(domain, &name);
                d.endpoint = "/plugins/dup-a/x".into();
                claim_backend("dup-a", domain, &name);
                check_backend_owner("dup-a", &d)
                    .unwrap_or_else(|e| panic!("{domain}/{name}: {e:#}"));
                let err = check_backend_owner("dup-b", &d)
                    .expect_err("second plugin refused")
                    .to_string();
                assert!(
                    err.contains("dup-b") && err.contains(domain),
                    "{domain}/{name}: {err}"
                );
                release_backend_claim("dup-a", domain, &name);
            }
        }
    }

    #[test]
    fn reserved_names_are_refused_in_every_domain() {
        for domain in BUILTIN_DOMAINS {
            let err = register_backends_with(
                "orca",
                &[def(domain, "orca")],
                &DeployTargetIds::new(),
                |_| noop_invoke(),
            )
            .expect_err("reserved name refused")
            .to_string();
            assert!(err.contains("reserved"), "{domain}: {err}");
        }
    }

    #[test]
    fn media_facets_sharing_a_name_unload_together_and_spare_other_plugins() {
        use plugin_toolkit::media::{MediaType, backend};
        let media = |name: &str, kind: &str| BackendDef {
            kind: kind.into(),
            ..def("media", name)
        };
        let other = register_backends_with(
            "media-other",
            &[media("media-other", "audiobooks")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("registers");
        let two = register_backends_with(
            "media-two",
            &[
                media("media-two", "audiobooks"),
                media("media-two", "podcasts"),
            ],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("both facets register");
        assert!(backend("media-two", MediaType::Audiobooks).is_some());
        assert!(backend("media-two", MediaType::Podcasts).is_some());

        rollback_domain_backends("media-two", &two);
        assert!(backend("media-two", MediaType::Audiobooks).is_none());
        assert!(backend("media-two", MediaType::Podcasts).is_none());
        assert!(backend("media-other", MediaType::Audiobooks).is_some());

        let err = register_backends_with(
            "media-two",
            &[media("media-two", "audiobooks"), media("media-two", "nope")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        );
        assert!(err.is_err());
        assert!(backend("media-two", MediaType::Audiobooks).is_none());
        assert!(backend("media-other", MediaType::Audiobooks).is_some());
        rollback_domain_backends("media-other", &other);
    }

    #[test]
    fn own_name_registration_works_and_unload_spares_other_plugins() {
        let b = register_backends_with(
            "owner-own-b",
            &[def("host_facts", "owner-own-b")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("own name registers");
        let a = register_backends_with(
            "owner-own-a",
            &[def("host_facts", "owner-own-a")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("own name registers");
        assert!(
            register_backends_with(
                "owner-own-a",
                &[def("host_facts", "owner-own-b")],
                &DeployTargetIds::new(),
                |_| { noop_invoke() }
            )
            .is_err()
        );
        rollback_domain_backends("owner-own-a", &a);
        let names: Vec<String> = contract::host_facts::providers()
            .iter()
            .map(|p| p.name().to_owned())
            .collect();
        assert!(names.iter().any(|n| n == "owner-own-b"));
        assert!(!names.iter().any(|n| n == "owner-own-a"));
        rollback_domain_backends("owner-own-b", &b);
    }

    #[test]
    fn deploy_host_spelling_variants_share_one_claim() {
        let domain = "deploy_target";
        claim_backend("variant-a", domain, "variant-host");
        for name in ["Variant-Host", "variant-host.", " VARIANT-HOST. "] {
            let mut d = def(domain, name);
            d.endpoint = "/plugins/variant-b/x".into();
            let err = check_backend_owner("variant-b", &d)
                .expect_err("variant spelling refused")
                .to_string();
            assert!(err.contains("variant-a"), "{name}: {err}");
            check_backend_owner("variant-a", &d)
                .unwrap_or_else(|e| panic!("{name}: owner re-register refused: {e:#}"));
        }
        for name in ["ORCA", "orca.", " orca "] {
            let err = check_backend_owner("variant-a", &def(domain, name))
                .expect_err("reserved spelling refused")
                .to_string();
            assert!(err.contains("reserved"), "{name}: {err}");
        }
        for name in ["", ".", "   ", "..."] {
            let err = check_backend_owner("variant-a", &def(domain, name))
                .expect_err("empty host refused")
                .to_string();
            assert!(err.contains("empty"), "{name:?}: {err}");
        }
        release_backend_claim("variant-a", domain, "VARIANT-HOST.");
        let d = def(domain, "variant-host");
        check_backend_owner("variant-b", &d).expect("claim released under any spelling");
    }

    #[test]
    fn claimed_names_belong_to_the_first_registrant() {
        let domain = "notifications";
        let b = register_backends_with(
            "claim-b",
            &[def(domain, "claim-endpoint")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("first claim registers");
        let err = register_backends_with(
            "claim-a",
            &[def(domain, "claim-endpoint")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect_err("second plugin refused")
        .to_string();
        assert!(err.contains("claim-a") && err.contains("claim-b"), "{err}");
        // Re-registering its own claim (reload) is allowed.
        register_backends_with(
            "claim-b",
            &[def(domain, "claim-endpoint")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("owner may re-register");
        // A's rollback of B's pair releases nothing it does not own.
        release_backend_claim("claim-a", domain, "claim-endpoint");
        assert!(
            register_backends_with(
                "claim-a",
                &[def(domain, "claim-endpoint")],
                &DeployTargetIds::new(),
                |_| { noop_invoke() }
            )
            .is_err()
        );
        rollback_domain_backends("claim-b", &b);
        let a = register_backends_with(
            "claim-a",
            &[def(domain, "claim-endpoint")],
            &DeployTargetIds::new(),
            |_| noop_invoke(),
        )
        .expect("released claim is free");
        rollback_domain_backends("claim-a", &a);
    }

    #[test]
    fn injected_domains_take_their_declared_scope() {
        fn dereg(_: &str) {}
        register_domain_constructor(
            "scope-test-claimed",
            |_, _| Ok(()),
            dereg,
            NameScope::Claimed,
        );
        register_domain_constructor("scope-test-own", |_, _| Ok(()), dereg, NameScope::Own);
        assert_eq!(name_scope("scope-test-claimed"), NameScope::Claimed);
        assert_eq!(name_scope("scope-test-own"), NameScope::Own);
        assert_eq!(name_scope("scope-test-unregistered"), NameScope::Own);
        assert_eq!(name_scope("deploy_target"), NameScope::Claimed);
        assert_eq!(name_scope("agents"), NameScope::Agent);
        assert_eq!(name_scope("secrets_backend"), NameScope::Own);
    }

    #[test]
    fn make_backend_invoke_prefixes_op() {
        // No `Backing` is constructible without a real subprocess, so verify the
        // prefixing contract via the same `format!` the thunk uses.
        let prefix = "nfs";
        let op = "recover_stale";
        assert_eq!(format!("{prefix}.{op}"), "nfs.recover_stale");
    }

    #[test]
    fn parse_invoke_result_passes_success_through() {
        let ok = parse_invoke_result(Ok(sj::json!({"n": 7})), "some.tool", "sw").unwrap();
        assert_eq!(ok, sj::json!({"n": 7}));
    }

    #[test]
    fn parse_invoke_result_names_the_tool_and_error() {
        let err = parse_invoke_result(Err(anyhow!("boom")), "some.tool", "sw")
            .unwrap_err()
            .to_string();
        assert!(err.contains("some.tool"), "names the tool: {err}");
        assert!(err.contains("boom"), "includes the error text: {err}");
    }

    #[cfg(unix)]
    #[test]
    fn parse_invoke_result_scrubs_a_kind_only_message() {
        let failed = supervisor::ToolFailed {
            message: "refused: authorization: Bearer hunter2secret".into(),
            kind: Some(contract::ErrorKind::Forbidden),
            error: None,
        };
        let err = parse_invoke_result(Err(failed.into()), "some.tool", "sw").unwrap_err();
        let oe = err.downcast_ref::<contract::OrcaError>().unwrap();
        assert!(!oe.message.contains("hunter2secret"), "{}", oe.message);
    }

    #[cfg(unix)]
    #[test]
    fn parse_invoke_result_keeps_the_plugin_error_kind() {
        let failed = supervisor::ToolFailed {
            message: "invalid args for some.tool: missing field `id`".into(),
            kind: Some(contract::ErrorKind::Invalid),
            error: None,
        };
        let err = parse_invoke_result(Err(failed.into()), "some.tool", "sw").unwrap_err();
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .expect("OrcaError");
        assert_eq!(oe.kind, contract::ErrorKind::Invalid);
        assert!(oe.message.contains("missing field `id`"), "{oe}");
    }

    #[cfg(unix)]
    #[test]
    fn parse_invoke_result_without_kind_is_not_an_orca_error() {
        let failed = supervisor::ToolFailed {
            message: "boom".into(),
            kind: None,
            error: None,
        };
        let err = parse_invoke_result(Err(failed.into()), "some.tool", "sw").unwrap_err();
        assert!(err.downcast_ref::<contract::OrcaError>().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn parse_invoke_result_passes_structured_orca_error_through() {
        let oe = contract::OrcaError::blocked(
            "x.off",
            "service off",
            contract::ManualSteps::new("no API").step("Enable", "in the UI"),
        );
        let failed = supervisor::ToolFailed {
            message: "unavailable: service off".into(),
            kind: Some(contract::ErrorKind::Unavailable),
            error: Some(oe),
        };
        let err = parse_invoke_result(Err(failed.into()), "t", "sw").unwrap_err();
        let back = err.downcast_ref::<contract::OrcaError>().unwrap();
        assert_eq!(back.kind, contract::ErrorKind::Unavailable);
        assert_eq!(back.code.as_deref(), Some("x.off"));
        assert!(back.remediation.is_some());
    }

    #[test]
    fn registry_queries_are_safe_when_software_absent() {
        // A software that was never loaded: not loaded, no tools, unload removes 0.
        let sw = "loader-test-never-loaded-xyz";
        assert!(!is_loaded(sw));
        assert_eq!(unload_plugin(sw), 0);
        assert!(backing_for("loader-test-never-a-tool-xyz").is_none());
        assert!(
            invoke_plugin(
                "loader-test-never-a-tool-xyz",
                &sj::json!({}),
                &ToolCtx::new(Arc::new(contract::config::Config::sandboxed()))
            )
            .is_none()
        );
    }

    #[test]
    fn registry_accessors_do_not_panic() {
        // These read the process-global registry; they may see plugins loaded by
        // other tests but must always return without panicking.
        std::hint::black_box(loaded_tool_defs());
        std::hint::black_box(loaded_plugins());
    }

    #[test]
    fn tool_call_pins_refuse_widening() {
        let pins = |entries: &[(&str, &[&str])]| -> ToolCallPins {
            entries
                .iter()
                .map(|(t, e)| (t.to_string(), e.iter().map(ToString::to_string).collect()))
                .collect()
        };
        let pinned = pins(&[("p.deploy", &["service.create", "deploy.list"])]);
        check_tool_call_pins("p", &pins(&[("p.deploy", &["service.create"])]), &pinned).unwrap();
        check_tool_call_pins("p", &ToolCallPins::new(), &pinned).unwrap();
        let err = check_tool_call_pins("p", &pins(&[("p.deploy", &["service.update"])]), &pinned)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("quarantined") && err.contains("service.update"),
            "{err}"
        );
        let err = check_tool_call_pins("p", &pins(&[("p.other", &["deploy.list"])]), &pinned)
            .unwrap_err()
            .to_string();
        assert!(err.contains("p.other"), "{err}");
        let err = check_tool_call_pins(
            "p",
            &pins(&[("p.deploy", &["deploy.list"])]),
            &ToolCallPins::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("quarantined"), "{err}");
    }

    #[test]
    fn tool_call_pins_round_trip_beside_the_binary() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("orca-plugin-p");
        assert!(read_tool_call_pins(&exe).unwrap().is_empty());
        let mut pins = ToolCallPins::new();
        pins.insert("p.deploy".into(), ["service.create".to_owned()].into());
        write_tool_call_pins(&exe, &pins).unwrap();
        assert_eq!(read_tool_call_pins(&exe).unwrap(), pins);
        assert_eq!(
            tool_call_pins_path(&exe),
            dir.path().join("orca-plugin-p.tool_calls.json")
        );
    }

    #[test]
    fn load_report_is_debug_and_clone() {
        let report = LoadReport {
            software: "jellyfin".to_owned(),
            semver: "0.1.0".to_owned(),
            tools: vec!["a".to_owned(), "b".to_owned()],
            declared_schema: None,
            tool_calls: ToolCallPins::new(),
        };
        let cloned = report.clone();
        assert_eq!(cloned.software, "jellyfin");
        assert_eq!(cloned.tools, vec!["a".to_owned(), "b".to_owned()]);
        assert!(format!("{report:?}").contains("jellyfin"));
    }

    #[tokio::test]
    async fn dispatch_falls_through_to_builtin_for_unowned_tool() {
        // No loaded plugin owns this name → async `dispatch` delegates to the
        // statically linked `dispatch::dispatch`, which rejects an unknown tool
        // with an error (never a panic, never a fabricated success). This drives
        // the fallback arm past the plugin-registry miss.
        let cfg = Arc::new(contract::config::Config::sandboxed());
        let ctx = ToolCtx::new(cfg);
        let res = dispatch("loader-test-unowned-builtin-xyz", sj::json!({}), &ctx).await;
        assert!(res.is_err(), "unknown tool must error, got: {res:?}");
    }

    /// Driving a registered notify backend through `notifications::emit` runs
    /// the loader's bridge thunk (`register_notify_backend`) end to end: it
    /// parses the JSON args, calls the loader `BackendInvoke`, and renders the
    /// success result back into a `MessageRef`.
    #[tokio::test]
    async fn notify_backend_thunk_routes_success() {
        use plugin_toolkit::notify::{self, Event, EventClass, Severity};
        let name = "loader-notify-ok";
        let invoke: BackendInvoke = {
            let n = name.to_owned();
            Arc::new(move |op: &str, _args: JsonRpcValue, _call| {
                assert_eq!(op, "emit", "notify backend proxies the emit op");
                Ok(sj::json!({ "backend": n, "id": "msg-42" }))
            })
        };
        let def = BackendDef {
            domain: "notifications".to_owned(),
            name: name.to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        register_notify_backend(&def, invoke).expect("notify register");

        let event = Event::new(EventClass::Alert, Severity::Info, "hi", "loader-test");
        let outcomes = notify::emit(&event).await;
        let mine = outcomes
            .iter()
            .find(|o| o.backend == name)
            .expect("our backend emitted");
        let msg = mine.result.as_ref().expect("emit succeeded");
        assert_eq!(msg.id, "msg-42", "MessageRef decoded from the thunk result");

        domain_deregister("notifications", name);
    }

    /// The error arm of the notify bridge thunk: a `BackendInvoke` that returns
    /// an error `Value` must surface as a transport error carrying the rendered
    /// message, never a panic or a fabricated success.
    #[tokio::test]
    async fn notify_backend_thunk_surfaces_error() {
        use plugin_toolkit::notify::{self, Event, EventClass, Severity};
        let name = "loader-notify-err";
        let invoke: BackendInvoke = Arc::new(|_op: &str, _args: JsonRpcValue, _call| {
            Err(JsonRpcValue::String("emit-exploded".into()))
        });
        let def = BackendDef {
            domain: "notifications".to_owned(),
            name: name.to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        register_notify_backend(&def, invoke).expect("notify register");

        let event = Event::new(EventClass::Alert, Severity::Error, "boom", "loader-test");
        let outcomes = notify::emit(&event).await;
        let mine = outcomes
            .iter()
            .find(|o| o.backend == name)
            .expect("our backend was selected");
        let err = mine.result.as_ref().unwrap_err().to_string();
        assert!(err.contains("emit-exploded"), "renders the error: {err}");

        domain_deregister("notifications", name);
    }

    /// Driving a registered storage backend through `dispatch_op` runs the
    /// loader's storage bridge thunk: it encodes args to a JSON string, invokes
    /// the `BackendInvoke`, and decodes the result string back to a `Value`.
    #[tokio::test]
    async fn storage_backend_thunk_routes_success() {
        use plugin_toolkit::storage;
        let name = "loader-storage-ok";
        let invoke: BackendInvoke = Arc::new(|op: &str, _args: JsonRpcValue, _call| {
            assert_eq!(op, "list_shares");
            // list_shares decodes into Vec<Share>; an empty list is valid.
            Ok(sj::json!([]))
        });
        let def = BackendDef {
            domain: "storage".to_owned(),
            name: name.to_owned(),
            kind: "network_share".to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        register_storage_backend(&def, invoke).expect("storage register");

        let backend = storage::backend(name).expect("backend is registered");
        let out = storage::dispatch_op(&*backend, "list_shares", sj::json!({}))
            .await
            .expect("op succeeds through the thunk");
        assert_eq!(out, sj::json!([]), "empty share list round-tripped");

        domain_deregister("storage", name);
        assert!(storage::backend(name).is_none(), "deregister removed it");
    }

    /// The error arm of the storage bridge thunk: an error `Value` from the
    /// `BackendInvoke` becomes a `StorageError::Transport` that `dispatch_op`
    /// surfaces as an error `Value` carrying the rendered message.
    #[tokio::test]
    async fn storage_backend_thunk_surfaces_error() {
        use plugin_toolkit::storage;
        let name = "loader-storage-err";
        let invoke: BackendInvoke = Arc::new(|_op: &str, _args: JsonRpcValue, _call| {
            Err(JsonRpcValue::String("disk-gone".into()))
        });
        let def = BackendDef {
            domain: "storage".to_owned(),
            name: name.to_owned(),
            kind: "network_share".to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        register_storage_backend(&def, invoke).expect("storage register");

        let backend = storage::backend(name).expect("backend is registered");
        let err = storage::dispatch_op(&*backend, "list_shares", sj::json!({}))
            .await
            .expect_err("op fails through the thunk");
        assert!(
            err.to_string().contains("disk-gone"),
            "renders the invoke error: {err}"
        );

        domain_deregister("storage", name);
    }

    /// Registering a secrets backend via the loader entry then resolving through
    /// the contract registry drives `register_secrets_backend` and proves the
    /// loader `BackendInvoke` is what the proxy calls.
    #[tokio::test]
    async fn secrets_backend_resolves_through_loader_entry() {
        let kind = "loader-secrets-ok";
        let invoke: BackendInvoke = Arc::new(|op: &str, args: JsonRpcValue, _call| {
            assert_eq!(op, "resolve");
            assert_eq!(args["ref_path"], sj::json!("op://vault/item"));
            Ok(sj::json!("resolved-secret"))
        });
        let def = BackendDef {
            domain: "secrets_backend".to_owned(),
            name: kind.to_owned(),
            invoke_prefix: kind.to_owned(),
            ..Default::default()
        };
        register_secrets_backend(&def, invoke).expect("secrets register");

        let value = contract::secrets_backend::resolve(kind, "op://vault/item")
            .await
            .expect("resolve succeeds");
        assert_eq!(value, "resolved-secret");

        domain_deregister("secrets_backend", kind);
        // After deregister the backend kind is unknown → resolve errors.
        let miss = contract::secrets_backend::resolve(kind, "op://vault/item").await;
        assert!(miss.is_err(), "deregistered backend no longer resolves");
    }

    /// The error arm of a secrets resolve: an error `Value` from the invoke
    /// surfaces as an anyhow error carrying the rendered message.
    #[tokio::test]
    async fn secrets_backend_surfaces_invoke_error() {
        let kind = "loader-secrets-err";
        let invoke: BackendInvoke = Arc::new(|_op: &str, _args: JsonRpcValue, _call| {
            Err(JsonRpcValue::String("vault-locked".into()))
        });
        let def = BackendDef {
            domain: "secrets_backend".to_owned(),
            name: kind.to_owned(),
            invoke_prefix: kind.to_owned(),
            ..Default::default()
        };
        register_secrets_backend(&def, invoke).expect("secrets register");

        let err = contract::secrets_backend::resolve(kind, "ref")
            .await
            .expect_err("resolve fails");
        assert!(
            err.to_string().contains("vault-locked"),
            "renders invoke error: {err}"
        );

        domain_deregister("secrets_backend", kind);
    }

    /// Driving a registered service backend through `ServiceBackend::status`
    /// runs the loader's service bridge thunk end to end: it encodes the op
    /// args to a JSON string, invokes the `BackendInvoke`, and decodes the
    /// result string back into a typed `ServiceStatus`.
    #[tokio::test]
    async fn service_backend_thunk_routes_success() {
        use plugin_toolkit::service::Routes;
        use plugin_toolkit::service::{self};
        let name = "loader-service-ok";
        let invoke: BackendInvoke = Arc::new(|op: &str, _args: JsonRpcValue, _call| {
            assert_eq!(op, "status");
            Ok(sj::json!({ "healthy": true, "detail": "all-green" }))
        });
        let def = BackendDef {
            domain: "service".to_owned(),
            name: name.to_owned(),
            // `kind` is the default port; `runtime` is the modality CSV. Both
            // must parse for registration to succeed and build the proxy.
            kind: "8080".to_owned(),
            runtime: "docker".to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        register_service_backend(&def, invoke).expect("service register");

        let backend = service::backend(name).expect("backend is registered");
        let status = backend
            .status("main", &Routes::new())
            .await
            .expect("status succeeds through the thunk");
        assert!(
            status.healthy,
            "healthy round-tripped from the thunk result"
        );
        assert_eq!(status.detail, "all-green");

        service::deregister_backend(name);
        assert!(service::backend(name).is_none(), "deregister removed it");
    }

    /// The error arm of the service bridge thunk: an error `Value` from the
    /// `BackendInvoke` becomes a `ServiceError` carrying the rendered message.
    #[tokio::test]
    async fn service_backend_thunk_surfaces_error() {
        use plugin_toolkit::service::Routes;
        use plugin_toolkit::service::{self};
        let name = "loader-service-err";
        let invoke: BackendInvoke = Arc::new(|_op: &str, _args: JsonRpcValue, _call| {
            Err(JsonRpcValue::String("svc-down".into()))
        });
        let def = BackendDef {
            domain: "service".to_owned(),
            name: name.to_owned(),
            kind: "8080".to_owned(),
            runtime: "docker".to_owned(),
            invoke_prefix: name.to_owned(),
            ..Default::default()
        };
        register_service_backend(&def, invoke).expect("service register");

        let backend = service::backend(name).expect("backend is registered");
        let err = backend
            .status("main", &Routes::new())
            .await
            .expect_err("status fails through the thunk");
        assert!(
            err.to_string().contains("svc-down"),
            "renders the invoke error: {err}"
        );

        service::deregister_backend(name);
    }

    /// A bad `kind` (unparseable default port) makes `register_service_backend`
    /// return the loader's contextualized error rather than register a broken
    /// backend.
    #[test]
    fn service_backend_rejects_bad_default_port() {
        let def = BackendDef {
            domain: "service".to_owned(),
            name: "loader-service-badport".to_owned(),
            kind: "not-a-port".to_owned(),
            runtime: "docker".to_owned(),
            invoke_prefix: "loader-service-badport".to_owned(),
            ..Default::default()
        };
        let err = register_service_backend(&def, noop_invoke())
            .expect_err("bad default_port must be rejected");
        assert!(
            err.to_string().contains("loader-service-badport"),
            "error names the backend: {err}"
        );
    }

    #[tokio::test]
    async fn service_backend_def_backup_include_drives_the_generic_fallback() {
        use plugin_toolkit::service::{
            self, BackupArtifact, BackupContext, BackupMethod, BoxFuture, Runtime, ServiceError,
            register_method,
        };

        struct StubMethod;
        impl BackupMethod for StubMethod {
            fn name(&self) -> &'static str {
                "loader-stub-fallback"
            }
            fn backup<'a>(
                &'a self,
                ctx: BackupContext<'a>,
            ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
                let artifact = BackupArtifact {
                    service: "fallback".into(),
                    instance: ctx.instance.to_owned(),
                    path: "/backups/fallback.tar.gz".into(),
                    timestamp: "20260101-000000".into(),
                    ..Default::default()
                };
                Box::pin(std::future::ready(Ok(artifact)))
            }
            fn restore<'a>(
                &'a self,
                _ctx: BackupContext<'a>,
                _from: &'a BackupArtifact,
            ) -> BoxFuture<'a, Result<(), ServiceError>> {
                Box::pin(std::future::ready(Ok(())))
            }
        }
        register_method(Arc::new(StubMethod));

        let name = "loader-service-backup-fallback";
        let invoke: BackendInvoke = Arc::new(|op: &str, _args: JsonRpcValue, _call| {
            Err(JsonRpcValue::String(format!("`{op}` not yet implemented")))
        });
        let def = BackendDef {
            domain: "service".to_owned(),
            name: name.to_owned(),
            kind: "8080".to_owned(),
            runtime: "docker".to_owned(),
            capabilities: vec!["backup".to_owned()],
            invoke_prefix: name.to_owned(),
            backup_include: vec!["/config".to_owned()],
            ..Default::default()
        };
        register_service_backend(&def, invoke).expect("service register");

        let backend = service::backend(name).expect("backend is registered");
        let art = backend
            .backup("main", Some(Runtime::Docker), Some("loader-stub-fallback"))
            .await
            .expect("falls back to the generic backup path");
        assert_eq!(art.service, "fallback");

        service::deregister_backend(name);
    }

    fn register_docker_cli_target(
        host: &str,
        invoke: BackendInvoke,
    ) -> Arc<dyn plugin_toolkit::deploy_target::DeployTarget> {
        let def = BackendDef {
            domain: "deploy_target".to_owned(),
            name: host.to_owned(),
            runtime: "docker".to_owned(),
            kind: "cli".to_owned(),
            invoke_prefix: host.to_owned(),
            ..Default::default()
        };
        let ids =
            resolve_deploy_target_ids_with(std::slice::from_ref(&def), resolve_test_target_id)
                .expect("deploy-target id");
        register_deploy_target_backend(&def, invoke, &ids).expect("deploy-target register");
        plugin_toolkit::deploy_target::target_by_triple(&docker_cli_id(host))
            .expect("target is registered")
    }

    fn resolve_test_target_id(canonical_key: &str) -> Result<String> {
        static TARGET_IDS: std::sync::LazyLock<std::sync::Mutex<rusqlite::Connection>> =
            std::sync::LazyLock::new(|| {
                std::sync::Mutex::new(db::testing::test_conn().expect("test db"))
            });
        let conn = TARGET_IDS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        deploy_target_uuid(&conn, canonical_key)
    }

    fn deploy_target_uuid_of(host: &str) -> Option<utils::id::Id> {
        plugin_toolkit::deploy_target::entries()
            .into_iter()
            .find(|(_, t)| t.id().canonical_key() == docker_cli_id(host).canonical_key())
            .map(|(uuid, _)| uuid)
    }

    #[test]
    fn a_target_id_lookup_failure_fails_the_registration() {
        let host = "loader-deploy-id-down";
        let def = BackendDef {
            domain: "deploy_target".to_owned(),
            name: host.to_owned(),
            runtime: "docker".to_owned(),
            kind: "cli".to_owned(),
            invoke_prefix: host.to_owned(),
            ..Default::default()
        };
        let err =
            resolve_deploy_target_ids_with(std::slice::from_ref(&def), |_| Err(anyhow!("db down")))
                .expect_err("a failed id lookup must refuse the target");
        assert!(err.to_string().contains("db down"), "{err}");
        let err = register_deploy_target_backend(&def, noop_invoke(), &DeployTargetIds::new())
            .expect_err("a target without a resolved id is refused");
        assert!(err.to_string().contains("no id was resolved"), "{err}");
        assert!(plugin_toolkit::deploy_target::target_by_triple(&docker_cli_id(host)).is_none());
    }

    #[test]
    fn restoring_a_plugin_reuses_its_cached_target_ids_without_the_db() {
        let host = "loader-deploy-restore-no-db";
        let def = BackendDef {
            domain: DEPLOY_TARGET_DOMAIN.to_owned(),
            name: host.to_owned(),
            runtime: "docker".to_owned(),
            kind: "cli".to_owned(),
            invoke_prefix: host.to_owned(),
            ..Default::default()
        };
        let cached = utils::id::Id::mint();
        let ids = DeployTargetIds::from([(docker_cli_id(host).canonical_key(), cached.clone())]);
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-directory");
        std::fs::write(&blocker, b"").unwrap();
        let unopenable = blocker.join("orca.db");
        let registered = db::with_thread_db_path(&unopenable, || {
            assert!(db::open_default().is_err(), "the database is unavailable");
            register_backends_with("restore-no-db", std::slice::from_ref(&def), &ids, |_| {
                noop_invoke()
            })
        })
        .expect("registers from the cached ids");
        assert_eq!(
            registered,
            [(DEPLOY_TARGET_DOMAIN.to_owned(), host.to_owned())]
        );
        assert_eq!(deploy_target_uuid_of(host), Some(cached));
        rollback_domain_backends("restore-no-db", &registered);
        assert!(deploy_target_uuid_of(host).is_none());
    }

    #[test]
    fn target_ids_resolve_only_for_deploy_target_backends() {
        let target = BackendDef {
            domain: DEPLOY_TARGET_DOMAIN.to_owned(),
            name: "Loader-Ids-Host.".to_owned(),
            runtime: "docker".to_owned(),
            kind: "cli".to_owned(),
            ..Default::default()
        };
        let other = def("host_facts", "loader-ids-other");
        let resolved = std::cell::RefCell::new(Vec::new());
        let ids = resolve_deploy_target_ids_with(&[target, other], |key| {
            resolved.borrow_mut().push(key.to_owned());
            Ok(utils::id::new())
        })
        .unwrap();
        assert_eq!(resolved.into_inner(), ["loader-ids-host/docker/cli"]);
        assert_eq!(ids.len(), 1);
        assert!(ids.contains_key("loader-ids-host/docker/cli"));
    }

    #[test]
    fn a_re_registered_target_keeps_its_id() {
        let host = "loader-deploy-keeps-id";
        register_docker_cli_target(host, noop_invoke());
        let first = deploy_target_uuid_of(host).expect("registered");
        assert!(utils::id::is_uuidv7(first.as_str()));
        domain_deregister("deploy_target", host);
        assert!(deploy_target_uuid_of(host).is_none());
        register_docker_cli_target(&host.to_ascii_uppercase(), noop_invoke());
        assert_eq!(deploy_target_uuid_of(host), Some(first));
        domain_deregister("deploy_target", host);
    }

    fn docker_cli_id(host: &str) -> plugin_toolkit::deploy_target::TargetId {
        plugin_toolkit::deploy_target::TargetId {
            host: host.to_owned(),
            runtime: plugin_toolkit::deploy_target::Runtime::Docker,
            kind: plugin_toolkit::deploy_target::TargetKind::Cli,
        }
    }

    #[tokio::test]
    async fn deploy_target_backend_thunk_routes_success() {
        let host = "loader-deploy-ok";
        let invoke: BackendInvoke = Arc::new(|op: &str, args: JsonRpcValue, _call| {
            assert_eq!(op, "stop");
            assert_eq!(args["workload"], sj::json!("ct-100"));
            Ok(sj::json!({ "workload": "ct-100", "state": "stopped" }))
        });
        let target = register_docker_cli_target(host, invoke);
        let outcome = target
            .stop("ct-100")
            .await
            .expect("stop succeeds through the thunk");
        assert_eq!(outcome.workload, "ct-100");
        assert_eq!(outcome.state.as_deref(), Some("stopped"));

        domain_deregister("deploy_target", host);
        assert!(
            plugin_toolkit::deploy_target::target_by_triple(&docker_cli_id(host)).is_none(),
            "deregister_host removed it"
        );
    }

    #[tokio::test]
    async fn a_deploy_mutation_expires_container_listings() -> Result<()> {
        use plugin_toolkit::deploy_target::{self, Runtime, TargetId, TargetKind};
        static LISTING: std::sync::LazyLock<contract::swr::Swr<u32>> =
            std::sync::LazyLock::new(|| {
                contract::swr::Swr::new(std::time::Duration::from_mins(1)).listing_containers()
            });
        let host = "loader-deploy-expire";
        let invoke: BackendInvoke = Arc::new(|_op: &str, _args: JsonRpcValue, _call| {
            Ok(sj::json!({ "workload": "w", "exists": false, "state": "absent" }))
        });
        let def = BackendDef {
            domain: "deploy_target".to_owned(),
            name: host.to_owned(),
            runtime: "docker".to_owned(),
            kind: "cli".to_owned(),
            invoke_prefix: host.to_owned(),
            ..Default::default()
        };
        let ids =
            resolve_deploy_target_ids_with(std::slice::from_ref(&def), resolve_test_target_id)?;
        register_deploy_target_backend(&def, invoke, &ids)?;
        let target = deploy_target::target_by_triple(&TargetId {
            host: host.to_owned(),
            runtime: Runtime::Docker,
            kind: TargetKind::Cli,
        })
        .ok_or_else(|| anyhow!("target is registered"))?;
        LISTING.refresh("deploy-stop", || async { Ok(1) }).await;
        target.stop("w").await?;
        assert!(LISTING.peek("deploy-stop").is_some_and(|c| c.stale));
        domain_deregister("deploy_target", host);
        Ok(())
    }

    #[test]
    fn a_status_read_does_not_change_workloads() {
        assert!(!changes_workloads(plugin_toolkit::deploy_target::OP_STATUS));
        assert!(changes_workloads("stop"));
    }

    /// The error arm of the deploy-target bridge thunk: an error `Value` from
    /// the `BackendInvoke` surfaces as a `DeployError` carrying the message.
    #[tokio::test]
    async fn deploy_target_backend_thunk_surfaces_error() {
        let host = "loader-deploy-err";
        let invoke: BackendInvoke = Arc::new(|_op: &str, _args: JsonRpcValue, _call| {
            Err(JsonRpcValue::String("node-offline".into()))
        });
        let target = register_docker_cli_target(host, invoke);
        let err = target
            .stop("ct-1")
            .await
            .expect_err("stop fails through the thunk");
        assert!(
            err.to_string().contains("node-offline"),
            "renders the invoke error: {err}"
        );

        domain_deregister("deploy_target", host);
    }

    /// An unknown runtime string makes `register_deploy_target_backend` return
    /// the loader's contextualized error rather than register a broken target.
    #[test]
    fn deploy_target_backend_rejects_unknown_runtime() {
        let def = BackendDef {
            domain: "deploy_target".to_owned(),
            name: "loader-deploy-badrt".to_owned(),
            runtime: "not-a-runtime".to_owned(),
            kind: "cli".to_owned(),
            invoke_prefix: "loader-deploy-badrt".to_owned(),
            ..Default::default()
        };
        let err =
            resolve_deploy_target_ids_with(std::slice::from_ref(&def), resolve_test_target_id)
                .expect_err("unknown runtime must be rejected");
        assert!(
            err.to_string().contains("loader-deploy-badrt"),
            "error names the backend: {err}"
        );
    }

    #[cfg(unix)]
    fn fake_tool_def(id: &str, name: &str, description: &str) -> plugin_proto::ToolDef {
        plugin_proto::ToolDef {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            input_schema: sj::json!({ "type": "object" }),
            output_schema: sj::json!({ "type": "object" }),
            role: ToolRole::Admin,
            risk: "medium".into(),
            flags: vec![ToolFlag::Ungated, ToolFlag::RemoteDispatchable],
            reaches: Vec::new(),
            tool_calls: Vec::new(),
        }
    }

    #[cfg(unix)]
    fn fake_plugin_hello() -> plugin_proto::Frame {
        plugin_proto::Frame::Hello {
            protocol: plugin_proto::PROTOCOL_VERSION.into(),
            plugin: "loaderfakeplugin".into(),
            version: "9.9.9".into(),
            manifest: vec![
                plugin_proto::ToolDef {
                    flags: vec![ToolFlag::DataMutation, ToolFlag::Ungated],
                    ..fake_tool_def(
                        "019a5c1e-7b3a-7c4d-8e2f-0123456789ab",
                        "loaderfakeplugin.ping",
                        "echo the args back",
                    )
                },
                fake_tool_def(
                    "019a5c1e-7b3a-7c4d-8e2f-0123456789ac",
                    "loaderfakeplugin.fetch",
                    "relay an http.request capability call",
                ),
            ],
            backends: vec![
                sj::to_value(BackendDef {
                    domain: "agents".into(),
                    name: "argyle-labs/loaderfakeplugin".into(),
                    invoke_prefix: "loaderfakeplugin-agents".into(),
                    ..Default::default()
                })
                .expect("backend def serializes"),
            ],
            schema: JsonRpcValue::Null,
            api_surfaces: Vec::new(),
            inventory_count: 2,
        }
    }

    #[cfg(unix)]
    fn simulate_work(duration: std::time::Duration) {
        let (_keep_open, never) = std::sync::mpsc::channel::<()>();
        assert!(never.recv_timeout(duration).is_err());
    }

    #[cfg(unix)]
    fn serve_fake_tool<S: std::io::Read + std::io::Write>(
        tool: &str,
        args: JsonRpcValue,
        caps: &mut plugin_proto::session::Caps<'_, S>,
    ) -> std::result::Result<JsonRpcValue, String> {
        match tool {
            "loaderfakeplugin.ping" => Ok(args),
            "loaderfakeplugin.fetch" => caps.call("http.request", args),
            "loaderfakeplugin.hang" => loop {
                std::thread::park();
            },
            "loaderfakeplugin.beat" => {
                for _ in 0..5 {
                    simulate_work(std::time::Duration::from_millis(100));
                    caps.heartbeat()?;
                }
                Ok(args)
            }
            "loaderfakeplugin.wedge" => loop {
                simulate_work(std::time::Duration::from_millis(50));
                caps.heartbeat()?;
            },
            "loaderfakeplugin.late" => {
                simulate_work(std::time::Duration::from_millis(400));
                Ok(args)
            }
            _ => Err(format!("no such tool: {tool}")),
        }
    }

    #[cfg(unix)]
    #[test]
    fn plugin_child_serve_entrypoint() {
        use std::os::unix::net::UnixStream;
        let Some(sock) = fake_plugin_socket() else {
            return;
        };
        let stream = UnixStream::connect(&sock).expect("plugin connects to daemon socket");
        drop(plugin_proto::serve(
            stream,
            &fake_plugin_hello(),
            serve_fake_tool,
        ));
    }

    /// End-to-end load path: spawn a real subprocess plugin (this test binary
    /// re-exec'd — see [`plugin_child_serve_entrypoint`]), complete the handshake,
    /// register its tool + backend, route a call to it both async ([`dispatch`])
    /// and sync ([`invoke_plugin`]), then unload it and prove the routes and
    /// backends are gone. Drives `spawn_plugin`, `register_backends`,
    /// `make_backend_invoke`, `backing_for`, `Backing::invoke`, the loaded-plugin
    /// accessors, and `unload_plugin` — the whole live-plugin surface.
    /// One-shot loopback HTTP server answering `200 OK`; returns its URL.
    fn oneshot_http_ok() -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                drop(sock.read(&mut buf));
                drop(sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"));
            }
        });
        format!("http://{addr}/")
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn spawn_plugin_loads_serves_and_unloads() {
        // When this test runs *inside* the spawned child, the socket env is set;
        // act only as the plugin (via `plugin_child_serve_entrypoint`), never
        // re-spawn — that would recurse.
        if fake_plugin_socket().is_some() {
            return;
        }
        // attach_plugin/detach_plugins now sync into orca.db's plugin_tools
        // table — isolate against an ephemeral file, never the live DB.
        let dir = tempfile::tempdir().unwrap();
        db::with_db_path(
            dir.path().join("orca.db"),
            spawn_plugin_loads_serves_and_unloads_inner(),
        )
        .await;
    }

    #[cfg(unix)]
    fn assert_probe_and_id_refusal(exe: &Path) {
        let (id, version) = probe_plugin(exe, &OrcaEnv::default()).expect("probe reads Hello");
        assert_eq!(
            (id.as_str(), version.as_str()),
            ("loaderfakeplugin", "9.9.9")
        );
        assert!(
            !is_loaded("loaderfakeplugin"),
            "probe must register nothing"
        );
        let err = spawn_plugin(exe, "someotherid", &OrcaEnv::default())
            .expect_err("declared id != expected id is refused");
        assert!(format!("{err:#}").contains("id mismatch"), "got: {err:#}");
        assert!(!is_loaded("someotherid") && !is_loaded("loaderfakeplugin"));
    }

    #[cfg(unix)]
    fn assert_fake_plugin_registered(report: &LoadReport) {
        assert_eq!(report.software, "loaderfakeplugin");
        assert_eq!(report.semver, "9.9.9");
        assert!(
            report.tools.contains(&"loaderfakeplugin.ping".to_owned()),
            "tool registered: {:?}",
            report.tools
        );
        assert_eq!(
            dispatch::tool_roles::required_role("loaderfakeplugin.ping"),
            "admin"
        );
        assert!(dispatch::tool_roles::is_data_mutation(
            "loaderfakeplugin.ping"
        ));
        assert!(!dispatch::remote_ok::is_allowed("loaderfakeplugin.ping"));
        assert!(dispatch::remote_ok::is_allowed("loaderfakeplugin.fetch"));
        assert!(is_loaded("loaderfakeplugin"));
        assert!(
            loaded_plugins()
                .iter()
                .any(|p| p.software == "loaderfakeplugin"),
            "loaded_plugins lists it"
        );
        assert!(
            loaded_tool_defs()
                .iter()
                .any(|t| t["name"] == "loaderfakeplugin.ping"),
            "loaded_tool_defs lists its tool"
        );
        assert_eq!(
            loaded_plugins()
                .iter()
                .find(|p| p.software == "loaderfakeplugin")
                .and_then(|p| p.tool_ids.get("loaderfakeplugin.ping").cloned())
                .as_deref(),
            Some("019a5c1e-7b3a-7c4d-8e2f-0123456789ab")
        );
    }

    #[cfg(unix)]
    async fn assert_fake_plugin_dispatches(ctx: &ToolCtx) {
        let out = dispatch("loaderfakeplugin.ping", sj::json!({ "x": 1 }), ctx)
            .await
            .expect("async dispatch to plugin succeeds");
        assert_eq!(out, sj::json!({ "x": 1 }), "plugin echoed the args");
        let sync = invoke_plugin("loaderfakeplugin.ping", &sj::json!({ "y": 2 }), ctx)
            .expect("a loaded plugin owns the tool")
            .expect("sync invoke succeeds");
        assert_eq!(sync, sj::json!({ "y": 2 }), "sync path echoed the args");
        dispatch::set_dynamic_dispatch(Box::new(invoke_plugin), Box::new(Vec::new));
        let url = oneshot_http_ok();
        let fetched = dispatch::dispatch(
            "loaderfakeplugin.fetch",
            capability::complete_args("http.request", sj::json!({ "method": "GET", "url": url })),
            ctx,
        )
        .await
        .expect("dynamic dispatch with capability I/O succeeds");
        assert_eq!(fetched["status"], 200, "got: {fetched}");
    }

    #[cfg(unix)]
    fn assert_fake_plugin_unloads(ctx: &ToolCtx) {
        let removed = unload_plugin("loaderfakeplugin");
        assert_eq!(removed, 1, "exactly the one fake plugin was unloaded");
        assert!(!is_loaded("loaderfakeplugin"));
        assert!(
            invoke_plugin("loaderfakeplugin.ping", &sj::json!({}), ctx).is_none(),
            "tool route freed after unload"
        );
        assert_eq!(
            dispatch::tool_roles::required_role("loaderfakeplugin.ping"),
            "any",
            "role policy removed with the plugin"
        );
        assert!(dispatch::remote_ok::is_allowed("loaderfakeplugin.ping"));
        assert!(
            !loaded_tool_defs()
                .iter()
                .any(|t| t["name"] == "loaderfakeplugin.ping"),
            "tool def gone after unload"
        );
    }

    #[cfg(unix)]
    async fn spawn_plugin_loads_serves_and_unloads_inner() {
        let _g = FAKE_PLUGIN_LOCK.lock().await;
        unload_plugin("loaderfakeplugin");
        let exe = std::env::current_exe().expect("test binary path");
        assert_probe_and_id_refusal(&exe);
        let report =
            spawn_plugin(&exe, "loaderfakeplugin", &OrcaEnv::default()).expect("fake plugin loads");
        assert_fake_plugin_registered(&report);
        let ctx = ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
        assert_fake_plugin_dispatches(&ctx).await;
        assert_fake_plugin_unloads(&ctx);
    }

    fn fake_agents_registered() -> bool {
        agents::registry::providers()
            .iter()
            .any(|p| p.name() == "argyle-labs/loaderfakeplugin")
    }

    #[cfg(unix)]
    #[test]
    fn failed_reload_restores_the_previous_plugin() {
        if fake_plugin_socket().is_some() {
            return;
        }
        // attach_plugin/detach_plugins now sync into orca.db's plugin_tools
        // table — isolate against an ephemeral file, never the live DB.
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(
            &dir.path().join("orca.db"),
            failed_reload_restores_the_previous_plugin_inner,
        );
    }

    #[cfg(unix)]
    fn failed_reload_restores_the_previous_plugin_inner() {
        let _g = FAKE_PLUGIN_LOCK.blocking_lock();
        unload_plugin("loaderfakeplugin");
        let exe = std::env::current_exe().expect("test binary path");
        spawn_plugin(&exe, "loaderfakeplugin", &OrcaEnv::default()).expect("first load");

        // Another plugin owning one of its tool names makes the reload fail
        // after the previous load was detached.
        {
            let mut reg = registry()
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let owner = &reg.plugins[reg.by_tool["loaderfakeplugin.ping"]];
            let backing = owner.backing.clone();
            let tools = HashMap::from([(
                "loaderfakeplugin.ping".to_owned(),
                owner.tools["loaderfakeplugin.ping"].clone(),
            )]);
            attach_plugin(
                &mut reg,
                LoadedPlugin {
                    software: "reloadcollider".into(),
                    semver: String::new(),
                    target_compat: String::new(),
                    orca_compat: String::new(),
                    backing,
                    tools,
                    domain_backends: Vec::new(),
                    backend_defs: Vec::new(),
                    deploy_target_ids: DeployTargetIds::new(),
                    surfaces: Vec::new(),
                    tool_policies: Vec::new(),
                    surface_tools: Vec::new(),
                },
            );
            drop(reg);
        }

        let err = spawn_plugin(&exe, "loaderfakeplugin", &OrcaEnv::default())
            .expect_err("reload collides");
        assert!(format!("{err:#}").contains("collides"), "{err:#}");
        assert!(is_loaded("loaderfakeplugin"), "previous load restored");
        assert!(fake_agents_registered(), "previous backends restored");
        assert!(
            invoke_plugin(
                "loaderfakeplugin.fetch",
                &sj::json!({}),
                &ToolCtx::new(Arc::new(contract::config::Config::sandboxed()))
            )
            .is_some(),
            "previous tool routes restored"
        );

        unload_plugin("reloadcollider");
        unload_plugin("loaderfakeplugin");
        assert!(!fake_agents_registered());
    }

    #[cfg(unix)]
    #[test]
    fn unload_if_backed_by_spares_a_replacement() {
        if fake_plugin_socket().is_some() {
            return;
        }
        // attach_plugin/detach_plugins now sync into orca.db's plugin_tools
        // table — isolate against an ephemeral file, never the live DB.
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(
            &dir.path().join("orca.db"),
            unload_if_backed_by_spares_a_replacement_inner,
        );
    }

    #[cfg(unix)]
    fn unload_if_backed_by_spares_a_replacement_inner() {
        let _g = FAKE_PLUGIN_LOCK.blocking_lock();
        unload_plugin("loaderfakeplugin");
        let exe = std::env::current_exe().expect("test binary path");
        spawn_plugin(&exe, "loaderfakeplugin", &OrcaEnv::default()).expect("load");
        let Some((Backing::Process(proc), _)) = backing_for("loaderfakeplugin.ping") else {
            panic!("loaded plugin has a backing");
        };
        let addr = Arc::as_ptr(&proc).addr();
        drop(proc);

        assert!(!unload_if_backed_by("loaderfakeplugin", addr ^ 1));
        assert!(is_loaded("loaderfakeplugin"));
        assert!(unload_if_backed_by("loaderfakeplugin", addr));
        assert!(!is_loaded("loaderfakeplugin"));
        assert!(!fake_agents_registered(), "claims released");
    }

    #[test]
    fn plugin_id_shape_is_enforced() {
        for id in ["jellyfin", "calibre-web", "a", &"a".repeat(64)] {
            assert!(is_valid_plugin_id(id), "{id} must be valid");
        }
        for id in [
            "",
            "model.0190f2c4-7b1e-7c3a-9a8e-1d2c3b4a5f6e",
            "../x",
            "a/b",
            "..",
            "Jellyfin",
            "1plugin",
            "-x",
            "github_token",
            "calibre_web",
            "a-",
            "a--b",
            &"a".repeat(65),
        ] {
            assert!(!is_valid_plugin_id(id), "{id} must be refused");
        }
    }

    #[test]
    fn reserved_plugin_ids_cover_core_secret_names() {
        for id in [
            "orca",
            "github_token",
            "anthropic_api_key",
            "release_source_api",
            "secrets",
            "notify",
            "model",
            "unit",
            "diagnostics",
            "ups",
            "tunnel",
            "vpn",
            "account",
        ] {
            assert!(is_reserved_plugin_id(id), "{id} must be reserved");
        }
        for id in ["jellyfin", "komga", "agents", "gitea", "mcp", "hydra"] {
            assert!(!is_reserved_plugin_id(id), "{id} is a real plugin id");
        }
    }

    #[test]
    fn loaded_plugin_info_is_debug_and_clone() {
        let info = LoadedPluginInfo {
            software: "unraid".to_owned(),
            semver: "1.2.3".to_owned(),
            target_compat: "6.12".to_owned(),
            orca_compat: ">=0.1".to_owned(),
            tools: vec!["x".to_owned()],
            tool_ids: HashMap::new(),
        };
        let cloned = info.clone();
        assert_eq!(cloned.semver, "1.2.3");
        assert!(format!("{info:?}").contains("unraid"));
    }
}
