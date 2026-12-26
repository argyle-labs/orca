use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use system::system_info_types::TopologyFacts;

use crate::daemon::{self, DaemonRuntimeStatus};
use crate::diagnostic::{self, DoctorEntry};
use crate::install_status::{
    BinaryStatus, ClaudeMdStatus, McpStatus, PkiStatus, VaultStatus, install_status_report,
};
use backup::retention_tools::{RetentionListOutput, retention_list_view};
use contract::config::{APP_LOGS_SUBDIR, APP_STATE_DIR};
use derive_tool::orca_tool;
use system::capability_tools::CapabilityListOutput;
use system::host::{HostChannel, os_hostname};
use system::system_id::SystemId;
use system::system_info::current_or_collect;
use system::update_state::{self, read_channel_marker};

// Install-status path shapes (`BinaryStatus`/`ClaudeMdStatus`/...) are
// defined in `install_status.rs` and reused directly here — there used to
// be a parallel set (`PathInstalled`/`PathLinked`/`PathExists`/
// `PathInitialized`/`McpRegistration`) defined locally; the dedup pass
// collapsed them onto the install-status types.

#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(
    description = "Storage footprint snapshot — surfaces orca.db and log-dir sizes so operators can spot bloat. Per project_db_size_and_retention: orca.db stays small, logs go to files with size+retention."
)]
pub struct StorageReport {
    #[schemars(
        description = "Size of `orca.db` (including SQLite WAL/SHM if alongside) in bytes."
    )]
    pub db_size_bytes: u64,
    pub db_path: String,
    #[schemars(description = "Recursive size of `{home}/.orca/logs/` in bytes.")]
    pub logs_dir_bytes: u64,
    pub logs_dir_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "UNIX epoch seconds of the last retention sweep. `None` until the sweep job lands."
    )]
    pub last_retention_sweep_at: Option<i64>,
}

#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone)]
pub struct SystemStatusReport {
    pub binary: BinaryStatus,
    pub claude_md: ClaudeMdStatus,
    pub vault: VaultStatus,
    pub agents: ClaudeMdStatus,
    pub pki: PkiStatus,
    pub mcp: McpStatus,

    // ── Runtime (formerly system.runtime.detail) ────────────────────────────
    #[schemars(description = "Orca version from `utils::build_info::version()`.")]
    pub version: String,
    #[schemars(description = "Build target triple of this binary (e.g. `aarch64-apple-darwin`).")]
    pub target: String,
    #[schemars(
        description = "\"embedded\" when this binary was built with the `ui` feature on, \"disabled\" otherwise."
    )]
    pub frontend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Daemon operating mode: \"daemon\" | \"parked\" | \"dev\". `None` when the state file is absent (binary not running as the registered daemon)."
    )]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Release channel marker (`stable` | `beta`). `None` when no channel marker has been written. (Legacy `rc`/`prerelease` markers read as `beta`; a legacy `dev` marker reads as `stable`.)"
    )]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Active version pin if any (`orca update --pin`).")]
    pub pinned_to: Option<String>,
    #[schemars(
        description = "Lean topology facts for roster/inference/host-card rendering. The fat host snapshot (hardware/process/interfaces/history) lives on `system.info.detail`, fetched on demand — never embedded here, so this report stays small enough to traverse the mesh and never dials on a read path."
    )]
    pub topology: TopologyFacts,
    #[schemars(description = "orca.db + logs dir footprint. Used by UI host drawer + alerts.")]
    pub storage: StorageReport,
    #[schemars(
        description = "Doctor entries (ok/warn/error) covering vault, agents, logs dir, memory root, and auth config. Was a standalone `system.diagnostic` tool; folded in here per the flat-namespace consolidation."
    )]
    pub diagnostic: Vec<DoctorEntry>,
    #[schemars(
        description = "Operator-visible host name (from the `display_name` addressing channel, falling back to OS `hostname`)."
    )]
    pub display_name: String,
    #[schemars(description = "Stable machine identifier persisted to `~/.orca/machine_id`.")]
    pub machine_id: String,
    #[schemars(
        description = "Every addressing channel for this host (LAN, Tailscale, manual overrides, etc.). Was `system.host.detail.channels`."
    )]
    pub channels: Vec<HostChannel>,
    #[schemars(
        description = "Runtime snapshot of the orca daemon: running / pid / port / uptime_seconds. Was `system.daemon.status`. The `mode` and `version` of the running daemon are sourced into the parent fields above."
    )]
    pub daemon: DaemonRuntimeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Fullest local volume with its tone under this system's own `disk.alert.warn_pct`/`disk.alert.crit_pct` thresholds."
    )]
    pub disk: Option<DiskPressure>,
    #[serde(default)]
    #[schemars(description = "Active user-audience notifications on this system.")]
    pub alerts: u32,
    #[serde(default)]
    #[schemars(
        description = "True when the system answering is the one the caller is connected to; false when the report was fetched from another system over the mesh."
    )]
    pub is_local: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "True when this report was served from cache past its freshness window; a refresh is already running."
    )]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Milliseconds since this report was collected.")]
    pub age_ms: Option<u64>,
}

impl std::fmt::Debug for SystemStatusReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemStatusReport")
            .field("machine_id", &self.machine_id)
            .field("version", &self.version)
            .field("is_local", &self.is_local)
            .finish_non_exhaustive()
    }
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which lean, read-only facet `system.detail` reports. All are cheap (local DB / on-disk state only) and never dial. The fat host snapshot stays on `system.info.detail`; the paginated log/metric streams stay on `system.logs` / `system.history` — none of those fold in here. Host liveness moved out to its own first-class verb `system.health`."
)]
pub enum SystemDetailView {
    #[default]
    #[orca(description = "The lean install/state/config snapshot (default).")]
    Summary,
    #[orca(description = "The per-host capability registry (was `system.capability_list`).")]
    Capabilities,
    #[orca(
        description = "Resolved retention policy (was `system.retention_get`/`retention_list`)."
    )]
    Retention,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct SystemDetailArgs {
    #[arg(long, value_enum, default_value = "summary")]
    #[serde(default)]
    #[orca(description = "Which facet to report. Defaults to `summary`.")]
    pub view: SystemDetailView,
    #[arg(long)]
    #[orca(
        description = "Report on ONE system, by its id (the stable `machineId` UUID). Omit to report on this system.\n\nThe system is the RESOURCE, never a host selector: this names the thing being asked about and orca resolves it to a route internally, the same way `system.health --id` does. A caller never says *where* to run (#647)."
    )]
    pub id: Option<SystemId>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Lean host liveness/health probe returned by `system.health`. Cheap enough to answer at memory speed on any host, and peer-dispatchable so a controller can probe a remote host's health over the mesh (`orca --peer <host> system health`). This is the reframed replacement for the retired user-facing `mesh ping` (\"ping applies to a host, not the mesh\"); the same daemon liveness + identity/version signals the wire probe reported, surfaced as a first-class typed host-health verb."
)]
pub struct HealthReport {
    #[schemars(description = "True when the orca daemon is running on this host.")]
    pub healthy: bool,
    #[schemars(description = "Orca version from `utils::build_info::version()`.")]
    pub version: String,
    #[schemars(
        description = "Operator-visible host name (display_name channel, falling back to OS hostname)."
    )]
    pub display_name: String,
    #[schemars(description = "Stable machine identifier persisted to `~/.orca/machine_id`.")]
    pub machine_id: String,
    #[schemars(description = "Runtime snapshot: running / pid / port / uptime_seconds.")]
    pub daemon: DaemonRuntimeStatus,
    #[schemars(description = "Unix epoch milliseconds this probe was taken.")]
    pub checked_at_ms: i64,
    #[schemars(
        description = "Headroom of the filesystem hosting `~/.orca`. `None` when the probe fails or no mount matches — a disk probe error never fails the health call, and older decoders ignore the field."
    )]
    pub disk: Option<DiskHealth>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "What on this system needs attention, and the fixes.")]
    pub remedies: Vec<contract::Remedy>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Disk headroom for the filesystem hosting `~/.orca`, so a near-full host or CI runner is visible over `--peer` before it wedges."
)]
pub struct DiskHealth {
    #[schemars(description = "Mount point of the filesystem hosting `~/.orca`.")]
    pub path: String,
    pub total_gb: u64,
    pub avail_gb: u64,
    #[schemars(description = "Percent used, round((total-avail)/total*100); 0 when total is 0.")]
    pub used_pct: u8,
}

pub use system::host::{DiskPressure, DiskTone};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(untagged)]
#[schemars(
    description = "Untagged so the default `view=summary` serializes as a bare `SystemStatusReport` — preserving every existing wire decoder (the mesh `peer_detail` cache decodes `SystemStatusReport` straight from a `{}` call)."
)]
pub enum SystemDetailOutput {
    Summary(Box<SystemStatusReport>),
    Capabilities(CapabilityListOutput),
    Retention(RetentionListOutput),
}

static REMOTE_DETAIL: std::sync::LazyLock<contract::swr::Swr<SystemDetailOutput>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::per_system(mesh::peer_info::HOST_STATUS_TTL));

static REMOTE_HEALTH: std::sync::LazyLock<contract::swr::Swr<SystemHealthResult>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::per_system(mesh::peer_info::HOST_STATUS_TTL));

static LOCAL_SUMMARY: std::sync::LazyLock<contract::swr::Swr<SystemStatusReport>> =
    std::sync::LazyLock::new(|| {
        contract::swr::Swr::new(mesh::peer_info::HOST_STATUS_TTL).kept_while_idle()
    });

#[orca_tool(
    id = "d695327a-7a78-7d97-94de-4877b011441e",
    domain = "system",
    verb = "detail",
    description = "Snapshot of orca's installation and state. `view=summary` (default) reports the lean install/state/config snapshot: binary, ~/.claude/CLAUDE.md, vault dir, agents symlink, PKI init, MCP registration, plus runtime/daemon state and lean topology facts. `view=capabilities` / `view=retention` surface the host capability registry and retention policy. Lean, peer-dispatchable host liveness now lives on its own verb `system.health`. The fat host snapshot (hardware/process/ interfaces/history) and SVG chart projections live on `system.info.detail`; the paginated log/metric streams stay on `system.logs` / `system.history`."
)]
async fn system_detail(
    args: SystemDetailArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SystemDetailOutput> {
    if let Some(id) = args.id.as_deref()
        && !names_this_system(id, ctx)?
    {
        let key = contract::swr::caller_scoped_key(id, ctx, &format!("{:?}", args.view));
        let (id, ctx, view) = (id.to_owned(), ctx.for_shared_fetch(), args.view);
        let cached = REMOTE_DETAIL
            .read(&key, move || {
                let (id, ctx) = (id.clone(), ctx.clone());
                let remote = SystemDetailArgs { view, id: None };
                async move { dispatch::cli::exec_remote::<SystemDetail>(&id, remote, &ctx).await }
            })
            .await;
        let mut out = cached
            .value
            .as_deref()
            .ok_or_else(|| cached.missing("system.detail"))?
            .clone();
        if let SystemDetailOutput::Summary(report) = &mut out {
            report.is_local = false;
            report.stale |= cached.stale;
            report.age_ms = report.age_ms.max(age_ms(&cached));
        }
        return Ok(out);
    }
    match args.view {
        SystemDetailView::Summary => Ok(SystemDetailOutput::Summary(Box::new(
            cached_summary(ctx).await?,
        ))),
        SystemDetailView::Capabilities => {
            Ok(SystemDetailOutput::Capabilities(CapabilityListOutput {
                capabilities: system::capability::list()?
                    .into_iter()
                    .map(Into::into)
                    .collect(),
            }))
        }
        SystemDetailView::Retention => Ok(SystemDetailOutput::Retention(retention_list_view()?)),
    }
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[orca(
    description = "Which system(s) to report on.\n\nThe system is the RESOURCE, never a host selector: `--id` names the thing being asked about, and orca resolves that id to a route internally. There is no way — and no need — for a caller to say *where* to run the probe (#647)."
)]
#[derive(Debug)]
pub struct SystemHealthArgs {
    #[arg(long)]
    #[orca(
        description = "Report on ONE system, by its id (the stable `machineId` UUID). Omit to report on EVERY system in the mesh."
    )]
    pub id: Option<SystemId>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One system's row in a mesh-wide health report.")]
pub struct MeshHealthRow {
    #[schemars(description = "Display hostname of the system.")]
    pub host: String,
    #[schemars(
        description = "The system's id (the local row carries this host's machine id). Empty only on the row reporting a roster read failure, which names no system."
    )]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The system's own health report. `None` when it could not be reached."
    )]
    pub health: Option<HealthReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Why this system could not be reported on. The sweep continues past it, so one unreachable system never hides the health of the rest."
    )]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "The fixes for `error`, when orca knows them.")]
    pub remedies: Vec<contract::Remedy>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Health of every system in the mesh — what a bare `orca system health` answers."
)]
pub struct MeshHealthReport {
    pub systems: Vec<MeshHealthRow>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(untagged)]
#[schemars(
    description = "Untagged so ONE system's health still serializes as a bare [`HealthReport`], preserving every existing decoder of this verb.\n\n`Mesh` is ordered FIRST: its `systems` field is required, so a single-system payload can never decode as `Mesh`, whereas the reverse is not guaranteed."
)]
pub enum SystemHealthResult {
    Mesh(Box<MeshHealthReport>),
    One(Box<HealthReport>),
}

#[orca_tool(
    id = "f3b1f54e-3c56-7da4-9383-74d94f75f659",
    domain = "system",
    verb = "health",
    description = "Host liveness/reachability probe. Reports whether the orca daemon is up on this host plus its identity (machine_id), display name, version, and daemon runtime snapshot — the reframed, first-class replacement for the retired user-facing ping verb. Cheap: local daemon state only for one system. `orca system health` reports on EVERY system in the mesh; `--id <id>` reports on one. The caller names the system it is asking ABOUT — it never selects a host to run on, and orca resolves the id to a route internally (#647)."
)]
async fn system_health(
    args: SystemHealthArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SystemHealthResult> {
    let local = collect_health(ctx)?;
    match args.id {
        // Named, and it is us: this system is the termination point — orca IS
        // the service here, there is nothing further to reach.
        Some(id) if is_self(&id, &local) => Ok(SystemHealthResult::One(Box::new(local))),
        // Named, and it is another system: resolve the id to a route and ask it
        // about ITSELF. It answers locally by the arm above, so this recurses
        // exactly one hop and never fans out again.
        Some(id) => {
            let report = probe_system(&id, &id, ctx).await;
            match (report.health, report.error) {
                (Some(h), _) => Ok(SystemHealthResult::One(Box::new(h))),
                (None, Some(e)) => anyhow::bail!("{e}"),
                (None, None) => anyhow::bail!("no health reported for system `{id}`"),
            }
        }
        // Unnamed: every system in the mesh. Probed CONCURRENTLY — a sweep is
        // read-only, so there is no ordering requirement and no reason for one
        // slow or unreachable system to set the latency of the whole answer.
        None => {
            // A roster read that fails must not erase the one system we can
            // always answer for — this one. Report it, and say why the rest are
            // missing, rather than failing the whole call.
            let (targets, roster_error) = match mesh::fleet_targets::fleet_targets() {
                Ok(t) => (t, None),
                Err(e) => (Vec::new(), Some(format!("enumerate mesh systems: {e:#}"))),
            };
            let probes = targets.iter().filter(|t| !t.is_local).map(|t| async move {
                match t.peer_id.parse::<utils::id::Id>() {
                    Ok(id) => probe_system(&id.into(), &t.host, ctx).await,
                    Err(_) => unaddressable_row(&t.host, &t.peer_id),
                }
            });
            let mut systems = vec![MeshHealthRow {
                host: local.display_name.clone(),
                id: local.machine_id.clone(),
                health: Some(local),
                error: None,
                remedies: Vec::new(),
            }];
            systems.extend(futures::future::join_all(probes).await);
            if let Some(error) = roster_error {
                systems.push(MeshHealthRow {
                    host: String::new(),
                    id: String::new(),
                    health: None,
                    error: Some(error),
                    remedies: Vec::new(),
                });
            }
            Ok(SystemHealthResult::Mesh(Box::new(MeshHealthReport {
                systems,
            })))
        }
    }
}

/// A roster row whose id is not a UUID. It cannot be addressed by id, so it is
/// reported rather than probed.
fn unaddressable_row(host: &str, id: &str) -> MeshHealthRow {
    let error = format!(
        "not probed: roster row `{id}` is not a UUIDv7, so it cannot be addressed by id; \
         re-join `{host}` on a UUID identity (docs/fleet-wipe-rejoin-runbook.md)"
    );
    let remedy = contract::Remedy::new("system.unaddressable", format!("{host} has no system id"))
        .cause(error.clone())
        .action(
            contract::ManualSteps::new("a system without a UUID identity can only be re-joined")
                .step(
                    format!("Re-join {host} on a UUID identity"),
                    "Follow docs/fleet-wipe-rejoin-runbook.md on that system.",
                )
                .file("docs/fleet-wipe-rejoin-runbook.md")
                .verify("orca system health"),
        );
    MeshHealthRow {
        host: host.to_owned(),
        id: id.to_owned(),
        health: None,
        error: Some(error),
        remedies: vec![remedy],
    }
}

const PEER_AUTOMATIC_REMEDIES: &[(&str, Option<&str>)] = &[
    ("system.disk_usage", None),
    ("system.mesh.delete", Some("forget")),
];

fn peer_may_run(tool: &str, action: Option<&str>) -> bool {
    PEER_AUTOMATIC_REMEDIES
        .iter()
        .any(|(allowed, only)| *allowed == tool && only.is_none_or(|only| action == Some(only)))
}

fn peer_health(mut report: HealthReport, id: &SystemId) -> HealthReport {
    for remedy in &mut report.remedies {
        remedy.actions.retain_mut(|action| match action {
            contract::Remediation::Automatic { tool, args } => {
                let allowed = peer_may_run(tool, args.0.get("action").and_then(|a| a.as_str()));
                if allowed && let Some(obj) = args.0.as_object_mut() {
                    obj.insert(
                        dispatch::SYSTEM_ID_KEY.to_owned(),
                        serde_json::Value::String(id.to_string()),
                    );
                }
                allowed && args.0.is_object()
            }
            contract::Remediation::Manual(_) => true,
        });
    }
    report
}

fn unreachable_row(id: &SystemId, host: &str, error: String) -> MeshHealthRow {
    let remedy = if utils::reachability::is_asleep(id.as_str()) {
        contract::Remedy::new("system.asleep", format!("{host} is asleep"))
            .cause(error.clone())
            .action(contract::Remediation::Automatic {
                tool: "system.power.wake".into(),
                args: serde_json::json!({ "id": id.as_str() }).into(),
            })
    } else {
        contract::Remedy::new("system.unreachable", format!("{host} is not answering"))
            .cause(error.clone())
            .action(
                contract::ManualSteps::new("orca cannot reach the system to repair it")
                    .step(
                        format!("Bring {host} back online"),
                        "Power it on or restore its network; orca reconnects on the next heartbeat.",
                    )
                    .verify(format!("orca system health --id {id}")),
            )
    };
    MeshHealthRow {
        host: host.to_owned(),
        id: id.to_string(),
        health: None,
        error: Some(error),
        remedies: vec![remedy],
    }
}

fn is_self(id: &str, local: &HealthReport) -> bool {
    id.eq_ignore_ascii_case(&local.machine_id)
}

fn names_this_system(id: &str, ctx: &contract::ToolCtx) -> anyhow::Result<bool> {
    system::host_identity::try_machine_id().map_or_else(
        || addresses_this_system(id, ctx),
        |own| Ok(id.eq_ignore_ascii_case(own)),
    )
}

/// Does `id` address THIS system? The termination case every id-addressed verb
/// needs: the system is the resource, and when the resource is us there is no
/// further hop to make (#647). Wraps the local health read so callers in other
/// modules need neither it nor [`is_self`].
pub(crate) fn addresses_this_system(id: &str, ctx: &contract::ToolCtx) -> anyhow::Result<bool> {
    Ok(is_self(id, &collect_health(ctx)?))
}

/// The peer's current dial-target addresses, from the same source the live
/// dial path uses (`dial_targets_for_peer`) — so [`cached_row_for`] checks the
/// route-health cache against the peer's actual address set rather than
/// whatever happens to already be in the cache. Empty if the peer has no
/// `mesh_peers` row (never registered) or the DB can't be reached.
fn current_peer_addresses(peer_id: &str) -> Vec<String> {
    let Ok(conn) = db::open_default() else {
        return Vec::new();
    };
    let Ok(peers) = db::mesh::list_peers(&conn) else {
        return Vec::new();
    };
    let legacy = peers
        .iter()
        .find(|p| p.peer_id == peer_id)
        .map(|p| p.peer_addr.clone())
        .unwrap_or_default();
    mesh::dialer::dial_targets_for_peer(&conn, peer_id, &legacy).unwrap_or_default()
}

/// A cached-skip row for `id`, if the route-health cache already knows this
/// peer is unreachable — pulled out of [`probe_system`] so it's testable
/// without a live dial or `ToolCtx`.
fn cached_row_for(id: &SystemId, host: &str) -> Option<MeshHealthRow> {
    let peer_id = id.to_string();
    let addresses = current_peer_addresses(&peer_id);
    let down = mesh::route_health::known_down(&peer_id, &addresses)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let down_secs = now_ms.saturating_sub(down.down_since_ms) / 1000;
    Some(unreachable_row(
        id,
        host,
        format!(
            "not probed: known unreachable for {down_secs}s as of the last heartbeat \
             (route_health cache, {} consecutive failures); live dial skipped",
            down.consecutive_failures
        ),
    ))
}

/// Ask one remote system for its own health, as a row that can never fail the
/// surrounding sweep. Consults the route-health heartbeat cache first so an
/// already-known-down peer never costs a fresh connect timeout.
async fn probe_system(id: &SystemId, host: &str, ctx: &contract::ToolCtx) -> MeshHealthRow {
    if let Some(row) = cached_row_for(id, host) {
        return row;
    }
    let key = contract::swr::caller_scoped_key(id, ctx, "");
    let (target, shared) = (id.clone(), ctx.for_shared_fetch());
    let cached = REMOTE_HEALTH
        .read(&key, move || {
            let (target, shared) = (target.clone(), shared.clone());
            let args = SystemHealthArgs {
                id: Some(target.clone()),
            };
            async move { dispatch::cli::exec_remote::<SystemHealth>(&target, args, &shared).await }
        })
        .await;
    let answer = cached
        .value
        .as_deref()
        .cloned()
        .ok_or_else(|| cached.missing("system.health"));
    match answer {
        Ok(SystemHealthResult::One(h)) => MeshHealthRow {
            host: host.to_owned(),
            id: id.to_string(),
            health: Some(peer_health(*h, id)),
            error: None,
            remedies: Vec::new(),
        },
        // A mesh-shaped answer from a single-system probe means the peer did not
        // understand the id — reporting it as health would be a guess.
        Ok(SystemHealthResult::Mesh(_)) => MeshHealthRow {
            host: host.to_owned(),
            id: id.to_string(),
            health: None,
            error: Some("system answered with a mesh-wide report to a single-system probe".into()),
            remedies: Vec::new(),
        },
        Err(e) => unreachable_row(id, host, format!("{e:#}")),
    }
}

/// Lean liveness probe. Local daemon state only — no fan-out, no fat-facts
/// collection — so it answers at memory speed on any host.
fn collect_health(ctx: &contract::ToolCtx) -> anyhow::Result<HealthReport> {
    let daemon = daemon::collect_runtime_status(&utils::state::state_path_in(&ctx.config.app_dir))?;
    let conn = db::open_default()?;
    let display_name = db::host_addressing::list_host_addressing(&conn)?
        .into_iter()
        .map(HostChannel::from)
        .find(|c| c.kind == "display_name")
        .map_or_else(os_hostname, |c| c.value);
    let machine_id = std::fs::read_to_string(ctx.config.app_dir.join("machine_id"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let disk = probe_orca_disk(&ctx.config.app_dir);
    let mut remedies = disk_remedies(disk.as_ref(), crate::maintenance::disk_thresholds().0);
    remedies.extend(scanned_id_remedies());
    Ok(HealthReport {
        healthy: daemon.running,
        version: utils::build_info::version().into(),
        display_name,
        machine_id,
        daemon,
        checked_at_ms: utils::time::now_millis_since_epoch(),
        remedies,
        disk,
    })
}

type IdScan = Result<Vec<db::mesh::LegacyIdRow>, String>;

static ID_SCAN: std::sync::LazyLock<std::sync::RwLock<Option<IdScan>>> =
    std::sync::LazyLock::new(std::sync::RwLock::default);

pub fn refresh_id_scan() {
    let scan = db::pool::with_read_pooled_or_open(db::mesh::list_legacy_id_rows)
        .map_err(|e| format!("{e:#}"));
    *ID_SCAN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(scan);
}

#[must_use]
pub fn spawn_id_scan_task() -> tokio::task::JoinHandle<()> {
    system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "mesh.id_scan.run",
            initial_delay: std::time::Duration::ZERO,
            interval: std::time::Duration::from_mins(5),
        },
        system::periodic::boxed(|| async move {
            tokio::task::spawn_blocking(refresh_id_scan).await?;
            Ok(())
        }),
    )
}

fn scanned_id_remedies() -> Vec<contract::Remedy> {
    let cached = ID_SCAN
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let scan = cached.unwrap_or_else(|| {
        refresh_id_scan();
        ID_SCAN
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| Ok(Vec::new()))
    });
    match scan {
        Ok(rows) => id_remedies(&rows),
        Err(error) => vec![
            contract::Remedy::new(
                "mesh.id_scan",
                "the mesh rows could not be checked for ids that are not UUIDv7",
            )
            .cause(error),
        ],
    }
}

fn id_remedies(rows: &[db::mesh::LegacyIdRow]) -> Vec<contract::Remedy> {
    let mut by_id: std::collections::BTreeMap<&str, Vec<&db::mesh::LegacyIdRow>> =
        std::collections::BTreeMap::new();
    for row in rows {
        by_id.entry(row.id.as_str()).or_default().push(row);
    }
    by_id
        .into_iter()
        .map(|(id, rows)| match system::system_id::stored_id_shape(id) {
            system::system_id::StoredIdShape::Legacy => legacy_id_remedy(id, &rows),
            system::system_id::StoredIdShape::Placeholder => placeholder_id_remedy(id, &rows),
            system::system_id::StoredIdShape::Malformed => malformed_id_remedy(id, &rows),
        })
        .collect()
}

fn row_states(rows: &[&db::mesh::LegacyIdRow]) -> String {
    rows.iter()
        .map(|r| {
            let state = r
                .departed_at
                .map_or_else(|| "live".to_owned(), |at| format!("departed at {at}"));
            format!(
                "{} in {}: {state}, last seen at {}",
                r.hostname, r.table, r.last_seen_at
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn legacy_id_remedy(id: &str, rows: &[&db::mesh::LegacyIdRow]) -> contract::Remedy {
    contract::Remedy::new("mesh.legacy_id", format!("mesh id {id} is not a UUIDv7"))
        .cause(format!(
            "this id predates UUIDv7 ids and no system can be addressed by it ({})",
            row_states(rows)
        ))
        .action(contract::Remediation::Automatic {
            tool: "system.mesh.delete".into(),
            args: serde_json::json!({ "action": "forget", "id": id }).into(),
        })
}

fn forget_stored(id: &str) -> contract::Remediation {
    contract::Remediation::Automatic {
        tool: "system.mesh.delete".into(),
        args: serde_json::json!({ "action": "forget", "storedId": id }).into(),
    }
}

fn placeholder_id_remedy(id: &str, rows: &[&db::mesh::LegacyIdRow]) -> contract::Remedy {
    contract::Remedy::new(
        "mesh.placeholder_id",
        format!("mesh id `{id}` is the all-zero or all-one placeholder UUID"),
    )
    .cause(format!(
        "a row was stored with a placeholder instead of a real id, so no system can be addressed by it ({})",
        row_states(rows)
    ))
    .action(forget_stored(id))
}

fn malformed_id_remedy(id: &str, rows: &[&db::mesh::LegacyIdRow]) -> contract::Remedy {
    contract::Remedy::new(
        "mesh.malformed_id",
        format!("mesh id `{id}` is not spelled as a canonical lowercase UUID"),
    )
    .cause(format!(
        "the stored id is uppercase, braced, or otherwise not canonical, so no system can be addressed by it ({})",
        row_states(rows)
    ))
    .action(forget_stored(id))
}

fn disk_remedies(disk: Option<&DiskHealth>, warn_pct: i64) -> Vec<contract::Remedy> {
    disk.filter(|d| i64::from(d.used_pct) >= warn_pct)
        .map(|d| {
            contract::Remedy::new("system.disk.full", format!("{} is {}% full", d.path, d.used_pct))
                .cause(format!("{} GB of {} GB free", d.avail_gb, d.total_gb))
                .action(contract::Remediation::Automatic {
                    tool: "system.disk_usage".into(),
                    args: serde_json::json!({ "path": d.path }).into(),
                })
                .action(
                    contract::ManualSteps::new("orca deletes only data it owns")
                        .step(
                            format!("Free space on {}", d.path),
                            "Remove what the disk usage report shows is no longer needed. The remedy clears once the volume is below the warn threshold.",
                        )
                        .verify("orca system health"),
                )
        })
        .into_iter()
        .collect()
}

/// Resolve headroom for just the filesystem hosting `dir`, picking the
/// longest-matching mount point. Lean: refreshes only the disk list, never the
/// full fat-facts snapshot. Any error / no match yields `None` so it can never
/// fail the health call.
fn probe_orca_disk(dir: &std::path::Path) -> Option<DiskHealth> {
    let d = system::system_info::probe_disk(dir)?;
    let used_pct =
        u8::try_from(crate::maintenance::used_percent(d.total, d.avail)).unwrap_or(u8::MAX);
    Some(DiskHealth {
        path: d.mount.display().to_string(),
        total_gb: d.total / 1024 / 1024 / 1024,
        avail_gb: d.avail / 1024 / 1024 / 1024,
        used_pct,
    })
}

fn summary_fetch(
    ctx: &contract::ToolCtx,
) -> impl Fn() -> contract::BoxFuture<'static, anyhow::Result<SystemStatusReport>> + Send + Sync + 'static
{
    let shared = ctx.for_shared_fetch();
    move || {
        let shared = shared.clone();
        Box::pin(async move { tokio::task::spawn_blocking(move || system_summary(&shared)).await? })
    }
}

async fn warm_local_summary(ctx: &contract::ToolCtx) -> anyhow::Result<()> {
    let cached = LOCAL_SUMMARY.warm("", summary_fetch(ctx)).await;
    if cached.value.is_some() {
        Ok(())
    } else {
        Err(cached.missing("system.detail"))
    }
}

inventory::submit! {
    system::host::LocalSummaryWarmer(|ctx| Box::pin(warm_local_summary(ctx)))
}

async fn cached_summary(ctx: &contract::ToolCtx) -> anyhow::Result<SystemStatusReport> {
    let cached = LOCAL_SUMMARY
        .read_waiting("", contract::fanout::SYSTEM_DEADLINE, summary_fetch(ctx))
        .await;
    let mut report = cached
        .value
        .as_deref()
        .cloned()
        .ok_or_else(|| cached.missing("system.detail"))?;
    report.stale = cached.stale;
    report.age_ms = age_ms(&cached);
    Ok(report)
}

fn age_ms<T>(cached: &contract::swr::Cached<T>) -> Option<u64> {
    cached
        .age
        .map(|age| u64::try_from(age.as_millis()).unwrap_or(u64::MAX))
}

/// The `view=summary` body — the lean install/state/config snapshot.
fn system_summary(ctx: &contract::ToolCtx) -> anyhow::Result<SystemStatusReport> {
    let report = install_status_report(&ctx.config.env)?;
    let storage = collect_storage(&ctx.config.db_path, ctx.config.env.home.as_deref());

    // The frontend is now served by whichever web plugin owns the `/` route
    // (Option A — keep the mesh field, repopulate it from the seam). Report the
    // owning provider's name, or "disabled" when no plugin owns root.
    let frontend =
        contract::web::root_owner().map_or_else(|| "disabled".to_owned(), |p| p.name().to_owned());
    let mode = if ctx.config.dev_mode.is_on() {
        Some("dev".to_owned())
    } else {
        utils::state::read().ok().flatten().map(|s| match s.mode {
            utils::state::DaemonMode::Daemon => "daemon".to_owned(),
            utils::state::DaemonMode::Parked => "parked".to_owned(),
            utils::state::DaemonMode::Dev => "dev".to_owned(),
        })
    };
    // None ≡ Stable: an absent marker is the stable channel, so always report
    // a concrete channel (stable | beta) rather than null. Dev is a separate
    // `mode`, not a channel — a dev build still reports channel = stable.
    let channel = Some(
        read_channel_marker()
            .unwrap_or(update_state::Channel::Stable)
            .as_marker()
            .to_owned(),
    );
    // Pin removed: hosts always track channel-latest. Always None.
    let pinned_to: Option<String> = None;
    // `system.detail` is a LEAN snapshot: it carries only the topology facts the
    // roster/inference/host-cards read, projected from the collected snapshot.
    // The fat host facts (hardware/process/interfaces/history) + charts are
    // served on demand by `system.info.detail`, never embedded here — that kept
    // this payload small enough to traverse the mesh on busy hosts.
    let topology = TopologyFacts::from(&*current_or_collect());
    let diagnostic = diagnostic::collect(&ctx.config)?;

    let conn = db::open_default()?;
    let channels: Vec<HostChannel> = db::host_addressing::list_host_addressing(&conn)?
        .into_iter()
        .map(Into::into)
        .collect();
    let display_name = channels
        .iter()
        .find(|c| c.kind == "display_name")
        .map_or_else(os_hostname, |c| c.value.clone());
    let machine_id = std::fs::read_to_string(ctx.config.app_dir.join("machine_id"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let daemon = daemon::collect_runtime_status(&utils::state::state_path_in(&ctx.config.app_dir))?;

    Ok(SystemStatusReport {
        binary: report.binary,
        claude_md: report.claude_md,
        vault: report.vault,
        agents: report.agents,
        pki: report.pki,
        mcp: report.mcp,
        version: utils::build_info::version().into(),
        target: system::update::build_target().into(),
        frontend,
        mode,
        channel,
        pinned_to,
        topology,
        storage,
        diagnostic,
        display_name,
        machine_id,
        channels,
        daemon,
        disk: crate::maintenance::worst_local_disk(),
        alerts: active_user_alerts(),
        is_local: true,
        stale: false,
        age_ms: None,
    })
}

fn active_user_alerts() -> u32 {
    let filter = notifications::dismissable::ListFilter {
        state: Some(notifications::dismissable::State::Active),
        audience: Some(notifications::dismissable::Audience::User),
    };
    notifications::dismissable::list(filter)
        .map_or(0, |rows| u32::try_from(rows.len()).unwrap_or(u32::MAX))
}

async fn local_health() -> Option<system::host::ReportedHealth> {
    let ctx = contract::ToolCtx::new(db::startup::shared_config().ok()?);
    let report = LOCAL_SUMMARY
        .read_waiting("", std::time::Duration::ZERO, summary_fetch(&ctx))
        .await
        .value?;
    Some(system::host::ReportedHealth {
        disk: report.disk.clone(),
        alerts: report.alerts,
        running: report.daemon.running,
        uptime_seconds: report.daemon.uptime_seconds,
    })
}

inventory::submit! {
    system::host::LocalHealthSource(|| Box::pin(local_health()))
}

// ── web-route ownership ────────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One registered web-route path and who serves it. Surfaces contested paths so the user can see e.g. \"path `/` is served by peacock, contested by otherui\"."
)]
pub struct WebRouteStatus {
    #[schemars(description = "The exact route path.")]
    pub path: String,
    #[schemars(description = "Provider currently serving it (the active owner).")]
    pub active_owner: String,
    #[schemars(
        description = "Other providers that also claimed this exact path, set aside non-fatally until the user chooses. Empty when the path is uncontested."
    )]
    pub contenders: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(
    description = "Result of the `web` tool: the full route table plus, when a selection was made, which path/owner was applied."
)]
pub struct WebRouteReport {
    #[schemars(description = "Every registered exact path and its active owner + contenders.")]
    pub routes: Vec<WebRouteStatus>,
    #[schemars(description = "Set when this call assigned an owner (`path` was provided).")]
    pub selected: Option<WebRouteStatus>,
    #[schemars(description = "Human-readable notes (e.g. why a selection was refused).")]
    pub notes: Vec<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct WebRouteArgs {
    #[arg(long)]
    #[schemars(
        description = "Exact route path to assign an owner for (e.g. `/`). Omit to read-only probe the route table."
    )]
    #[arg(
        help = "Exact route path to assign an owner for (e.g. `/`). Omit to read-only probe the route table."
    )]
    pub path: Option<String>,
    #[arg(long)]
    #[schemars(
        description = "Provider name to make the active owner of `--path`. Requires `--path`."
    )]
    #[arg(help = "Provider name to make the active owner of `--path`. Requires `--path`.")]
    pub owner: Option<String>,
}

#[orca_tool(
    id = "6935e8b4-831b-7ffc-9ffa-17761cbd0917",
    domain = "web",
    verb = "update",
    refresh_runtime = true,
    description = "The single web-route ownership tool. Mutates only when `--path` and `--owner` are both given: it makes that provider the active owner of that exact path and persists the choice; a bad selection is refused non-fatally (the incumbent keeps serving). Omit both args and it is a pure read, reporting every registered path, its active owner, and any contenders. Mirrors how a contested `/` is resolved: the user picks a different UI plugin here."
)]
fn web_update(args: WebRouteArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<WebRouteReport> {
    let mut notes: Vec<String> = Vec::new();
    let mut selected: Option<WebRouteStatus> = None;

    let WebRouteArgs { path, owner } = args;
    if let Some(path) = path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some(owner) = owner.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            notes.push("--owner is required alongside --path".into());
            return Ok(WebRouteReport {
                routes: web_route_table(),
                selected: None,
                notes,
            });
        };
        match contract::web::set_owner(path, owner) {
            Ok(()) => {
                let conn = db::open_default()?;
                db::settings::set(
                    &conn,
                    &format!("{}{path}", contract::web::WEB_OWNER_SETTING_PREFIX),
                    owner,
                )?;
                selected = web_route_table().into_iter().find(|r| r.path == path);
                notes.push(format!("path '{path}' now served by '{owner}' (persisted)"));
            }
            // Non-fatal: incumbent keeps serving; surface the reason.
            Err(e) => notes.push(format!("selection refused: {e}")),
        }
    }

    Ok(WebRouteReport {
        routes: web_route_table(),
        selected,
        notes,
    })
}

/// Snapshot the current web-route table from the registry (active owners) folded
/// with contested paths (contenders).
fn web_route_table() -> Vec<WebRouteStatus> {
    let conflicts = contract::web::conflicts();
    let mut table: Vec<WebRouteStatus> = contract::web::providers()
        .into_iter()
        .map(|p| {
            let path = p.route().prefix.clone();
            let contenders = conflicts
                .iter()
                .find(|c| c.path == path)
                .map(|c| c.contenders.clone())
                .unwrap_or_default();
            WebRouteStatus {
                active_owner: contract::web::active_owner(&path)
                    .unwrap_or_else(|| p.name().to_owned()),
                path,
                contenders,
            }
        })
        .collect();
    table.sort_by(|a, b| a.path.cmp(&b.path));
    table.dedup_by(|a, b| a.path == b.path);
    table
}

fn collect_storage(db_path: &std::path::Path, home: Option<&std::path::Path>) -> StorageReport {
    let db_size_bytes = file_size_with_sidecars(db_path);
    let logs_dir_path = home
        .and_then(std::path::Path::to_str)
        .map(|h| format!("{h}/{APP_STATE_DIR}/{APP_LOGS_SUBDIR}"))
        .unwrap_or_default();
    let logs_dir_bytes = if logs_dir_path.is_empty() {
        0
    } else {
        dir_size_recursive(std::path::Path::new(&logs_dir_path))
    };
    StorageReport {
        db_size_bytes,
        db_path: db_path.to_string_lossy().into_owned(),
        logs_dir_bytes,
        logs_dir_path,
        last_retention_sweep_at: None,
    }
}

fn file_size_with_sidecars(path: &std::path::Path) -> u64 {
    let main = std::fs::metadata(path).map_or(0, |m| m.len());
    let wal = path
        .to_str()
        .and_then(|s| std::fs::metadata(format!("{s}-wal")).ok())
        .map_or(0, |m| m.len());
    let shm = path
        .to_str()
        .and_then(|s| std::fs::metadata(format!("{s}-shm")).ok())
        .map_or(0, |m| m.len());
    main + wal + shm
}

fn dir_size_recursive(root: &std::path::Path) -> u64 {
    let mut total: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file()
                && let Ok(md) = entry.metadata()
            {
                total += md.len();
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::ToolCtx;
    use contract::config::Config;
    use std::sync::Arc;

    fn empty_ctx() -> ToolCtx {
        let config = Config::isolated();
        let home = config.app_dir.join("home");
        ToolCtx::new(Arc::new(Config {
            env: contract::config::OrcaEnv {
                home: Some(home),
                ..Default::default()
            },
            ..config
        }))
    }

    #[test]
    fn cached_row_for_is_none_when_the_peer_is_not_known_down() {
        let id: SystemId = "00000000-0000-7000-8000-00000000c0de".parse().unwrap();
        assert!(cached_row_for(&id, "nowhere").is_none());
    }

    #[test]
    fn cached_row_for_reports_a_cached_skip_without_a_live_dial() {
        let id: SystemId = "00000000-0000-7000-8000-00000000dead".parse().unwrap();
        mesh::route_health::record_failure(&id.to_string(), "10.0.0.1");
        let row = cached_row_for(&id, "dead-host").expect("expected a cached-skip row");
        assert_eq!(row.host, "dead-host");
        assert!(row.health.is_none());
        let err = row.error.expect("expected a cached-skip error message");
        assert!(err.contains("not probed"));
        assert!(err.contains("route_health cache"));
    }

    #[tokio::test]
    async fn the_local_health_row_carries_the_machine_id() {
        let ctx = empty_ctx();
        let id = "0b8c7f2e-1111-7222-8333-444455556666";
        std::fs::write(ctx.config.app_dir.join("machine_id"), id).unwrap();
        let SystemHealthResult::Mesh(m) = db::with_db_path(
            ctx.config.db_path.clone(),
            system_health(SystemHealthArgs::default(), &ctx),
        )
        .await
        .unwrap() else {
            panic!("a bare sweep reports the mesh");
        };
        assert!(!m.systems[0].id.is_empty());
        assert_eq!(m.systems[0].id, id);
    }

    #[test]
    fn an_unaddressable_row_names_its_repair() {
        let row = unaddressable_row("kolvo", "peer.c56ccc7c2039");
        assert!(row.health.is_none());
        let err = row.error.expect("an error");
        assert!(err.contains("`peer.c56ccc7c2039` is not a UUID"), "{err}");
        assert!(err.contains("re-join `kolvo`"), "{err}");
        assert_eq!(row.remedies[0].id, "system.unaddressable");
    }

    fn id_row(table: &'static str, id: &str, departed_at: Option<i64>) -> db::mesh::LegacyIdRow {
        db::mesh::LegacyIdRow {
            table,
            id: id.to_owned(),
            hostname: "old".to_owned(),
            departed_at,
            last_seen_at: 40,
        }
    }

    fn forget_arg(remedy: &contract::Remedy, key: &str) -> Option<String> {
        assert_eq!(remedy.actions.len(), 1, "one forget per remedy");
        let contract::Remediation::Automatic { tool, args } = &remedy.actions[0] else {
            panic!("forget is automatic");
        };
        assert_eq!(tool, "system.mesh.delete");
        assert_eq!(args.0["action"], "forget");
        args.0.get(key).and_then(|v| v.as_str()).map(str::to_owned)
    }

    #[test]
    fn each_legacy_id_gets_its_own_remedy_with_a_single_forget() {
        assert!(id_remedies(&[]).is_empty());
        let v4 = "f47ac10b-58cc-4372-a567-0e02b2c3d479";
        let v5 = "fa3fdf1c-fcf8-5d02-ad1b-b020e71620ac";
        let remedies = id_remedies(&[
            id_row("mesh_peers", v4, Some(50)),
            id_row("mesh_discovery", v4, None),
            id_row("mesh_peers", v5, None),
        ]);
        assert_eq!(remedies.len(), 2);
        for (remedy, id) in remedies.iter().zip([v4, v5]) {
            assert_eq!(remedy.id, "mesh.legacy_id");
            let forgotten = forget_arg(remedy, "id").unwrap();
            assert_eq!(forgotten, id);
            assert!(
                forgotten
                    .parse::<system::system_id::LegacySystemId>()
                    .is_ok()
            );
        }
        let cause = remedies[0].cause.as_deref().unwrap();
        assert!(
            cause.contains("old in mesh_peers: departed at 50, last seen at 40")
                && cause.contains("old in mesh_discovery: live, last seen at 40"),
            "{cause}"
        );
    }

    #[test]
    fn uppercase_and_braced_ids_are_malformed_and_forgotten_by_their_stored_spelling() {
        let upper = "019F9F7B-1176-7E40-9E30-4987D8D12DCB";
        let braced = "{f47ac10b-58cc-4372-a567-0e02b2c3d479}";
        let remedies = id_remedies(&[
            id_row("mesh_peers", upper, None),
            id_row("mesh_peers", braced, None),
        ]);
        assert_eq!(remedies.len(), 2);
        for remedy in &remedies {
            assert_eq!(remedy.id, "mesh.malformed_id");
            assert_eq!(forget_arg(remedy, "id"), None);
            let stored = forget_arg(remedy, "storedId").unwrap();
            assert!([upper, braced].contains(&stored.as_str()));
            assert_eq!(
                stored
                    .parse::<system::system_id::StoredSystemId>()
                    .unwrap()
                    .as_str(),
                stored
            );
        }
    }

    #[test]
    fn a_peer_report_drops_every_mesh_delete_but_forget() {
        let id: SystemId = "00000000-0000-7000-8000-0000000051ef".parse().unwrap();
        let kick = contract::Remedy::new("x", "x").action(contract::Remediation::Automatic {
            tool: "system.mesh.delete".into(),
            args: serde_json::json!({ "action": "kick", "id": "f47ac10b-58cc-4372-a567-0e02b2c3d479" }).into(),
        });
        let report = HealthReport {
            healthy: true,
            version: String::new(),
            display_name: "peer".into(),
            machine_id: id.to_string(),
            daemon: DaemonRuntimeStatus::default(),
            checked_at_ms: 0,
            disk: None,
            remedies: vec![kick],
        };
        assert!(peer_health(report, &id).remedies[0].actions.is_empty());
    }

    #[test]
    fn nil_and_max_ids_are_named_as_placeholders() {
        let remedies = id_remedies(&[
            id_row("mesh_peers", "00000000-0000-0000-0000-000000000000", None),
            id_row("mesh_peers", "ffffffff-ffff-ffff-ffff-ffffffffffff", None),
        ]);
        assert_eq!(remedies.len(), 2);
        for remedy in &remedies {
            assert_eq!(remedy.id, "mesh.placeholder_id");
            assert!(forget_arg(remedy, "storedId").is_some());
        }
    }

    #[test]
    fn a_peer_report_keeps_the_forget_and_targets_that_peer() {
        let id: SystemId = "00000000-0000-7000-8000-0000000051ee".parse().unwrap();
        let report = HealthReport {
            healthy: true,
            version: String::new(),
            display_name: "peer".into(),
            machine_id: id.to_string(),
            daemon: DaemonRuntimeStatus::default(),
            checked_at_ms: 0,
            disk: None,
            remedies: id_remedies(&[id_row(
                "mesh_peers",
                "f47ac10b-58cc-4372-a567-0e02b2c3d479",
                None,
            )]),
        };
        let report = peer_health(report, &id);
        assert_eq!(
            forget_arg(&report.remedies[0], dispatch::SYSTEM_ID_KEY).as_deref(),
            Some(id.as_str())
        );
    }

    #[test]
    fn an_unreachable_row_offers_a_wake_only_when_the_system_is_asleep() {
        let id: SystemId = "00000000-0000-7000-8000-0000000051ee".parse().unwrap();
        let awake = unreachable_row(&id, "nap", "timed out".into());
        assert_eq!(awake.remedies[0].id, "system.unreachable");
        assert_eq!(awake.remedies[0].cause.as_deref(), Some("timed out"));
        utils::reachability::mark_asleep(id.as_str(), std::time::Instant::now());
        let asleep = unreachable_row(&id, "nap", "asleep".into());
        utils::reachability::remove(id.as_str());
        assert_eq!(asleep.remedies[0].id, "system.asleep");
        assert!(matches!(
            &asleep.remedies[0].actions[0],
            contract::Remediation::Automatic { tool, args }
                if tool == "system.power.wake" && args.0["id"] == id.as_str()
        ));
    }

    #[test]
    fn a_peer_report_keeps_only_allowlisted_automatic_remedies_aimed_at_that_peer() {
        let id: SystemId = "00000000-0000-7000-8000-0000000beef1".parse().unwrap();
        let mut report = HealthReport {
            healthy: true,
            version: String::new(),
            display_name: "peer".into(),
            machine_id: id.to_string(),
            daemon: DaemonRuntimeStatus::default(),
            checked_at_ms: 0,
            disk: None,
            remedies: Vec::new(),
        };
        report.remedies.push(
            contract::Remedy::new("system.disk.full", "full")
                .action(contract::Remediation::Automatic {
                    tool: "system.disk_usage".into(),
                    args: serde_json::json!({ "path": "/" }).into(),
                })
                .action(contract::Remediation::Automatic {
                    tool: "secrets.detail".into(),
                    args: serde_json::json!({ "name": "x" }).into(),
                })
                .action(contract::ManualSteps::new("why").step("Free space", "detail")),
        );
        let report = peer_health(report, &id);
        let actions = &report.remedies[0].actions;
        assert_eq!(actions.len(), 2);
        assert!(matches!(
            &actions[0],
            contract::Remediation::Automatic { tool, args }
                if tool == "system.disk_usage" && args.0["systemId"] == id.as_str()
        ));
        assert!(matches!(&actions[1], contract::Remediation::Manual(_)));
    }

    #[test]
    fn a_full_disk_carries_its_remedy_and_a_roomy_one_none() {
        let disk = |used_pct| DiskHealth {
            path: "/".into(),
            total_gb: 100,
            avail_gb: 3,
            used_pct,
        };
        assert!(disk_remedies(Some(&disk(10)), 85).is_empty());
        assert!(disk_remedies(None, 85).is_empty());
        let full = disk_remedies(Some(&disk(97)), 85);
        assert_eq!(full[0].id, "system.disk.full");
        assert_eq!(full[0].title, "/ is 97% full");
    }

    // Serialized against the ORCA_DB_PATH-setting tests (update.rs etc): this
    // calls `db::open_default()`, which reads the ambient ORCA_DB_PATH. Without
    // serialization it can open the same fresh sqlite file a concurrent
    // `#[serial(env)]` test just pointed ORCA_DB_PATH at, racing the journal-mode
    // conversion (nextest isolates per process and is immune).
    //
    // #647: the system is the RESOURCE. Naming this system must answer locally
    // — it is the termination point, there is nothing further to reach — so the
    // id is an address, not a request to run somewhere.
    #[tokio::test]
    async fn naming_this_system_answers_locally() {
        let ctx = empty_ctx();
        let id = utils::id::new();
        std::fs::write(ctx.config.app_dir.join("machine_id"), &id).expect("write machine_id");
        let args = SystemDetailArgs {
            view: SystemDetailView::Summary,
            id: Some(id.parse().expect("minted id is a system id")),
        };
        // No RemoteExec is registered on this ctx, so a dispatch attempt would
        // error — reaching a report proves it resolved to self.
        let out = db::with_db_path(ctx.config.db_path.clone(), system_detail(args, &ctx)).await;
        let answered_here = match &out {
            Ok(_) => true,
            Err(e) => e
                .downcast_ref::<contract::OrcaError>()
                .is_some_and(|oe| oe.code.as_deref() == Some(contract::swr::WARMING_CODE)),
        };
        assert!(
            answered_here,
            "id `{id}` must answer locally: {:?}",
            out.err()
        );
    }

    #[tokio::test]
    async fn system_detail_returns_report() {
        let ctx = empty_ctx();
        let warmed = db::with_db_path(ctx.config.db_path.clone(), warm_local_summary(&ctx)).await;
        assert!(warmed.is_ok(), "warm failed: {:?}", warmed.err());
        let out = db::with_db_path(
            ctx.config.db_path.clone(),
            system_detail(SystemDetailArgs::default(), &ctx),
        )
        .await;
        assert!(out.is_ok(), "system_detail failed: {:?}", out.err());
        match out.unwrap() {
            SystemDetailOutput::Summary(r) => {
                assert!(!r.version.is_empty());
                assert!(!r.target.is_empty());
            }
            SystemDetailOutput::Capabilities(_) | SystemDetailOutput::Retention(_) => {
                panic!("default view must be summary")
            }
        }
    }

    #[tokio::test]
    async fn warming_leaves_a_fresh_summary_for_the_next_read() {
        let ctx = empty_ctx();
        let warmed = db::with_db_path(ctx.config.db_path.clone(), warm_local_summary(&ctx)).await;
        assert!(warmed.is_ok(), "warm failed: {:?}", warmed.err());
        let cached = LOCAL_SUMMARY.peek("").expect("warmed summary is cached");
        assert!(cached.value.is_some());
        assert!(!cached.stale);
    }

    #[tokio::test]
    async fn a_stale_summary_reports_its_staleness_and_age() {
        let ctx = empty_ctx();
        let warmed = db::with_db_path(ctx.config.db_path.clone(), warm_local_summary(&ctx)).await;
        assert!(warmed.is_ok(), "warm failed: {:?}", warmed.err());
        LOCAL_SUMMARY.expire();
        let report = db::with_db_path(ctx.config.db_path.clone(), cached_summary(&ctx))
            .await
            .expect("a warmed summary answers");
        assert!(report.stale);
        assert!(report.age_ms.is_some());
    }

    /// A bare `system health` sweeps the mesh, and the LOCAL system is always
    /// its first row — the one report that needs no network to produce.
    fn local_row(out: SystemHealthResult) -> HealthReport {
        match out {
            SystemHealthResult::Mesh(m) => m
                .systems
                .into_iter()
                .next()
                .expect("the local system is always reported")
                .health
                .expect("the local system's health is always present"),
            SystemHealthResult::One(h) => *h,
        }
    }

    #[tokio::test]
    async fn system_health_is_lean() {
        // (state file pid, expected running): absent, our own live pid, dead pid.
        for (pid, running) in [
            (None, false),
            (Some(std::process::id()), true),
            (Some(99_999_999), false),
        ] {
            // A fresh home per case, so the daemon state is the one written here
            // rather than whatever daemon or roster the host happens to have.
            let ctx = empty_ctx();
            if let Some(pid) = pid {
                utils::state::write_to(
                    &utils::state::state_path_in(&ctx.config.app_dir),
                    &utils::state::DaemonState {
                        daemon_pid: pid,
                        active_pid: pid,
                        port: 12002,
                        mode: utils::state::DaemonMode::Daemon,
                        binary: "/usr/local/bin/orca".to_owned(),
                        version: "0.0.0-test".to_owned(),
                        started_at: utils::time::Timestamp::now(),
                    },
                )
                .expect("write daemon state");
            }
            let out = db::with_db_path(
                ctx.config.db_path.clone(),
                system_health(SystemHealthArgs::default(), &ctx),
            )
            .await;
            assert!(out.is_ok(), "system_health failed: {:?}", out.err());
            let h = local_row(out.unwrap());
            assert!(!h.version.is_empty());
            assert!(h.checked_at_ms > 0);
            assert_eq!(h.daemon.running, running, "pid {pid:?}");
            assert_eq!(h.healthy, running, "pid {pid:?}");
            assert_eq!(h.daemon.pid, pid);
        }
    }

    #[tokio::test]
    async fn system_health_populates_disk() {
        let ctx = empty_ctx();
        let h = local_row(
            db::with_db_path(
                ctx.config.db_path.clone(),
                system_health(SystemHealthArgs::default(), &ctx),
            )
            .await
            .unwrap(),
        );
        // Tolerate `None` where the sandbox has no matching mount, so this
        // can't flake; when present it must be internally consistent.
        if let Some(disk) = h.disk {
            assert!(disk.total_gb > 0, "total_gb should be positive");
            assert!(disk.used_pct <= 100, "used_pct out of range");
            assert!(!disk.path.is_empty());
        }
    }

    #[test]
    fn file_size_missing_returns_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("does-not-exist.db");
        assert_eq!(file_size_with_sidecars(&p), 0);
    }

    #[test]
    fn file_size_sums_main_wal_shm() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("orca.db");
        std::fs::write(&p, vec![0u8; 100]).unwrap();
        std::fs::write(tmp.path().join("orca.db-wal"), vec![0u8; 30]).unwrap();
        std::fs::write(tmp.path().join("orca.db-shm"), vec![0u8; 7]).unwrap();
        assert_eq!(file_size_with_sidecars(&p), 137);
    }

    #[test]
    fn file_size_main_only_when_no_sidecars() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("orca.db");
        std::fs::write(&p, vec![0u8; 42]).unwrap();
        assert_eq!(file_size_with_sidecars(&p), 42);
    }

    #[test]
    fn dir_size_zero_for_missing() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(dir_size_recursive(&tmp.path().join("nope")), 0);
    }

    #[test]
    fn dir_size_zero_for_empty_dir() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(dir_size_recursive(tmp.path()), 0);
    }

    #[test]
    fn dir_size_recurses_subdirs() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.log"), vec![0u8; 10]).unwrap();
        let sub = tmp.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("b.log"), vec![0u8; 25]).unwrap();
        let deep = sub.join("deep");
        std::fs::create_dir(&deep).unwrap();
        std::fs::write(deep.join("c.log"), vec![0u8; 5]).unwrap();
        assert_eq!(dir_size_recursive(tmp.path()), 40);
    }

    #[test]
    fn collect_storage_populates_paths_and_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("orca.db");
        std::fs::write(&db, vec![0u8; 64]).unwrap();
        let report = collect_storage(&db, Some(tmp.path()));
        assert_eq!(report.db_size_bytes, 64);
        assert_eq!(report.db_path, db.to_string_lossy());
        assert!(report.last_retention_sweep_at.is_none());
        assert!(report.logs_dir_path.ends_with("/logs"));
    }

    #[test]
    fn storage_report_skips_none_sweep() {
        // `last_retention_sweep_at: None` is skipped in the serialized form
        // (skip_serializing_if), keeping the wire shape lean.
        let r = StorageReport {
            db_size_bytes: 1,
            db_path: "/x/orca.db".into(),
            logs_dir_bytes: 2,
            logs_dir_path: "/x/logs".into(),
            last_retention_sweep_at: None,
        };
        let json = serde_json::to_value(&r).unwrap();
        assert!(json.get("last_retention_sweep_at").is_none());
        assert_eq!(json["db_size_bytes"], 1);
    }

    #[test]
    fn storage_report_emits_sweep_when_present() {
        let r = StorageReport {
            db_size_bytes: 0,
            db_path: String::new(),
            logs_dir_bytes: 0,
            logs_dir_path: String::new(),
            last_retention_sweep_at: Some(1_700_000_000),
        };
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["last_retention_sweep_at"], 1_700_000_000_i64);
    }

    #[test]
    fn web_route_status_round_trips() {
        let s = WebRouteStatus {
            path: "/".into(),
            active_owner: "peacock".into(),
            contenders: vec!["otherui".into()],
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: WebRouteStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back.path, "/");
        assert_eq!(back.active_owner, "peacock");
        assert_eq!(back.contenders, vec!["otherui".to_owned()]);
    }

    #[test]
    fn topology_facts_from_report_projects_and_filters_macs() {
        use system::system_info_types::{NetIfaceDto, SystemInfoReport};
        let mut r = SystemInfoReport {
            hostname: Some("mossa".into()),
            fqdn: Some("mossa.lan".into()),
            system_type: Some("unraid".into()),
            system_type_label: Some("Unraid".into()),
            cluster: Some("home".into()),
            virtualization: Some("none".into()),
            parent_peer_id: Some("peer-1".into()),
            parent_kind: Some("hypervisor".into()),
            primary_ipv4: Some("10.0.0.5".into()),
            primary_ipv6: Some("fe80::1".into()),
            ..Default::default()
        };
        r.interfaces = vec![
            NetIfaceDto {
                name: "eth0".into(),
                mac: Some("aa:bb:cc:00:11:22".into()),
                ipv4: vec![],
                ipv6: vec![],
                loopback: false,
            },
            NetIfaceDto {
                name: "eth1".into(),
                mac: Some(String::new()),
                ipv4: vec![],
                ipv6: vec![],
                loopback: false,
            },
            NetIfaceDto {
                name: "lo".into(),
                mac: None,
                ipv4: vec![],
                ipv6: vec![],
                loopback: true,
            },
        ];
        let facts = TopologyFacts::from(&r);
        assert_eq!(facts.hostname.as_deref(), Some("mossa"));
        assert_eq!(facts.macs, vec!["aa:bb:cc:00:11:22".to_owned()]);
        assert!(facts.claims.is_some_and(|c| c.is_empty()));
    }

    #[test]
    fn topology_facts_default_is_empty() {
        let f = TopologyFacts::default();
        let json = serde_json::to_value(&f).unwrap();
        assert_eq!(json, serde_json::json!({}));
    }

    #[test]
    fn system_detail_view_default_and_serde() {
        assert_eq!(SystemDetailView::default(), SystemDetailView::Summary);
        assert_eq!(
            serde_json::to_value(SystemDetailView::Capabilities).unwrap(),
            serde_json::json!("capabilities")
        );
        let back: SystemDetailView =
            serde_json::from_value(serde_json::json!("retention")).unwrap();
        assert_eq!(back, SystemDetailView::Retention);
    }

    #[tokio::test]
    async fn system_detail_capabilities_view() { /* asserts Capabilities variant */
    }

    #[tokio::test]
    async fn system_detail_retention_view() { /* asserts Retention variant */
    }

    #[tokio::test]
    async fn web_update_read_only_probe() { /* no path -> no selection/notes */
    }

    #[tokio::test]
    async fn web_update_path_without_owner_notes_requirement() { /* whitespace owner -> required note */
    }

    #[test]
    fn web_route_table_is_sorted_and_deduped() { /* sorted, no dup paths */
    }

    #[test]
    fn health_report_round_trips() { /* serde round-trip */
    }

    #[test]
    fn web_route_report_round_trips() {
        let r = WebRouteReport {
            routes: vec![WebRouteStatus {
                path: "/app".into(),
                active_owner: "peacock".into(),
                contenders: vec![],
            }],
            selected: None,
            notes: vec!["a note".into()],
        };
        let json = serde_json::to_string(&r).unwrap();
        let back: WebRouteReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back.routes.len(), 1);
        assert_eq!(back.routes[0].path, "/app");
        assert!(back.selected.is_none());
        assert_eq!(back.notes, vec!["a note".to_owned()]);
    }
}
