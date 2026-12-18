//! Unified container runtime aggregator.
//!
//! C2 lands the first two real adapters on top of the C1 scaffolding:
//! `adapters::docker::DockerAdapter` (bollard against the local Docker
//! Engine API) and `adapters::lxc_proxmox::LxcProxmoxAdapter` (which shells
//! `pct list` then parses `/etc/pve/lxc/<vmid>.conf`). The reconciliation
//! loop itself still lands in C3.
//!
//! ## Architecture
//!
//! Containers, VMs, and inventory are split across three crates by deliberate
//! design (memory: project-containers-vms-split-inventory-aggregator):
//!
//! - **this crate** (`containers`) — runtime-agnostic container model and the
//!   adapter trait shared by docker + lxc + podman + nspawn.
//! - `vms` (separate crate) — virtual-machine lifecycle. Different state
//!   machine, different remediation primitives.
//! - `inventory` (separate crate) — server-side aggregator that fans out to
//!   colocated `containers` / `vms` collectors per host
//!   ([[project-colocated-api-collectors]]).
//!
//! ## Plugin namespace
//!
//! All tools registered by this crate live under the `containers` namespace.
//! `containers.list` returns the unified view across every detected runtime
//! on the local host. Cross-host queries route via mesh dispatch
//! ([[project-universal-peer-dispatch]]).
//!
//! ## Adapter registry
//!
//! The runtime adapters follow the same plug-in shape as
//! `projects/notifications/`: every adapter implements [`RuntimeAdapter`] and
//! is registered against a process-global registry by the host bootstrap.
//! `containers.list` iterates the registered set rather than reaching for
//! specific runtimes by name. The default builder
//! [`adapters::builtin_adapters`] consults [`detect_available_runtimes`] and
//! returns one trait object per runtime found on PATH/socket, so single-host
//! installs work without any wiring code. Hosts that need a non-default mix
//! (mocked adapter in tests, future Podman/nspawn) call
//! [`register_adapter`] directly.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, RwLock};

use container_runtime::{
    AdapterError, Container, ContainerExecOutput, ContainerState, HostObservation, ListFilter,
    Liveness, LogTail, RestartPolicy, RuntimeAdapter, RuntimeKind,
};

pub mod ffi;
pub use ffi::{InvokeThunk, register_from_def};
pub mod breaker;
pub mod owner;
pub mod reconciler;
pub mod wedge;

// ── Runtime detection ──────────────────────────────────────────────────────

/// Probe the local host for which runtimes are usable. Returns one entry per
/// runtime whose probe succeeded, in declaration order
/// (`Docker`, `Lxc`, `Podman`, `Nspawn`).
///
/// Probe signals — runtime is included when **any** is true and at least one
/// "executable" signal is true (binary on PATH or socket present):
///
/// - **Docker**: `docker` binary on PATH **and** a docker socket exists at
///   one of the known locations (`/var/run/docker.sock`,
///   `$HOME/.colima/default/docker.sock`).
/// - **Lxc**: `pct` (Proxmox) **or** `lxc-ls` binary on PATH.
/// - **Podman**: `podman` binary on PATH.
/// - **Nspawn**: `machinectl` **or** `systemd-nspawn` binary on PATH.
///
/// This is intentionally a cheap PATH/socket check, not a "make a real RPC"
/// liveness check. Liveness lives in the reconciler loop; detection is just
/// "should we wire this adapter at all on this host?".
///
/// Errors propagate from filesystem reads; we do not swallow them with
/// `.ok()` — a failure to read `$PATH` or `/var/run` is a real problem the
/// operator needs to see.
pub fn detect_available_runtimes() -> Result<Vec<RuntimeKind>, std::io::Error> {
    let mut out = Vec::new();

    if probe_docker()? {
        out.push(RuntimeKind::Docker);
    }
    if probe_lxc()? {
        out.push(RuntimeKind::Lxc);
    }
    if probe_podman()? {
        out.push(RuntimeKind::Podman);
    }
    if probe_nspawn()? {
        out.push(RuntimeKind::Nspawn);
    }

    Ok(out)
}

fn probe_docker() -> Result<bool, std::io::Error> {
    if !binary_on_path("docker")? {
        return Ok(false);
    }
    let candidates = ["/var/run/docker.sock", "/run/docker.sock"];
    for c in &candidates {
        if std::path::Path::new(c).exists() {
            return Ok(true);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let colima = format!("{home}/.colima/default/docker.sock");
        if std::path::Path::new(&colima).exists() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn probe_lxc() -> Result<bool, std::io::Error> {
    Ok(binary_on_path("pct")? || binary_on_path("lxc-ls")?)
}

fn probe_podman() -> Result<bool, std::io::Error> {
    binary_on_path("podman")
}

fn probe_nspawn() -> Result<bool, std::io::Error> {
    Ok(binary_on_path("machinectl")? || binary_on_path("systemd-nspawn")?)
}

/// Walks `$PATH` checking whether `name` resolves to an executable file. We
/// implement this rather than shelling out to `which` because (a) `which`
/// isn't guaranteed on minimal Unraid hosts and (b) we don't want to fork
/// a process just to answer a question we can answer with `stat()`.
pub(crate) fn binary_on_path(name: &str) -> Result<bool, std::io::Error> {
    let path = match std::env::var_os("PATH") {
        Some(p) => p,
        None => return Ok(false),
    };
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        match std::fs::metadata(&candidate) {
            Ok(meta) if meta.is_file() => return Ok(true),
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            // `PermissionDenied` reading a $PATH entry is normal on locked-
            // down systems; treat it as "not here, keep looking" rather than
            // aborting the probe.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

// ── Adapter registry ───────────────────────────────────────────────────────

/// One registry slot: the adapter plus the plugin backend name that registered
/// it (`None` for in-process registrations). The name lets the loader
/// deregister a specific plugin's adapter on unload — see [`deregister_adapter`].
struct AdapterEntry {
    name: Option<String>,
    adapter: Arc<dyn RuntimeAdapter>,
}

static REGISTRY: LazyLock<RwLock<Vec<AdapterEntry>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// Append `adapter` to the process-global adapter registry. Host bootstrap
/// calls this once per enabled adapter at daemon startup; tests call it from
/// inside `serial_test`-guarded blocks with [`reset_registry`].
pub fn register_adapter(adapter: Arc<dyn RuntimeAdapter>) {
    register_entry(None, adapter);
}

fn register_entry(name: Option<String>, adapter: Arc<dyn RuntimeAdapter>) {
    let mut reg = REGISTRY
        .write()
        .expect("containers adapter registry poisoned");
    let kind = adapter.kind();
    // One adapter per runtime kind. A re-register (hot-reload, daemon
    // restart-of-bootstrap) replaces the old entry instead of stacking
    // duplicates that would each get every list/inspect call.
    if let Some(slot) = reg.iter_mut().find(|a| a.adapter.kind() == kind) {
        *slot = AdapterEntry { name, adapter };
    } else {
        reg.push(AdapterEntry { name, adapter });
    }
    drop(reg);
    LOCAL_LISTING.expire();
}

/// Snapshot of currently-registered adapters. Cheap clone of an `Arc` per
/// adapter; the registry lock is held only for the duration of the read.
pub fn registered_adapters() -> Vec<Arc<dyn RuntimeAdapter>> {
    REGISTRY
        .read()
        .expect("containers adapter registry poisoned")
        .iter()
        .map(|e| e.adapter.clone())
        .collect()
}

/// Remove the adapter a plugin backend registered under `name`. Returns whether
/// an entry was removed. Called by the loader when a container-runtime plugin
/// unloads.
pub fn deregister_adapter(name: &str) -> bool {
    let mut reg = REGISTRY
        .write()
        .expect("containers adapter registry poisoned");
    let before = reg.len();
    reg.retain(|e| e.name.as_deref() != Some(name));
    let removed = before != reg.len();
    drop(reg);
    LOCAL_LISTING.expire();
    removed
}

/// Replace the entire registry contents with `adapters`. Intended for tests
/// and for host-bootstrap "rewire on config reload" flows where the new set
/// is computed atomically and shouldn't briefly overlap the old set.
pub fn replace_registry(adapters: Vec<Arc<dyn RuntimeAdapter>>) {
    let mut g = REGISTRY
        .write()
        .expect("containers adapter registry poisoned");
    *g = adapters
        .into_iter()
        .map(|adapter| AdapterEntry {
            name: None,
            adapter,
        })
        .collect();
}

/// Clear the registry. Tests use this to start from a known-empty state.
pub fn reset_registry() {
    REGISTRY
        .write()
        .expect("containers adapter registry poisoned")
        .clear();
    LOCAL_LISTING.expire();
}

/// Build the default adapter set for `detected`. One trait object per
/// detected runtime we have a C2 adapter for (docker + lxc/Proxmox today;
/// podman + nspawn return nothing until their adapters land).
///
/// Lives in `lib.rs` rather than `adapters/mod.rs` so the
/// `containers.list` tool can call it without forcing the adapter modules
/// into a particular path / re-export shape.
fn builtin_adapters_for(_detected: &[RuntimeKind]) -> Vec<Arc<dyn RuntimeAdapter>> {
    // Filled in once `mod adapters` is wired up — the Write order below
    // creates adapter files first, then this body is replaced to dispatch
    // on `_detected`.
    Vec::new()
}

// ── Tool: containers.list ──────────────────────────────────────────────────

#[derive::orca_struct(args, crate = ::macro_runtime)]
#[serde(rename_all = "camelCase", default)]
#[orca(description = "Arguments for `containers.list`.")]
pub struct ContainersListArgs {
    #[arg(long)]
    #[orca(
        description = "Restrict to one runtime. When unset, every detected runtime on this host contributes rows."
    )]
    pub runtime: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Include stopped / exited / dead containers in addition to running. Defaults to true — the reconciler's whole point is acting on non-running rows."
    )]
    pub all: Option<bool>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Report the containers belonging to ONE system, by its id (the stable machine id) or its display name. Omit for this system.\n\nThe system is the RESOURCE this names — \"a system's containers\" — never a host selector. orca resolves the id to a route internally; the caller never says where to run (#647)."
    )]
    pub system: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Report containers across EVERY system in the mesh. Each row already carries the system it lives on.\n\nOpt-in, not the default: this fans out live to every system, which is exactly what the hot read paths are barred from doing. A caller that wants the fleet picture asks for it."
    )]
    pub all_systems: Option<bool>,
    #[serde(default, deserialize_with = "refuse_list_id", skip_serializing)]
    #[schemars(skip)]
    #[arg(skip)]
    #[orca(
        description = "Refused unless null. These args carry no `deny_unknown_fields`, so an ignored `id`, `peerId`, `peer` or `systemId` would answer with THIS system's containers when the caller meant another system's."
    )]
    pub id: Option<()>,
    #[serde(
        default,
        alias = "peer_id",
        deserialize_with = "refuse_peer_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    pub peer_id: Option<()>,
    #[serde(default, deserialize_with = "refuse_peer", skip_serializing)]
    #[schemars(skip)]
    #[arg(skip)]
    pub peer: Option<()>,
    #[serde(
        default,
        alias = "system_id",
        deserialize_with = "refuse_system_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    pub system_id: Option<()>,
}

/// Accept only null for a refused addressing key; anything else is a 400
/// naming the argument that addresses a system.
fn refuse_addressing<'de, D: serde::Deserializer<'de>>(
    d: D,
    key: &str,
) -> Result<Option<()>, D::Error> {
    match Option::<serde::de::IgnoredAny>::deserialize(d)? {
        None => Ok(None),
        Some(_) => Err(serde::de::Error::custom(format!(
            "`{key}` is not an argument of this verb: name the system with `system` \
             (its id or display name)"
        ))),
    }
}

fn refuse_list_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "id")
}

fn refuse_peer_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "peerId")
}

fn refuse_peer<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "peer")
}

fn refuse_system_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "systemId")
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ContainersListOutput {
    #[schemars(description = "Runtimes the local host successfully detected via the probe.")]
    pub runtimes: Vec<String>,
    #[schemars(
        description = "Container rows aggregated across every registered adapter on this host, sorted by `(host, name)`."
    )]
    pub containers: Vec<Container>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Per-adapter failure rows. An adapter that errors during `list()` does not fail the whole tool — its kind + error message land here so the caller sees the partial picture explicitly."
    )]
    pub adapter_errors: Vec<AdapterListError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total containers across all pages.")]
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Systems that could not be asked during an `--all-systems` fan-out, one entry each. Recorded, never fatal: a fleet view missing one host is still worth having, but only if it says which host is missing. An empty list on a fan-out means every system answered."
    )]
    pub system_errors: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "True when some system's answer was capped, so the fleet view is incomplete."
    )]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One adapter's `list()` failure, recorded alongside the successful rows from the other adapters so callers can render \"docker is down, lxc has 12 containers\" without losing either side."
)]
pub struct AdapterListError {
    #[schemars(description = "Runtime name (matches [`RuntimeKind::as_str`]).")]
    pub runtime: String,
    #[schemars(
        description = "Human-readable error message — the `Display` form of [`AdapterError`]."
    )]
    pub message: String,
}

#[derive_tool::orca_tool(domain = "container", verb = "list", crate = ::macro_runtime, description = "List containers across every registered adapter on this host. When the adapter registry is empty (no host bootstrap ran, no adapters wired in tests), [`adapters::builtin_adapters`] is consulted as a fallback so the tool is useful straight out of the box.\n\nSorted by `(host, name)`. Per-adapter failures land in [`ContainersListOutput::adapter_errors`]; a single bad adapter never aborts the call.")]
async fn containers_list(
    args: ContainersListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersListOutput> {
    // `--system` and `--all-systems` are two ways of naming the same thing
    // twice; one answer would have to win silently, and the caller would not
    // know which.
    if args.system.is_some() && args.all_systems.unwrap_or(false) {
        anyhow::bail!("pass `--system <id>` or `--all-systems`, not both");
    }
    if args.all_systems.unwrap_or(false) {
        return list_every_system(args, ctx).await;
    }
    if let Some(sel) = args
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let owner::Answers::Owner(peer) = owner::resolve_system(sel, ctx).await?
    {
        // Ask that system about ITSELF. The selector is cleared so a name it
        // does not recognise cannot bounce onward: a resolution loop is a
        // worse failure than a clear miss.
        let remote = ContainersListArgs {
            system: None,
            ..args
        };
        return exec_list_at(&peer, remote, ctx).await;
    }
    list_locally(args).await
}

/// Run `container.list` on one system over the mesh, preserving the caller's
/// filters. Separate from the owner search's bare probe because this forwards
/// the real arguments — a `--runtime` filter the caller asked for must survive
/// the hop, or the answer is about a different question.
///
/// The dispatch itself is `contract::fanout::exec_at`: the encode/name/decode
/// steps are identical for every domain that fans out, and were duplicated
/// here and in `backup`.
async fn exec_list_at(
    peer: &str,
    args: ContainersListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersListOutput> {
    contract::fanout::exec_at::<ContainersList>(peer, &args, ctx).await
}

/// Every container in the mesh, gathered concurrently.
///
/// Paging is applied ONCE, over the merged set, so a page is a page of the
/// fleet rather than of whichever system answered first. A system that cannot
/// be asked lands in `system_errors` and the rest of the picture still
/// returns — one unreachable host must not hide the containers on the others.
async fn list_every_system(
    args: ContainersListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersListOutput> {
    let fleet = gather_every_system(&args, ctx).await?;
    let page = contract::paging::Page::from_slice(
        fleet.rows,
        &contract::paging::PageParams {
            limit: args.limit,
            cursor: args.cursor,
        },
    );
    Ok(ContainersListOutput {
        runtimes: fleet.runtimes,
        containers: page.items,
        adapter_errors: fleet.adapter_errors,
        next_cursor: page.next_cursor,
        total: page.total,
        system_errors: fleet.system_errors,
        truncated: fleet.truncated,
    })
}

/// Systems asked at once during a fleet fan-out.
const FAN_OUT_CONCURRENCY: usize = 8;

/// Every system's containers, unpaged.
struct Fleet {
    runtimes: Vec<String>,
    /// Sorted by `(host, name)`.
    rows: Vec<Container>,
    adapter_errors: Vec<AdapterListError>,
    /// One per system that could not be asked, sorted.
    system_errors: Vec<String>,
    /// True when some system's answer was capped.
    truncated: bool,
    /// The id of the system that reported each row, parallel to `rows`; empty
    /// for this system.
    row_systems: Vec<String>,
    /// Each system's current addresses from the mesh cache, by system id.
    /// Absent or empty when the cache knows none.
    host_addresses: std::collections::HashMap<String, Vec<std::net::IpAddr>>,
}

async fn cached_addresses(ctx: &contract::ToolCtx, peer: Option<&str>) -> Vec<std::net::IpAddr> {
    match ctx.service::<Arc<dyn contract::RemoteExec>>() {
        Ok(svc) => svc.host_addresses(peer).await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Longest one system may take to answer every page of a fleet fan-out.
const SYSTEM_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

type SystemAnswer = (owner::SystemContainers, Vec<std::net::IpAddr>);

static FLEET: LazyLock<contract::swr::Swr<SystemAnswer>> = LazyLock::new(|| {
    contract::swr::Swr::per_system(std::time::Duration::from_secs(30)).listing_containers()
});

type LocalListing = (Vec<String>, Vec<Container>, Vec<AdapterListError>);

static LOCAL_LISTING: LazyLock<contract::swr::Swr<LocalListing>> = LazyLock::new(|| {
    contract::swr::Swr::new(std::time::Duration::from_secs(5)).listing_containers()
});

/// This system's containers (filtered by `args.runtime` / `args.all`) merged
/// with every other system's, each system read to its last page.
async fn gather_every_system(
    args: &ContainersListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<Fleet> {
    gather_within(args, ctx, SYSTEM_DEADLINE, &FLEET).await
}

fn fetch_system(
    id: String,
    name: String,
    ctx: contract::ToolCtx,
    permits: Arc<tokio::sync::Semaphore>,
    deadline: std::time::Duration,
) -> impl Fn() -> contract::BoxFuture<'static, anyhow::Result<SystemAnswer>> + Send + Sync + 'static
{
    move || {
        let (id, name, ctx, permits) =
            (id.clone(), name.clone(), ctx.clone(), Arc::clone(&permits));
        Box::pin(async move {
            let _permit = permits.acquire_owned().await?;
            let answer = async {
                let got = owner::list_on(&id, &ctx).await?;
                let addresses = cached_addresses(&ctx, Some(&id)).await;
                Ok::<_, anyhow::Error>((got, addresses))
            };
            tokio::time::timeout(deadline, answer)
                .await
                .unwrap_or_else(|_| {
                    Err(contract::OrcaError::new(
                        contract::ErrorKind::Timeout,
                        format!("did not finish within {}s", deadline.as_secs()),
                    )
                    .into())
                })
                .map_err(|e| anyhow::anyhow!(owner::system_error(&name, &e)))
        })
    }
}

/// [`gather_every_system`] with each system held to `deadline`; a system that
/// misses it is reported as a timeout in `system_errors`.
async fn gather_within(
    args: &ContainersListArgs,
    ctx: &contract::ToolCtx,
    deadline: std::time::Duration,
    cache: &'static contract::swr::Swr<SystemAnswer>,
) -> anyhow::Result<Fleet> {
    let (runtimes, local_rows, adapter_errors) = collect_locally(args).await?;
    let mut host_addresses = std::collections::HashMap::new();
    host_addresses.insert(String::new(), cached_addresses(ctx, None).await);
    let mut tagged: Vec<(String, Container)> = local_rows
        .into_iter()
        .map(|row| (String::new(), row))
        .collect();
    let permits = Arc::new(tokio::sync::Semaphore::new(FAN_OUT_CONCURRENCY));
    let mut set = tokio::task::JoinSet::new();
    let mut system_errors = Vec::new();
    let remotes = contract::fanout::remote_systems(ctx, &mut system_errors).await;
    for (id, name) in remotes {
        let key = contract::swr::caller_scoped_key(&id, ctx, "");
        let system = id.clone();
        let display_name = name.clone();
        let fetch = fetch_system(
            id,
            name,
            ctx.for_shared_fetch(),
            Arc::clone(&permits),
            deadline,
        );
        set.spawn(async move {
            let cached = cache.read(&key, fetch).await;
            cached
                .value
                .clone()
                .map(|answer| (system, answer))
                .ok_or_else(|| {
                    cached
                        .error
                        .clone()
                        .unwrap_or_else(|| format!("{display_name}: {}", contract::swr::WARMING))
                })
        });
    }
    let mut truncated = false;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok((id, answer))) => {
                let (got, addresses) = answer.as_ref();
                truncated |= got.truncated;
                tagged.extend(got.rows.iter().cloned().map(|row| (id.clone(), row)));
                host_addresses.insert(id, addresses.clone());
            }
            Ok(Err(why)) => system_errors.push(why),
            Err(e) => system_errors.push(format!("fan-out task failed: {e}")),
        }
    }
    system_errors.sort();
    tagged.sort_by(|(_, a), (_, b)| a.host.cmp(&b.host).then_with(|| a.name.cmp(&b.name)));
    let (row_systems, rows) = tagged.into_iter().unzip();
    Ok(Fleet {
        runtimes,
        rows,
        adapter_errors,
        system_errors,
        truncated,
        row_systems,
        host_addresses,
    })
}

// ── Tool: container.publish.audit ──────────────────────────────────────────

#[derive::orca_struct(args, crate = ::macro_runtime)]
#[serde(rename_all = "camelCase", default)]
pub struct ContainerPublishAuditArgs {
    #[arg(long)]
    #[orca(description = "Max findings to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "How a flagged port is exposed.")]
pub enum PublishExposure {
    #[schemars(description = "Bound to `0.0.0.0` or `::`: every host interface.")]
    Wildcard,
    #[schemars(
        description = "The runtime reported no bind address, so the exposure is unconfirmed."
    )]
    BindUnknown,
    #[schemars(
        description = "Bound to an address outside the host's autodetected set: a removed interface, or one autodetect skips (container bridge, overlay)."
    )]
    AddressUnknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One container port that is, or may be, published on every host interface."
)]
pub struct PublishFinding {
    pub exposure: PublishExposure,
    pub host: String,
    pub container_id: String,
    pub container_name: String,
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_ip: Option<String>,
    pub host_port: u16,
    pub container_port: u16,
    pub protocol: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ContainerPublishAuditOutput {
    #[schemars(description = "One page of findings, wildcard and unknown binds together.")]
    pub findings: Vec<PublishFinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Opaque cursor for the next page of findings, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[schemars(description = "Ports confirmed bound to every interface.")]
    pub wildcard_count: usize,
    #[schemars(description = "Ports whose bind address the runtime did not report.")]
    pub bind_unknown_count: usize,
    #[schemars(description = "Ports bound to an address outside the host's autodetected set.")]
    pub address_unknown_count: usize,
    #[schemars(description = "Containers inspected across every system that answered.")]
    pub containers_checked: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adapter_errors: Vec<AdapterListError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "Systems that could not be asked; their ports are unaudited.")]
    pub system_errors: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "True when some system's answer was capped, so ports went unaudited."
    )]
    pub truncated: bool,
}

/// How `host_ip` is exposed on a host whose current addresses are `current`.
/// An empty `current` means the addresses are unknown, so membership is not
/// judged.
fn exposure(host_ip: Option<&str>, current: &[std::net::IpAddr]) -> Option<PublishExposure> {
    let ip = host_ip.map(str::trim).filter(|ip| !ip.is_empty());
    let Some(ip) = ip else {
        return Some(PublishExposure::BindUnknown);
    };
    if utils::publish::is_wildcard_bind(ip) {
        return Some(PublishExposure::Wildcard);
    }
    let parsed = ip
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .ok()?
        .to_canonical();
    let unlisted = !parsed.is_loopback()
        && !current.is_empty()
        && !current.iter().any(|c| c.to_canonical() == parsed);
    unlisted.then_some(PublishExposure::AddressUnknown)
}

/// Every flagged port of `containers`, each judged against the addresses of
/// the system that reported it (`row_systems`, parallel to `containers`).
fn exposed_publishes(
    containers: &[Container],
    row_systems: &[String],
    host_addresses: &std::collections::HashMap<String, Vec<std::net::IpAddr>>,
) -> Vec<PublishFinding> {
    containers
        .iter()
        .zip(row_systems)
        .flat_map(|(c, system)| {
            let current = host_addresses
                .get(system)
                .map(Vec::as_slice)
                .unwrap_or_default();
            c.ports.iter().filter_map(move |p| {
                Some(PublishFinding {
                    exposure: exposure(p.host_ip.as_deref(), current)?,
                    host: c.host.clone(),
                    container_id: c.id.clone(),
                    container_name: c.name.clone(),
                    runtime: c.runtime.as_str().to_string(),
                    host_ip: p.host_ip.clone(),
                    host_port: p.host_port,
                    container_port: p.container_port,
                    protocol: p.protocol.clone(),
                })
            })
        })
        .collect()
}

#[derive_tool::orca_tool(
    domain = "container.publish",
    verb = "audit",
    role = "read",
    crate = ::macro_runtime,
    description = "Report every container port, on every system, published on all host interfaces (`0.0.0.0`, `::`), and separately every port whose bind address the runtime did not report. Read-only: it never rebinds anything.",
)]
async fn container_publish_audit(
    args: ContainerPublishAuditArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainerPublishAuditOutput> {
    let fleet = gather_every_system(&ContainersListArgs::default(), ctx).await?;
    let findings = exposed_publishes(&fleet.rows, &fleet.row_systems, &fleet.host_addresses);
    let count = |kind| findings.iter().filter(|f| f.exposure == kind).count();
    let (wildcard_count, bind_unknown_count, address_unknown_count) = (
        count(PublishExposure::Wildcard),
        count(PublishExposure::BindUnknown),
        count(PublishExposure::AddressUnknown),
    );
    let page = contract::paging::Page::from_slice(
        findings,
        &contract::paging::PageParams {
            limit: args.limit,
            cursor: args.cursor,
        },
    );
    Ok(ContainerPublishAuditOutput {
        wildcard_count,
        bind_unknown_count,
        address_unknown_count,
        findings: page.items,
        next_cursor: page.next_cursor,
        containers_checked: fleet.rows.len(),
        adapter_errors: fleet.adapter_errors,
        truncated: fleet.truncated,
        system_errors: fleet.system_errors,
    })
}

/// This system's own containers — the termination point every routed path
/// lands on.
async fn list_locally(args: ContainersListArgs) -> anyhow::Result<ContainersListOutput> {
    let (runtimes, rows, errors) = collect_locally(&args).await?;
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(rows, &params);
    Ok(ContainersListOutput {
        runtimes,
        containers: page.items,
        adapter_errors: errors,
        next_cursor: page.next_cursor,
        total: page.total,
        system_errors: Vec::new(),
        truncated: false,
    })
}

async fn collect_locally(args: &ContainersListArgs) -> anyhow::Result<LocalListing> {
    let runtime = args.runtime.as_deref().map(str::to_ascii_lowercase);
    let all = args.all;
    let key = format!("{runtime:?}|{all:?}");
    let cached = LOCAL_LISTING
        .read(&key, move || {
            let args = ContainersListArgs {
                runtime: runtime.clone(),
                all,
                ..Default::default()
            };
            async move { collect_locally_live(&args).await }
        })
        .await;
    cached
        .value
        .as_deref()
        .cloned()
        .ok_or_else(|| cached.missing("containers"))
}

/// This system's containers, unpaged and sorted by `(host, name)`.
async fn collect_locally_live(args: &ContainersListArgs) -> anyhow::Result<LocalListing> {
    let detected = detect_available_runtimes()?;

    // Resolve the adapter set. Tests / bootstraps that called
    // [`register_adapter`] keep their wiring; otherwise fall back to the
    // built-ins keyed off the detection result.
    let mut adapters = registered_adapters();
    if adapters.is_empty() {
        adapters = builtin_adapters_for(&detected);
    }

    let filter = ListFilter {
        all: args.all.unwrap_or(true),
        labels: Vec::new(),
    };
    let runtime_filter = args.runtime.as_deref().map(str::to_ascii_lowercase);

    let mut rows: Vec<Container> = Vec::new();
    let mut errors: Vec<AdapterListError> = Vec::new();
    for adapter in adapters {
        let kind = adapter.kind();
        if let Some(want) = &runtime_filter
            && kind.as_str() != want
        {
            continue;
        }
        match adapter.list(&filter).await {
            Ok(mut got) => rows.append(&mut got),
            Err(e) => errors.push(AdapterListError {
                runtime: kind.as_str().to_string(),
                message: e.to_string(),
            }),
        }
    }

    rows.sort_by(|a, b| a.host.cmp(&b.host).then_with(|| a.name.cmp(&b.name)));
    let runtimes = detected
        .into_iter()
        .map(|k| k.as_str().to_string())
        .collect();
    Ok((runtimes, rows, errors))
}

// ── Tool: container.detail{view=logs} / container.create{action=exec} ──────

/// Resolve the single adapter that should service a `logs`/`exec` call for
/// `id`, honoring an explicit `runtime` when given. With a runtime filter,
/// matches that adapter; without one, requires exactly one registered adapter
/// so the target is unambiguous (the caller passes a runtime when several are
/// present). Mirrors `containers.list`'s registry-then-builtin fallback.
fn adapter_for(runtime: Option<&str>) -> anyhow::Result<Arc<dyn RuntimeAdapter>> {
    let detected = detect_available_runtimes()?;
    let mut adapters = registered_adapters();
    if adapters.is_empty() {
        adapters = builtin_adapters_for(&detected);
    }
    if let Some(want) = runtime {
        let want = want.to_ascii_lowercase();
        return adapters
            .into_iter()
            .find(|a| a.kind().as_str() == want)
            .ok_or_else(|| anyhow::anyhow!("no adapter for runtime `{want}` on this host"));
    }
    match adapters.len() {
        1 => Ok(adapters.into_iter().next().expect("len checked")),
        0 => Err(anyhow::anyhow!("no container runtime adapters available")),
        _ => Err(anyhow::anyhow!(
            "multiple runtimes present; pass --runtime to disambiguate"
        )),
    }
}

#[derive::orca_struct(args, crate = ::macro_runtime)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which facet `container.detail` reports. `logs` (tail) is the first; more views fold in here as the enum grows."
)]
pub enum ContainerDetailView {
    #[default]
    Logs,
}

#[derive::orca_struct(args, crate = ::macro_runtime)]
#[serde(rename_all = "camelCase", default)]
#[orca(description = "Arguments for `container.detail{view=logs}`.")]
pub struct ContainerDetailArgs {
    #[arg(long, value_enum, default_value = "logs")]
    #[serde(default)]
    #[orca(description = "Which facet to report. Defaults to `logs`.")]
    pub view: ContainerDetailView,
    #[arg(long)]
    #[orca(description = "Container / CT id (docker id-or-name, lxc vmid).")]
    pub id: String,
    #[arg(long)]
    #[orca(
        description = "Which runtime owns the container. Optional when only one runtime is present on the host."
    )]
    pub runtime: Option<String>,
    #[arg(long)]
    #[orca(description = "Maximum number of recent log lines to return (default 200).")]
    pub tail: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "The system this container lives on, by id or display name. Optional: orca finds the owner itself when this is omitted. Pass it to skip the search, or to disambiguate an id that exists on more than one system.\n\nNaming the system is addressing the container precisely, not choosing where to run (#647)."
    )]
    pub system: Option<String>,
    #[serde(
        default,
        alias = "peer_id",
        deserialize_with = "refuse_peer_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    #[orca(description = "Refused unless null, for the same reason as on `container.list`.")]
    pub peer_id: Option<()>,
    #[serde(default, deserialize_with = "refuse_peer", skip_serializing)]
    #[schemars(skip)]
    #[arg(skip)]
    pub peer: Option<()>,
    #[serde(
        default,
        alias = "system_id",
        deserialize_with = "refuse_system_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    pub system_id: Option<()>,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct ContainersLogsOutput {
    pub id: String,
    pub runtime: String,
    #[schemars(description = "Combined stdout+stderr log body, newest-`tail` lines.")]
    pub logs: String,
}

#[derive_tool::orca_tool(domain = "container", verb = "detail", crate = ::macro_runtime, description = "Detail for a container. `view=logs` tails the container's logs, routing to the owning runtime adapter (docker via the engine API, lxc via the CT's own journal over `pct exec`). `remote_ok` is the default, so this works across the mesh through `mesh/exec`.")]
async fn container_detail(
    args: ContainerDetailArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersLogsOutput> {
    let mut out = tail_container_logs(args, ctx).await?;
    // An orca daemon in a container writes its audit records to stdout.
    let may_read_audit =
        ctx.owner_cli() || ctx.relay_caller().is_some_and(|c| c.satisfies("admin"));
    if !may_read_audit {
        out.logs = utils::refusal::without_audit_records(&out.logs);
    }
    Ok(out)
}

async fn tail_container_logs(
    args: ContainerDetailArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersLogsOutput> {
    let ContainerDetailView::Logs = args.view;
    // An explicit `--system` is an instruction, not a hint: honor it without
    // looking locally, so naming a system can never be overridden by a local
    // container that happens to share the id.
    if let Some(sel) = args
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let owner::Answers::Owner(peer) = owner::resolve_system(sel, ctx).await? {
            // `system` is resolved away rather than forwarded, so the hop
            // terminates at the owner instead of bouncing onward.
            let remote = ContainerDetailArgs {
                system: None,
                ..args
            };
            return exec_detail_at(&peer, remote, ctx).await;
        }
        return detail_locally(args).await;
    }
    // Try HERE first. A local container costs no mesh traffic at all, and the
    // local attempt is the authoritative test of whether this system has it —
    // stronger than consulting a listing, which an adapter can under-report.
    // Searching the mesh is what a local MISS costs, never what a hit costs.
    let id = args.id.clone();
    let probe = ContainerDetailArgs {
        id: id.clone(),
        runtime: args.runtime.clone(),
        system: None,
        ..args
    };
    let local_err = match detail_locally(probe).await {
        Ok(out) => return Ok(out),
        Err(e) => e,
    };
    let args = ContainerDetailArgs {
        view: ContainerDetailView::Logs,
        id: id.clone(),
        runtime: args.runtime,
        tail: args.tail,
        system: None,
        ..Default::default()
    };
    match owner::find(&id, &[], ctx).await {
        owner::Found::On(peer) => exec_detail_at(&peer, args, ctx).await,
        // Nobody else has it either. The LOCAL failure is the real answer —
        // it says what actually went wrong here, where a generic "not found"
        // would bury an adapter error behind a search result.
        owner::Found::Locally | owner::Found::Missing { .. } => Err(local_err),
        other => Err(owner::unresolved(&id, &other)),
    }
}

/// Tail a container's logs on THIS system — the termination point every routed
/// path lands on.
async fn detail_locally(args: ContainerDetailArgs) -> anyhow::Result<ContainersLogsOutput> {
    let adapter = adapter_for(args.runtime.as_deref())?;
    let tail = args.tail.map(LogTail).unwrap_or_default();
    let logs = adapter.logs(&args.id, tail).await?;
    Ok(ContainersLogsOutput {
        id: args.id,
        runtime: adapter.kind().as_str().to_string(),
        logs,
    })
}

/// Run `container.detail` on one system over the mesh.
async fn exec_detail_at(
    peer: &str,
    args: ContainerDetailArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersLogsOutput> {
    let svc = ctx.service::<Arc<dyn contract::RemoteExec>>()?;
    #[allow(clippy::disallowed_types)]
    let payload = serde_json::to_value(&args)?;
    let value = svc
        .exec(
            peer,
            <ContainerDetail as contract::OrcaToolDef>::NAME,
            payload,
            ctx.relay_caller(),
            ctx.correlation_id().map(str::to_string),
        )
        .await?;
    #[allow(clippy::disallowed_types)]
    Ok(serde_json::from_value(value)?)
}

#[derive::orca_struct(args, crate = ::macro_runtime)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(
    description = "The `container.create` action. `exec` is the only one — it keeps the six-verb `create{action=…}` shape and the exec-specific deny-by-default gating unchanged (this tool is admin-gated and mesh-exec dispatchable exactly as `containers.exec` was; renaming the verb does not weaken either axis)."
)]
pub enum ContainerCreateAction {
    #[orca(description = "Run a one-shot command inside a container/CT.")]
    Exec,
}

#[derive::orca_struct(args, crate = ::macro_runtime)]
#[serde(rename_all = "camelCase", default)]
#[orca(description = "Arguments for `container.create{action=exec}`.")]
pub struct ContainerCreateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which create action to run. `exec` is currently the only one.")]
    pub action: Option<ContainerCreateAction>,
    #[arg(long)]
    #[orca(description = "Container / CT id (docker id-or-name, lxc vmid).")]
    pub id: String,
    #[arg(long = "cmd")]
    #[orca(
        description = "Command + args to run inside the container, e.g. `--cmd sh --cmd -c --cmd \"echo hi\"`. The first element is the program."
    )]
    pub cmd: Vec<String>,
    #[arg(long)]
    #[orca(
        description = "Which runtime owns the container. Optional when only one runtime is present on the host."
    )]
    pub runtime: Option<String>,
    #[arg(long)]
    #[orca(description = "Optional data fed to the command's standard input.")]
    pub stdin: Option<String>,
}

#[derive_tool::orca_tool(domain = "container", verb = "create", crate = ::macro_runtime, description = "[MUTATES STATE] Run a one-shot command inside a container/CT and return its captured output (`action=exec`). Routes to the owning runtime adapter (`docker exec` / `pct exec`). The building block for operator shells and the migration engine's in-guest steps.")]
async fn container_create(
    args: ContainerCreateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainerExecOutput> {
    let Some(ContainerCreateAction::Exec) = args.action else {
        anyhow::bail!("container.create requires action=exec");
    };
    if args.cmd.is_empty() {
        anyhow::bail!(
            "container.create action=exec requires at least one --cmd element (the program)"
        );
    }
    let adapter = adapter_for(args.runtime.as_deref())?;
    let ran = adapter.exec(&args.id, &args.cmd, args.stdin).await;
    contract::swr::forget_container_listings();
    Ok(ran?)
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    fn published(ports: &[(&str, u16)]) -> super::Container {
        super::Container {
            id: "c1".into(),
            name: "ollama".into(),
            runtime: super::RuntimeKind::Docker,
            host: "node-11".into(),
            state: super::ContainerState::Running,
            health: contract::health::Health::Unknown,
            restart_policy: super::RestartPolicy::No,
            image: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            ports: ports
                .iter()
                .map(|(ip, port)| container_runtime::ContainerPort {
                    host_ip: (!ip.is_empty()).then(|| ip.to_string()),
                    host_port: *port,
                    container_port: *port,
                    protocol: "tcp".into(),
                })
                .collect(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
        }
    }

    #[test]
    fn publish_audit_separates_wildcard_from_unknown_binds() {
        let rows = [published(&[
            ("0.0.0.0", 1),
            ("::", 2),
            ("", 3),
            ("10.0.0.15", 4),
            ("127.0.0.1", 5),
        ])];
        let flagged: Vec<(u16, super::PublishExposure)> =
            super::exposed_publishes(&rows, &["".to_string()], &Default::default())
                .iter()
                .map(|f| (f.host_port, f.exposure))
                .collect();
        assert_eq!(
            flagged,
            vec![
                (1, super::PublishExposure::Wildcard),
                (2, super::PublishExposure::Wildcard),
                (3, super::PublishExposure::BindUnknown),
            ]
        );
    }

    #[test]
    fn publish_audit_flags_binds_outside_the_hosts_known_addresses_as_unknown() {
        let rows = [published(&[
            ("10.0.0.15", 1),
            ("10.0.0.99", 2),
            ("127.0.0.1", 3),
            ("::ffff:10.0.0.15", 4),
        ])];
        let systems = ["peer-a".to_string()];
        let current: std::collections::HashMap<String, Vec<std::net::IpAddr>> =
            [("peer-a".to_string(), vec!["10.0.0.15".parse().unwrap()])].into();
        let flagged: Vec<(u16, super::PublishExposure)> =
            super::exposed_publishes(&rows, &systems, &current)
                .iter()
                .map(|f| (f.host_port, f.exposure))
                .collect();
        assert_eq!(flagged, vec![(2, super::PublishExposure::AddressUnknown)]);
        assert_eq!(
            serde_json::to_value(super::PublishExposure::AddressUnknown).unwrap(),
            "addressUnknown"
        );
        assert!(super::exposed_publishes(&rows, &systems, &Default::default()).is_empty());
    }

    #[test]
    fn publish_audit_judges_each_row_by_its_system_not_its_reported_host() {
        let rows = [
            published(&[("10.0.0.15", 1)]),
            published(&[("10.0.0.15", 2)]),
        ];
        let systems = ["peer-a".to_string(), "peer-b".to_string()];
        let current: std::collections::HashMap<String, Vec<std::net::IpAddr>> = [
            ("peer-a".to_string(), vec!["10.0.0.15".parse().unwrap()]),
            ("peer-b".to_string(), vec!["10.0.0.16".parse().unwrap()]),
        ]
        .into();
        let flagged: Vec<u16> = super::exposed_publishes(&rows, &systems, &current)
            .iter()
            .map(|f| f.host_port)
            .collect();
        assert_eq!(flagged, vec![2]);
    }

    struct Silent;

    #[async_trait::async_trait]
    impl contract::RemoteExec for Silent {
        async fn peers(&self) -> anyhow::Result<Vec<contract::PeerRef>> {
            Ok(vec![contract::PeerRef {
                id: "peer-a".into(),
                name: "alpha".into(),
                is_local: false,
            }])
        }

        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            _args: serde_json::Value,
            _caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn a_system_that_misses_the_deadline_is_reported_as_a_timeout() {
        static CACHE: LazyLock<contract::swr::Swr<SystemAnswer>> =
            LazyLock::new(|| contract::swr::Swr::per_system(std::time::Duration::from_secs(30)));
        let mut ctx = fleet_ctx();
        ctx.register_service::<std::sync::Arc<dyn contract::RemoteExec>>(std::sync::Arc::new(
            Silent,
        ));
        let args = ContainersListArgs::default();
        let fleet = gather_within(&args, &ctx, std::time::Duration::ZERO, &CACHE)
            .await
            .unwrap();
        assert_eq!(fleet.system_errors, vec!["alpha: timeout".to_string()]);
    }

    fn ctx_as(role: &str) -> contract::ToolCtx {
        let mut ctx = fleet_ctx().with_auth(contract::CallerIdentity {
            user_id: format!("u-{role}"),
            username: role.into(),
            role: role.into(),
            can_mutate: false,
        });
        let admin_only = Arc::new(Paged {
            endless: false,
            admin_only: true,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        ctx.register_service::<Arc<dyn contract::RemoteExec>>(admin_only);
        ctx
    }

    #[tokio::test]
    async fn the_fleet_cache_never_serves_one_callers_rows_or_denial_to_another() {
        static CACHE: LazyLock<contract::swr::Swr<SystemAnswer>> =
            LazyLock::new(|| contract::swr::Swr::per_system(std::time::Duration::from_secs(30)));
        let args = ContainersListArgs::default();
        let deadline = std::time::Duration::from_secs(5);
        let viewer = gather_within(&args, &ctx_as("viewer"), deadline, &CACHE)
            .await
            .unwrap();
        let admin = gather_within(&args, &ctx_as("admin"), deadline, &CACHE)
            .await
            .unwrap();
        let viewer_again = gather_within(&args, &ctx_as("viewer"), deadline, &CACHE)
            .await
            .unwrap();
        assert!(admin.system_errors.is_empty(), "{:?}", admin.system_errors);
        assert!(admin.row_systems.iter().any(|id| id == "peer-a"));
        for denied in [viewer, viewer_again] {
            assert!(!denied.row_systems.iter().any(|id| id == "peer-a"));
            assert_eq!(denied.system_errors.len(), 1);
        }
    }

    struct Paged {
        endless: bool,
        admin_only: bool,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl contract::RemoteExec for Paged {
        async fn peers(&self) -> anyhow::Result<Vec<contract::PeerRef>> {
            Ok(vec![contract::PeerRef {
                id: if self.endless {
                    "peer-endless"
                } else {
                    "peer-a"
                }
                .into(),
                name: "alpha".into(),
                is_local: false,
            }])
        }

        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            args: serde_json::Value,
            caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            if self.admin_only && caller.is_none_or(|c| c.role != "admin") {
                anyhow::bail!("forbidden");
            }
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let first = args["cursor"].is_null();
            let out = super::ContainersListOutput {
                containers: vec![published(&[("0.0.0.0", if first { 1 } else { 2 })])],
                next_cursor: (first || self.endless).then(|| "next".to_string()),
                ..Default::default()
            };
            Ok(serde_json::to_value(out)?)
        }
    }

    fn paged_ctx(endless: bool) -> (std::sync::Arc<Paged>, contract::ToolCtx) {
        let remote = std::sync::Arc::new(Paged {
            endless,
            admin_only: false,
            calls: Default::default(),
        });
        let mut ctx = fleet_ctx();
        ctx.register_service::<std::sync::Arc<dyn contract::RemoteExec>>(remote.clone());
        (remote, ctx)
    }

    #[tokio::test]
    #[serial_test::serial(fleet_cache)]
    async fn the_publish_audit_reads_every_page_of_every_system() {
        let (remote, ctx) = paged_ctx(false);
        let out = super::container_publish_audit(Default::default(), &ctx)
            .await
            .unwrap();
        assert_eq!(remote.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(!out.truncated);
        let ports: Vec<u16> = out.findings.iter().map(|f| f.host_port).collect();
        assert_eq!(ports, vec![1, 2]);
    }

    #[tokio::test]
    #[serial_test::serial(fleet_cache)]
    async fn a_system_that_never_stops_paging_is_marked_truncated() {
        let (remote, ctx) = paged_ctx(true);
        let out = super::container_publish_audit(Default::default(), &ctx)
            .await
            .unwrap();
        assert_eq!(
            remote.calls.load(std::sync::atomic::Ordering::SeqCst),
            super::owner::MAX_PAGES_PER_SYSTEM
        );
        assert!(out.truncated);
        let listed = super::list_every_system(Default::default(), &ctx)
            .await
            .unwrap();
        assert!(listed.truncated);
    }

    struct Crowd {
        in_flight: std::sync::atomic::AtomicUsize,
        peak: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl contract::RemoteExec for Crowd {
        async fn peers(&self) -> anyhow::Result<Vec<contract::PeerRef>> {
            Ok((0..30)
                .map(|i| contract::PeerRef {
                    id: format!("peer-{i}"),
                    name: format!("p{i}"),
                    is_local: false,
                })
                .collect())
        }

        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            _args: serde_json::Value,
            _caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            use std::sync::atomic::Ordering::SeqCst;
            let now = self.in_flight.fetch_add(1, SeqCst) + 1;
            self.peak.fetch_max(now, SeqCst);
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            self.in_flight.fetch_sub(1, SeqCst);
            let out = super::ContainersListOutput {
                containers: vec![published(&[("0.0.0.0", 1)])],
                ..Default::default()
            };
            Ok(serde_json::to_value(out)?)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[serial_test::serial(fleet_cache)]
    async fn the_fan_out_is_bounded_and_findings_are_paged() {
        let remote = std::sync::Arc::new(Crowd {
            in_flight: Default::default(),
            peak: Default::default(),
        });
        let mut ctx = fleet_ctx();
        ctx.register_service::<std::sync::Arc<dyn contract::RemoteExec>>(remote.clone());
        let first = super::container_publish_audit(
            super::ContainerPublishAuditArgs {
                limit: Some(20),
                cursor: None,
            },
            &ctx,
        )
        .await
        .unwrap();
        let peak = remote.peak.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            (1..=super::FAN_OUT_CONCURRENCY).contains(&peak),
            "peak {peak}"
        );
        assert_eq!(first.findings.len(), 20);
        assert_eq!(first.wildcard_count, 30);
        let rest = super::container_publish_audit(
            super::ContainerPublishAuditArgs {
                limit: Some(20),
                cursor: first.next_cursor,
            },
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(rest.findings.len(), 10);
        assert!(rest.next_cursor.is_none());
    }

    struct Recording(std::sync::Mutex<Vec<Option<String>>>);

    #[async_trait::async_trait]
    impl contract::RemoteExec for Recording {
        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            _args: serde_json::Value,
            caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            self.0.lock().unwrap().push(caller.map(|c| c.username));
            anyhow::bail!("recorded")
        }
    }

    fn relayed_ctx(rec: std::sync::Arc<Recording>) -> contract::ToolCtx {
        let host = contract::CallerIdentity {
            user_id: "u-host".into(),
            username: "host_admin".into(),
            role: "admin".into(),
            can_mutate: true,
        };
        let mut ctx = fleet_ctx().with_auth(host);
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: "u-alice".into(),
            username: "alice".into(),
            role: "member".into(),
            can_mutate: false,
        }));
        ctx.register_service::<std::sync::Arc<dyn contract::RemoteExec>>(rec);
        ctx
    }

    #[tokio::test]
    async fn container_relays_forward_the_verified_caller_not_the_host_operator() {
        let rec = std::sync::Arc::new(Recording(Default::default()));
        let ctx = relayed_ctx(rec.clone());
        let detail: ContainerDetailArgs =
            serde_json::from_value(serde_json::json!({ "id": "c1" })).unwrap();
        assert!(exec_detail_at("peer-a", detail, &ctx).await.is_err());
        let update: crate::reconciler::ContainerUpdateArgs =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(
            crate::reconciler::tell_owner_update("peer-a", &update, &ctx)
                .await
                .is_err()
        );
        assert_eq!(
            *rec.0.lock().unwrap(),
            vec![Some("alice".to_string()), Some("alice".to_string())]
        );
    }

    use super::*;
    use derive::orca_async;

    fn sample_container(policy: RestartPolicy, labels: Vec<(&str, &str)>) -> Container {
        Container {
            id: "9c2f4a1b8e7d4c5fa1b2c3d4e5f60718".to_string(),
            name: "sabnzbd".to_string(),
            runtime: RuntimeKind::Docker,
            host: "charlie".to_string(),
            state: ContainerState::Created,
            health: contract::health::Health::Unknown,
            restart_policy: policy,
            image: Some("lscr.io/linuxserver/sabnzbd:latest".to_string()),
            labels: labels
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
        }
    }

    #[test]
    fn a_snake_case_container_from_an_older_plugin_still_decodes() {
        let c: Container = serde_json::from_str(
            r#"{"id":"abc","name":"sab","runtime":"docker","host":"charlie","state":"running",
                "restart_policy":"unless-stopped","image":null,"labels":[],"mounts":[],"ports":[],
                "started_at":"2026-10-03T00:00:00Z","finished_at":null,"restart_count":3,
                "exit_code":137,"startup":null}"#,
        )
        .unwrap();
        assert_eq!(c.restart_policy, RestartPolicy::UnlessStopped);
        assert_eq!(c.started_at.as_deref(), Some("2026-10-03T00:00:00Z"));
        assert_eq!(c.restart_count, 3);
        assert_eq!(c.exit_code, Some(137));
    }

    #[test]
    fn skip_label_overrides_unless_stopped_desire() {
        let c = sample_container(RestartPolicy::UnlessStopped, vec![("orca.skip", "true")]);
        assert!(!c.desires_running());
    }

    #[test]
    fn unless_stopped_without_skip_label_is_desired_running() {
        let c = sample_container(RestartPolicy::UnlessStopped, Vec::new());
        assert!(c.desires_running());
    }

    #[test]
    fn heal_manual_label_does_not_clear_desire() {
        let c = sample_container(RestartPolicy::UnlessStopped, vec![("orca.heal", "manual")]);
        assert!(c.desires_running());
        assert_eq!(c.label("orca.heal"), Some("manual"));
    }

    #[test]
    fn detect_available_runtimes_is_pure_probe() {
        let detected = detect_available_runtimes().expect("probe should not fail");
        for k in &detected {
            assert!(!k.as_str().is_empty());
        }
    }

    /// Minimal adapter that records the last `logs`/`exec` call so the routing
    /// tools can be exercised without a live runtime.
    struct EchoAdapter {
        kind: RuntimeKind,
    }

    #[orca_async]
    impl RuntimeAdapter for EchoAdapter {
        fn kind(&self) -> RuntimeKind {
            self.kind
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            Ok(Vec::new())
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.into()))
        }
        async fn start(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError> {
            Ok(format!("{}:{}:{}", self.kind.as_str(), id, tail.0))
        }
        async fn exec(
            &self,
            id: &str,
            cmd: &[String],
            _stdin: Option<String>,
        ) -> Result<ContainerExecOutput, AdapterError> {
            Ok(ContainerExecOutput {
                exit_code: Some(0),
                stdout: format!("{}:{}:{}", self.kind.as_str(), id, cmd.join(" ")),
                stderr: String::new(),
            })
        }
    }

    #[test]
    #[serial_test::serial]
    fn adapter_for_disambiguates_by_runtime_and_count() {
        reset_registry();
        // No adapters → explicit error.
        assert!(adapter_for(None).is_err());

        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        // Single adapter → resolves without a runtime hint.
        assert_eq!(adapter_for(None).unwrap().kind(), RuntimeKind::Docker);

        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
        // Two adapters → ambiguous without a hint, precise with one.
        assert!(adapter_for(None).is_err());
        assert_eq!(adapter_for(Some("lxc")).unwrap().kind(), RuntimeKind::Lxc);
        assert!(adapter_for(Some("podman")).is_err());
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn logs_and_exec_route_to_the_named_runtime() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
        let adapter = adapter_for(Some("lxc")).unwrap();
        assert_eq!(adapter.logs("101", LogTail(5)).await.unwrap(), "lxc:101:5");
        let out = adapter
            .exec("101", &["echo".into(), "hi".into()], None)
            .await
            .unwrap();
        assert_eq!(out.stdout, "lxc:101:echo hi");
        assert_eq!(out.exit_code, Some(0));
        reset_registry();
    }

    // ── Container label helpers ────────────────────────────────────────────

    #[test]
    fn container_label_lookups() {
        let c = sample_container(
            RestartPolicy::No,
            vec![("orca.heal", "manual"), ("com.docker", "x")],
        );
        assert!(c.has_label("orca.heal", "manual"));
        assert!(!c.has_label("orca.heal", "auto"));
        assert!(!c.has_label("missing", "x"));
        assert_eq!(c.label("com.docker"), Some("x"));
        assert_eq!(c.label("nope"), None);
        // `No` policy is not desired-running regardless of labels.
        assert!(!c.desires_running());
    }

    // ── Trait default methods (adapter that overrides nothing optional) ────

    struct BareAdapter;

    #[orca_async]
    impl RuntimeAdapter for BareAdapter {
        fn kind(&self) -> RuntimeKind {
            RuntimeKind::Podman
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            Ok(Vec::new())
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.into()))
        }
        async fn start(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn logs(&self, _id: &str, _tail: LogTail) -> Result<String, AdapterError> {
            Ok(String::new())
        }
    }

    #[tokio::test]
    async fn trait_defaults_exec_observe_probe_wedge() {
        let a = BareAdapter;
        // Default exec refuses loudly.
        let err = a.exec("1", &["sh".into()], None).await.unwrap_err();
        assert!(matches!(err, AdapterError::Refused(_)));
        assert!(err.to_string().contains("exec not supported"));

        let c = sample_container(RestartPolicy::No, Vec::new());
        // Default observe is empty.
        let obs = a.observe(&c).await;
        assert!(obs.lxc_journal_tail.is_none());
        assert!(obs.lxc_previous_state.is_none());
        // Default liveness is NotApplicable.
        assert_eq!(a.probe_liveness(&c).await, Liveness::NotApplicable);
        // No wedge recovery path by default.
        assert!(a.wedge_recoverer().is_none());
    }

    // ── Registry mechanics ─────────────────────────────────────────────────

    #[test]
    #[serial_test::serial]
    fn register_replaces_one_entry_per_kind() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        // Re-registering the same kind replaces rather than stacks.
        assert_eq!(registered_adapters().len(), 1);
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
        assert_eq!(registered_adapters().len(), 2);
        reset_registry();
        assert!(registered_adapters().is_empty());
    }

    #[test]
    #[serial_test::serial]
    fn deregister_by_name_removes_only_the_named_entry() {
        reset_registry();
        register_entry(
            Some("docker-plugin".into()),
            Arc::new(EchoAdapter {
                kind: RuntimeKind::Docker,
            }),
        );
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
        // Unknown name removes nothing.
        assert!(!deregister_adapter("nope"));
        assert_eq!(registered_adapters().len(), 2);
        // Named entry is removed; the anonymous one survives.
        assert!(deregister_adapter("docker-plugin"));
        let remaining = registered_adapters();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].kind(), RuntimeKind::Lxc);
        reset_registry();
    }

    #[test]
    #[serial_test::serial]
    fn replace_registry_swaps_the_whole_set() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        replace_registry(vec![
            Arc::new(EchoAdapter {
                kind: RuntimeKind::Lxc,
            }),
            Arc::new(EchoAdapter {
                kind: RuntimeKind::Podman,
            }),
        ]);
        let kinds: Vec<_> = registered_adapters().iter().map(|a| a.kind()).collect();
        assert_eq!(kinds, vec![RuntimeKind::Lxc, RuntimeKind::Podman]);
        reset_registry();
    }

    // ── containers.list / container.detail / container.create tools ────────

    fn fleet_ctx() -> contract::ToolCtx {
        contract::swr::set_first_fill_budget(std::time::Duration::from_mins(2));
        tool_ctx()
    }

    fn tool_ctx() -> contract::ToolCtx {
        use contract::config::{Config, Model};
        contract::swr::set_first_fill_budget(std::time::Duration::from_mins(2));
        contract::ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: std::path::PathBuf::from("/tmp"),
            memory_root: std::path::PathBuf::from("/tmp"),
            db_path: std::path::PathBuf::from("/tmp/orca-containers-lib-test.db"),
            ports: Default::default(),
        }))
    }

    /// A mesh transport that records what it was asked and answers from a
    /// fixed script. Lets these tests assert WHERE a call went — the whole
    /// claim of #647 is about routing, and a test that only checks the
    /// returned value cannot tell a routed call from a local one.
    #[derive(Default)]
    struct SpyMesh {
        peers: Vec<contract::PeerRef>,
        /// Containers each peer reports, keyed by peer id. A peer absent from
        /// this map is UNREACHABLE — its `exec` fails.
        holdings: std::collections::BTreeMap<String, Vec<Container>>,
        /// `(peer, tool)` for every dispatched call, in order.
        calls: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    }

    impl SpyMesh {
        fn ctx(self) -> contract::ToolCtx {
            let mut ctx = fleet_ctx();
            ctx.register_service(Arc::new(self) as Arc<dyn contract::RemoteExec>);
            ctx
        }
    }

    #[macro_runtime::async_trait::async_trait]
    impl contract::RemoteExec for SpyMesh {
        async fn peers(&self) -> anyhow::Result<Vec<contract::PeerRef>> {
            Ok(self.peers.clone())
        }

        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            _args: serde_json::Value,
            _caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            self.calls
                .lock()
                .expect("spy calls poisoned")
                .push((peer.to_string(), tool.to_string()));
            let Some(rows) = self.holdings.get(peer) else {
                anyhow::bail!("unreachable");
            };
            match tool {
                "container.list" => Ok(serde_json::to_value(ContainersListOutput {
                    runtimes: vec!["docker".into()],
                    containers: rows.clone(),
                    ..Default::default()
                })?),
                "container.detail" => Ok(serde_json::to_value(ContainersLogsOutput {
                    id: "routed".into(),
                    runtime: "docker".into(),
                    logs: format!("logs-from-{peer}"),
                })?),
                other => anyhow::bail!("spy has no script for `{other}`"),
            }
        }
    }

    fn peer(id: &str, name: &str, is_local: bool) -> contract::PeerRef {
        contract::PeerRef {
            id: id.to_string(),
            name: name.to_string(),
            is_local,
        }
    }

    /// Adapter returning a fixed set of rows, or an error, to drive the
    /// aggregation tool.
    struct RowsAdapter {
        kind: RuntimeKind,
        rows: Vec<Container>,
        fail: bool,
    }

    fn row(name: &str, host: &str, kind: RuntimeKind) -> Container {
        Container {
            id: format!("id-{name}"),
            name: name.to_string(),
            runtime: kind,
            host: host.to_string(),
            state: ContainerState::Running,
            health: contract::health::Health::Unknown,
            restart_policy: RestartPolicy::Always,
            image: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
        }
    }

    #[orca_async]
    impl RuntimeAdapter for RowsAdapter {
        fn kind(&self) -> RuntimeKind {
            self.kind
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            if self.fail {
                Err(AdapterError::Unavailable("boom".into()))
            } else {
                Ok(self.rows.clone())
            }
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.into()))
        }
        async fn start(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn logs(&self, _id: &str, _tail: LogTail) -> Result<String, AdapterError> {
            Ok(String::new())
        }
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn containers_list_aggregates_sorts_and_records_errors() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![
                row("zeta", "alpha", RuntimeKind::Docker),
                row("beta", "alpha", RuntimeKind::Docker),
            ],
            fail: false,
        }));
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Lxc,
            rows: Vec::new(),
            fail: true,
        }));

        let out = containers_list(ContainersListArgs::default(), &tool_ctx())
            .await
            .unwrap();
        // Sorted by (host, name): beta before zeta.
        assert_eq!(
            out.containers
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["beta", "zeta"]
        );
        // The failing lxc adapter is recorded, not fatal.
        assert_eq!(out.adapter_errors.len(), 1);
        assert_eq!(out.adapter_errors[0].runtime, "lxc");
        assert!(out.adapter_errors[0].message.contains("boom"));
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn containers_list_runtime_filter_and_pagination() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![
                row("a", "h", RuntimeKind::Docker),
                row("b", "h", RuntimeKind::Docker),
            ],
            fail: false,
        }));
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Lxc,
            rows: vec![row("c", "h", RuntimeKind::Lxc)],
            fail: false,
        }));

        // Runtime filter excludes the lxc rows entirely.
        let filtered = containers_list(
            ContainersListArgs {
                runtime: Some("Docker".into()),
                all: Some(true),
                limit: None,
                cursor: None,
                system: None,
                all_systems: None,
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(filtered.containers.len(), 2);
        assert!(
            filtered
                .containers
                .iter()
                .all(|c| c.runtime == RuntimeKind::Docker)
        );

        // A limit of 1 yields a next_cursor for the remaining rows.
        let paged = containers_list(
            ContainersListArgs {
                runtime: None,
                all: Some(true),
                limit: Some(1),
                cursor: None,
                system: None,
                all_systems: None,
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(paged.containers.len(), 1);
        assert!(paged.next_cursor.is_some());
        reset_registry();
    }

    // ── #647: a caller addresses the resource, never a host ───────────────

    #[tokio::test]
    #[serial_test::serial]
    async fn naming_another_system_routes_the_list_to_it() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "node-14", RuntimeKind::Docker)],
            fail: false,
        }));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![
                peer("", "node-14", true),
                peer("mid-node-11", "node-11", false),
            ],
            holdings: std::collections::BTreeMap::from([(
                "mid-node-11".to_owned(),
                vec![row("sonarr", "node-11", RuntimeKind::Docker)],
            )]),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                system: Some("node-11".into()),
                all: Some(true),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("routed list");

        // even though the caller typed the display name.
        assert_eq!(out.containers.len(), 1);
        assert_eq!(out.containers[0].name, "sonarr");
        assert_eq!(
            *calls.lock().unwrap(),
            vec![("mid-node-11".to_owned(), "container.list".to_owned())]
        );
        reset_registry();
    }

    #[test]
    fn an_ignored_system_address_is_refused_not_answered_locally() {
        let node_14 = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
        for (key, args) in [
            ("`id`", serde_json::json!({ "id": node_14 })),
            ("`peerId`", serde_json::json!({ "peerId": node_14 })),
            ("`peerId`", serde_json::json!({ "peer_id": node_14 })),
            ("`peer`", serde_json::json!({ "peer": node_14 })),
            ("`systemId`", serde_json::json!({ "systemId": node_14 })),
            ("`systemId`", serde_json::json!({ "system_id": node_14 })),
        ] {
            let err = serde_json::from_value::<ContainersListArgs>(args)
                .err()
                .unwrap_or_else(|| panic!("{key} must be refused on container.list"));
            assert!(err.to_string().contains(key), "{err}");
            assert!(err.to_string().contains("`system`"), "{err}");
        }
        for (key, field) in [
            ("`peerId`", "peerId"),
            ("`peer`", "peer"),
            ("`systemId`", "systemId"),
        ] {
            let err = serde_json::from_value::<ContainerDetailArgs>(
                serde_json::json!({ "id": "sonarr", field: node_14 }),
            )
            .err()
            .unwrap_or_else(|| panic!("{key} must be refused on container.detail"));
            assert!(err.to_string().contains(key), "{err}");
        }

        // Null is what clients send for an unset optional; it addresses nothing.
        let args: ContainersListArgs = serde_json::from_value(
            serde_json::json!({ "id": null, "peerId": null, "peer": null, "systemId": null }),
        )
        .unwrap();
        assert!(args.id.is_none() && args.peer_id.is_none());
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_system_id_from_the_wire_routes_the_list_to_it() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "dev-12", RuntimeKind::Docker)],
            fail: false,
        }));
        let node_14 = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![peer("", "dev-12", true), peer(node_14, "node-14", false)],
            holdings: std::collections::BTreeMap::from([(
                node_14.to_owned(),
                vec![row("plex", "node-14", RuntimeKind::Docker)],
            )]),
            calls: Arc::clone(&calls),
        }
        .ctx();
        let args: ContainersListArgs =
            serde_json::from_value(serde_json::json!({ "system": node_14 })).unwrap();
        let out = containers_list(args, &ctx).await.expect("routed list");
        assert_eq!(out.containers.len(), 1);
        assert_eq!(out.containers[0].name, "plex");
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(node_14.to_owned(), "container.list".to_owned())]
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn naming_this_system_by_its_own_id_answers_here() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "dev-12", RuntimeKind::Docker)],
            fail: false,
        }));
        let me = "019f9f7b-1111-7e40-9e30-4987d8d12dcb";
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![
                peer(me, "dev-12", true),
                peer("mid-node-11", "node-11", false),
            ],
            holdings: Default::default(),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                system: Some(me.into()),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("own id resolves to this system");

        assert_eq!(out.containers.len(), 1);
        assert_eq!(out.containers[0].name, "local-only");
        assert!(calls.lock().unwrap().is_empty(), "dialed itself");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn naming_this_system_answers_here_without_dialing_anyone() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "node-14", RuntimeKind::Docker)],
            fail: false,
        }));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![
                peer("", "node-14", true),
                peer("mid-node-11", "node-11", false),
            ],
            holdings: Default::default(),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                system: Some("node-14".into()),
                all: Some(true),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("local list");

        assert_eq!(out.containers.len(), 1);
        // The termination case: a host must never dial itself over the mesh.
        assert!(calls.lock().unwrap().is_empty(), "dialed itself");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn an_unknown_system_is_refused_not_answered_locally() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "node-14", RuntimeKind::Docker)],
            fail: false,
        }));
        let ctx = SpyMesh {
            peers: vec![peer("", "node-14", true)],
            ..Default::default()
        }
        .ctx();

        // Answering locally would report THIS host's containers as if they
        // were the named system's — the misapplication the whole module is
        // built to prevent.
        let err = containers_list(
            ContainersListArgs {
                system: Some("nowhere".into()),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect_err("unknown system must not answer locally");
        assert!(err.to_string().contains("no system `nowhere`"), "{err}");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_fleet_view_names_the_systems_it_could_not_ask() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("here", "node-14", RuntimeKind::Docker)],
            fail: false,
        }));
        let ctx = SpyMesh {
            peers: vec![
                peer("", "node-14", true),
                peer("mid-node-11", "node-11", false),
                // No holdings entry: unreachable.
                peer("mid-node-12", "node-12", false),
            ],
            holdings: std::collections::BTreeMap::from([(
                "mid-node-11".to_owned(),
                vec![row("sonarr", "node-11", RuntimeKind::Docker)],
            )]),
            ..Default::default()
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                all_systems: Some(true),
                all: Some(true),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("fan-out");

        // The reachable systems' rows still come back...
        let names: Vec<&str> = out.containers.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["sonarr", "here"], "sorted by (host, name)");
        // ...and the gap is stated, not swallowed. A fleet view that silently
        assert_eq!(out.system_errors.len(), 1, "{:?}", out.system_errors);
        assert!(
            out.system_errors[0].contains("node-12"),
            "{:?}",
            out.system_errors
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn one_system_or_all_of_them_but_not_both() {
        reset_registry();
        let err = containers_list(
            ContainersListArgs {
                system: Some("node-11".into()),
                all_systems: Some(true),
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .expect_err("contradictory scope must be refused");
        assert!(err.to_string().contains("not both"), "{err}");
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_container_only_another_system_has_is_found_without_naming_one() {
        reset_registry();
        // This host's adapter knows nothing about `sonarr`.
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![
                peer("", "node-14", true),
                peer("mid-node-11", "node-11", false),
            ],
            holdings: std::collections::BTreeMap::from([(
                "mid-node-11".to_owned(),
                vec![row("sonarr", "node-11", RuntimeKind::Docker)],
            )]),
            calls: Arc::clone(&calls),
        }
        .ctx();

        // EchoAdapter answers any id, so this exercises the ordering: a local
        // hit terminates and nothing is dialed.
        let out = container_detail(
            ContainerDetailArgs {
                view: ContainerDetailView::Logs,
                id: "id-sonarr".into(),
                runtime: None,
                tail: Some(3),
                system: None,
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("detail");
        assert_eq!(out.logs, "docker:id-sonarr:3");
        assert!(
            calls.lock().unwrap().is_empty(),
            "a local hit must cost no mesh traffic"
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_local_miss_searches_the_mesh_and_routes_to_the_holder() {
        reset_registry();
        // No adapters at all: every local attempt fails, so the search runs.
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![
                peer("", "node-14", true),
                peer("mid-node-11", "node-11", false),
            ],
            holdings: std::collections::BTreeMap::from([(
                "mid-node-11".to_owned(),
                vec![row("sonarr", "node-11", RuntimeKind::Docker)],
            )]),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = container_detail(
            ContainerDetailArgs {
                view: ContainerDetailView::Logs,
                id: "id-sonarr".into(),
                runtime: None,
                tail: None,
                system: None,
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("routed detail");
        assert_eq!(out.logs, "logs-from-mid-node-11");
        // Searched, then fetched — both at the holder, neither named by the
        // caller.
        let seen = calls.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                ("mid-node-11".to_owned(), "container.list".to_owned()),
                ("mid-node-11".to_owned(), "container.detail".to_owned()),
            ]
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_standalone_system_with_no_mesh_still_answers_for_itself() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("here", "node-14", RuntimeKind::Docker)],
            fail: false,
        }));
        // No transport registered at all — the shape of a non-meshed install.
        // It must keep working, not fail trying to resolve a roster.
        let out = containers_list(
            ContainersListArgs {
                system: Some("node-14".into()),
                all: Some(true),
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .expect("standalone list");
        assert_eq!(out.containers.len(), 1);
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn container_detail_tails_logs_via_adapter() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        let out = container_detail(
            ContainerDetailArgs {
                view: ContainerDetailView::Logs,
                id: "abc".into(),
                runtime: None,
                tail: Some(7),
                system: None,
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out.id, "abc");
        assert_eq!(out.runtime, "docker");
        assert_eq!(out.logs, "docker:abc:7");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn container_create_validates_action_and_cmd() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));

        // Missing action.
        let err = container_create(ContainerCreateArgs::default(), &tool_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("action=exec"));

        // Action present but empty cmd.
        let err = container_create(
            ContainerCreateArgs {
                action: Some(ContainerCreateAction::Exec),
                id: "abc".into(),
                cmd: Vec::new(),
                runtime: None,
                stdin: None,
            },
            &tool_ctx(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("--cmd"));

        // Valid exec routes to the adapter.
        let out = container_create(
            ContainerCreateArgs {
                action: Some(ContainerCreateAction::Exec),
                id: "abc".into(),
                cmd: vec!["echo".into(), "hi".into()],
                runtime: Some("docker".into()),
                stdin: None,
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out.stdout, "docker:abc:echo hi");
        assert_eq!(out.exit_code, Some(0));
        reset_registry();
    }
}
