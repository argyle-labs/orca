use system::system_info_types::TopologyFacts;

use crate::daemon::{self, DaemonRuntimeStatus};
use crate::diagnostic::{self, DoctorEntry};
use crate::install_status::{BinaryStatus, PkiStatus, VaultStatus, install_status_report};
use backup::retention_tools::{RetentionListOutput, retention_list_view};
use contract::agent_host::AgentHostStatus;
use contract::config::{APP_LOGS_SUBDIR, APP_STATE_DIR};
use contract::paging::{Page, PageParams};
use contract::resource::SubList;
use mesh::systems::SystemKey;
use orca::tool_registry::resource::{SubListArgs, SubListTool};
use system::capability_tools::CapabilityListOutput;
use system::host::{HostChannel, os_hostname};
use system::system_id::SystemId;
use system::system_info::current;
use system::update_state::{self, read_channel_marker};

#[orca::object(
    aliases = camel,
    verbatim,
    description = "Storage footprint snapshot — surfaces orca.db and log-dir sizes so operators can spot bloat. Per project_db_size_and_retention: orca.db stays small, logs go to files with size+retention.",
)]
pub struct StorageReport {
    #[orca(description = "Size of `orca.db` (including SQLite WAL/SHM if alongside) in bytes.")]
    pub db_size_bytes: u64,
    pub db_path: String,
    #[orca(description = "Recursive size of `{home}/.orca/logs/` in bytes.")]
    pub logs_dir_bytes: u64,
    pub logs_dir_path: String,
    #[orca(
        optional,
        description = "When the last retention sweep ran. `None` until the sweep job lands."
    )]
    pub last_retention_sweep_at: Option<utils::time::Timestamp>,
}

#[orca::object(aliases = camel, verbatim, no_debug)]
pub struct SystemStatusReport {
    pub binary: BinaryStatus,
    pub vault: VaultStatus,
    pub pki: PkiStatus,
    pub agent_hosts: Vec<AgentHostStatus>,

    #[orca(description = "Orca version from `utils::build_info::version()`.")]
    pub version: String,
    #[orca(description = "Build target triple of this binary (e.g. `aarch64-apple-darwin`).")]
    pub target: String,
    #[orca(
        description = "\"embedded\" when this binary was built with the `ui` feature on, \"disabled\" otherwise."
    )]
    pub frontend: String,
    #[orca(
        optional,
        description = "Daemon operating mode: \"daemon\" | \"parked\" | \"dev\". `None` when the state file is absent (binary not running as the registered daemon)."
    )]
    pub mode: Option<String>,
    #[orca(
        optional,
        description = "Release channel marker (`stable` | `beta`). `None` when no channel marker has been written. (Legacy `rc`/`prerelease` markers read as `beta`; a legacy `dev` marker reads as `stable`.)"
    )]
    pub channel: Option<String>,
    #[orca(
        optional,
        description = "Active version pin if any (`orca system update pin set`)."
    )]
    pub pinned_to: Option<String>,
    #[orca(
        description = "Lean topology facts for roster/inference/host-card rendering. It stays small enough to traverse the mesh and never dials on a read path."
    )]
    pub topology: TopologyFacts,
    #[orca(description = "orca.db + logs dir footprint. Used by UI host drawer + alerts.")]
    pub storage: StorageReport,
    #[orca(
        description = "Doctor entries (ok/warn/error) covering vault, agents, logs dir, memory root, and auth config. Was a standalone `system.diagnostic` tool; folded in here per the flat-namespace consolidation."
    )]
    pub diagnostic: Vec<DoctorEntry>,
    #[orca(
        description = "Operator-visible host name (from the `display_name` addressing channel, falling back to OS `hostname`)."
    )]
    pub display_name: String,
    #[orca(description = "Stable machine identifier persisted to `~/.orca/machine_id`.")]
    pub machine_id: String,
    #[orca(
        description = "Every addressing channel for this host (LAN, Tailscale, manual overrides, etc.). Was `system.host.detail.channels`."
    )]
    pub channels: Vec<HostChannel>,
    #[orca(
        description = "Runtime snapshot of the orca daemon: running / pid / port / uptime_seconds. The `mode` and `version` of the running daemon are sourced into the parent fields above."
    )]
    pub daemon: DaemonRuntimeStatus,
    #[orca(
        optional,
        description = "Fullest local volume with its tone under this system's own `disk.guard` free-space thresholds."
    )]
    pub disk: Option<DiskPressure>,
    #[orca(
        default,
        description = "Active user-audience notifications on this system."
    )]
    pub alerts: u32,
    #[orca(
        default,
        description = "True when the system answering is the one the caller is connected to; false when the report was fetched from another system over the mesh."
    )]
    pub is_local: bool,
    #[orca(
        default,
        skip_if = "std::ops::Not::not",
        description = "True when this report was served from cache past its freshness window; a refresh is already running."
    )]
    pub stale: bool,
    #[orca(
        optional,
        description = "Milliseconds since this report was collected."
    )]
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

#[orca::object(
    args,
    copy,
    eq,
    default,
    description = "Which lean, read-only facet `system.detail` reports. All are cheap (local DB / on-disk state only) and never dial."
)]
pub enum SystemDetailView {
    #[default]
    #[orca(description = "The lean install/state/config snapshot (default).")]
    Summary,
    #[orca(description = "The per-host capability registry.")]
    Capabilities,
    #[orca(
        description = "Resolved retention policy (was `system.retention_get`/`retention_list`)."
    )]
    Retention,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct SystemDetailArgs {
    #[arg(long, value_enum, default_value = "summary")]
    #[orca(default)]
    #[orca(description = "Which facet to report. Defaults to `summary`.")]
    pub view: SystemDetailView,
    #[arg(long)]
    #[orca(
        description = "Report on ONE system, by its id (the stable `machineId` UUID). Omit to report on this system.\n\nThe system is the RESOURCE, never a host selector: this names the thing being asked about and orca resolves it to a route internally. A caller never says *where* to run (#647)."
    )]
    pub id: Option<SystemId>,
}

#[orca::object(
    description = "Lean host liveness and identity: daemon state, machine id, version and disk."
)]
pub struct HealthReport {
    #[orca(description = "True when the orca daemon is running on this host.")]
    pub healthy: bool,
    #[orca(description = "Orca version from `utils::build_info::version()`.")]
    pub version: String,
    #[orca(
        description = "Operator-visible host name (display_name channel, falling back to OS hostname)."
    )]
    pub display_name: String,
    #[orca(description = "Stable machine identifier persisted to `~/.orca/machine_id`.")]
    pub machine_id: String,
    #[orca(description = "Runtime snapshot: running / pid / port / uptime_seconds.")]
    pub daemon: DaemonRuntimeStatus,
    #[orca(description = "Unix epoch milliseconds this probe was taken.")]
    pub checked_at_ms: i64,
    #[orca(
        description = "Headroom of the filesystem hosting `~/.orca`. `None` when the probe fails or no mount matches — a disk probe error never fails the health call, and older decoders ignore the field."
    )]
    pub disk: Option<DiskHealth>,
    #[orca(
        description = "Request latency, database lock wait, and plugin restarts measured by this daemon. `None` from systems that do not measure it."
    )]
    pub latency: Option<crate::daemon_latency::DaemonLatency>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "What on this system needs attention, and the fixes."
    )]
    pub remedies: Vec<contract::Remedy>,
}

#[orca::object(
    description = "Disk headroom for the filesystem hosting `~/.orca`, so a near-full host or CI runner is visible over `--peer` before it wedges."
)]
pub struct DiskHealth {
    #[orca(description = "Mount point of the filesystem hosting `~/.orca`.")]
    pub path: String,
    pub total_gb: u64,
    pub avail_gb: u64,
    #[orca(description = "Percent used, round((total-avail)/total*100); 0 when total is 0.")]
    pub used_pct: u8,
}

pub use system::host::{DiskPressure, DiskTone};

#[orca::object(
    verbatim,
    description = "Untagged so the default `view=summary` serializes as a bare `SystemStatusReport` — preserving every existing wire decoder (the mesh `peer_detail` cache decodes `SystemStatusReport` straight from a `{}` call)."
)]
#[orca(untagged)]
pub enum SystemDetailOutput {
    Summary(Box<SystemStatusReport>),
    Capabilities(CapabilityListOutput),
    Retention(RetentionListOutput),
}

static REMOTE_DETAIL: std::sync::LazyLock<contract::swr::Swr<SystemDetailOutput>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::per_system(mesh::peer_info::HOST_STATUS_TTL));

static LOCAL_SUMMARY: std::sync::LazyLock<contract::swr::Swr<SystemStatusReport>> =
    std::sync::LazyLock::new(|| {
        contract::swr::Swr::new(mesh::peer_info::HOST_STATUS_TTL).kept_while_idle()
    });

#[orca::object(plain, sublist_of = "systems/status")]
#[derive(Debug, Clone, Copy)]
pub struct SystemStatus;

const FACETS: [SystemDetailView; 3] = [
    SystemDetailView::Summary,
    SystemDetailView::Capabilities,
    SystemDetailView::Retention,
];

impl SubList for SystemStatus {
    type Of = mesh::MeshInstance;
    type Item = SystemDetailOutput;
    const READ_ROLE: &'static str = "any";

    fn list(
        key: SystemKey,
        page: PageParams,
        ctx: &contract::ToolCtx,
    ) -> utils::BoxFuture<'_, anyhow::Result<Page<SystemDetailOutput>>> {
        Box::pin(async move {
            let mut facets = Vec::with_capacity(FACETS.len());
            for view in FACETS {
                let args = SystemDetailArgs {
                    view,
                    id: Some(key.id.clone()),
                };
                facets.push(system_detail(args, ctx).await?);
            }
            Ok(Page::from_slice(facets, &page))
        })
    }
}

async fn remote_facet(
    id: &str,
    view: SystemDetailView,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SystemDetailOutput> {
    let args = SubListArgs {
        key: SystemKey {
            id: id.parse()?,
            wipe: None,
        },
        cursor: None,
        limit: None,
    };
    let page = dispatch::cli::exec_remote::<SubListTool<SystemStatus>>(id, args, ctx).await?;
    let at = FACETS.iter().position(|f| *f == view).unwrap_or_default();
    page.items
        .into_iter()
        .nth(at)
        .ok_or_else(|| anyhow::anyhow!("{id} reported no {view:?} facet"))
}

pub(crate) async fn system_detail(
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
                async move { remote_facet(&id, view, &ctx).await }
            })
            .await;
        let mut out = cached
            .value
            .as_deref()
            .ok_or_else(|| cached.missing("systems.status.list"))?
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

fn is_self(id: &str, local: &HealthReport) -> bool {
    id.eq_ignore_ascii_case(&local.machine_id)
}

fn names_this_system(id: &str, ctx: &contract::ToolCtx) -> anyhow::Result<bool> {
    system::host_identity::try_machine_id().map_or_else(
        || addresses_this_system(id, ctx),
        |own| Ok(id.eq_ignore_ascii_case(own)),
    )
}

pub(crate) fn addresses_this_system(id: &str, ctx: &contract::ToolCtx) -> anyhow::Result<bool> {
    Ok(is_self(id, &collect_health(ctx)?))
}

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
    let mut remedies = crate::maintenance::low_disk_remedies();
    remedies.extend(scanned_id_remedies());
    let (latency, slow) = crate::daemon_latency::current();
    remedies.extend(slow);
    Ok(HealthReport {
        healthy: daemon.running,
        version: utils::build_info::version().into(),
        display_name,
        machine_id,
        daemon,
        checked_at_ms: utils::time::now_millis_since_epoch(),
        remedies,
        disk,
        latency: Some(latency),
    })
}

#[must_use]
pub fn spawn_id_scan_task() -> tokio::task::JoinHandle<()> {
    system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "mesh.id_scan.run",
            initial_delay: std::time::Duration::ZERO,
            interval: std::time::Duration::from_mins(5),
            record: system::periodic::Record::Every,
        },
        system::periodic::boxed(|| async move {
            tokio::task::spawn_blocking(|| {
                db::pool::with_read_pooled_or_open(|conn| {
                    db::mesh::rescan_legacy_ids(conn);
                    Ok(())
                })
            })
            .await??;
            Ok(())
        }),
    )
}

fn scanned_id_remedies() -> Vec<contract::Remedy> {
    match db::mesh::cached_legacy_id_scan() {
        db::mesh::LegacyIdScan::Pending => Vec::new(),
        db::mesh::LegacyIdScan::Ready(rows) => id_remedies(&rows),
        db::mesh::LegacyIdScan::Unreadable => vec![
            contract::Remedy::new(
                "mesh.id_scan",
                "the mesh rows could not be checked for ids that are not UUIDv7",
            )
            .cause("reading the mesh tables failed; this system's log names the error")
            .action(system::remediation::database_check(
                "the mesh tables could not be read",
                "`orca system detail` reports no id-scan problem",
            )),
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

fn system_summary(ctx: &contract::ToolCtx) -> anyhow::Result<SystemStatusReport> {
    let report = install_status_report(&ctx.config.env)?;
    let storage = collect_storage(&ctx.config.db_path, ctx.config.env.home.as_deref());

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
    let channel = Some(
        read_channel_marker()
            .unwrap_or(update_state::Channel::Stable)
            .as_str()
            .to_owned(),
    );
    let pinned_to: Option<String> = None;
    let topology =
        current().map_or_else(TopologyFacts::default, |snap| TopologyFacts::from(&*snap));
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
        vault: report.vault,
        pki: report.pki,
        agent_hosts: report.agent_hosts,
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
    let filter = notifications::dismissable::AlertFilter {
        state: Some(notifications::dismissable::State::Active),
        audience: Some(notifications::dismissable::Audience::User),
        ..notifications::dismissable::AlertFilter::default()
    };
    notifications::dismissable::list(&filter)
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
                    .parse::<utils::id::Id<system::system_id::LegacySystem>>()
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
                    .parse::<utils::id::Id<system::system_id::StoredSystem>>()
                    .unwrap()
                    .as_str(),
                stored
            );
        }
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

    #[tokio::test]
    async fn naming_this_system_answers_locally() {
        let ctx = empty_ctx();
        let id = utils::id::new();
        std::fs::write(ctx.config.app_dir.join("machine_id"), &id).expect("write machine_id");
        let args = SystemDetailArgs {
            view: SystemDetailView::Summary,
            id: Some(id.parse().expect("minted id is a system id")),
        };
        let out = db::with_db_path(ctx.config.db_path.clone(), system_detail(args, &ctx)).await;
        let answered_here = match &out {
            Ok(_) => true,
            Err(e) => e
                .downcast_ref::<contract::OrcaError>()
                .is_some_and(|oe| oe.code == Some(contract::ErrorCode::CacheWarming)),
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
            last_retention_sweep_at: Some(utils::time::Timestamp::at_unix_seconds(1_700_000_000)),
        };
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["last_retention_sweep_at"], "2023-11-14T22:13:20Z");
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
}
