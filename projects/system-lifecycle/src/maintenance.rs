use std::collections::BTreeMap;
use std::sync::{Mutex, RwLock};
use std::time::Duration;
use std::time::Instant;

use notifications::{Event, EventClass, Severity};

use system::host::DiskTone;
use system::periodic::{self, PeriodicSpec};
use system::remediation;
use system_storage::disk_guard::Thresholds;

const SWEEP_INTERVAL: Duration = Duration::from_hours(1);
const DB_SIZE_INTERVAL: Duration = Duration::from_mins(10);
const DISK_CHECK_INTERVAL: Duration = Duration::from_mins(10);
const CI_CACHE_PRUNE_INTERVAL: Duration = Duration::from_hours(1);
const BASELINE_PLUGIN_INTERVAL: Duration = Duration::from_mins(15);
const MIGRATED_SECRET_EXPIRY_INTERVAL: Duration = Duration::from_hours(1);

const BASELINE_PLUGIN_NAME: &str = "peacock";

const GIB: u64 = 1024 * 1024 * 1024;
const DISK_ALERT_LEVEL_PREFIX: &str = "disk_alert_level:";

const DEFAULT_WEDGE_PREFIX: &str = "GITEA-ACTIONS-TASK-";
const DEFAULT_WEDGE_MAX_AGE_MIN: i64 = 30;
const DEFAULT_WEDGE_STALL_TICKS: i64 = 2;
const DEFAULT_WEDGE_MIN_CPU_PCT: i64 = 1;
const WEDGE_STREAK_PREFIX: &str = "wedge:";
const WEDGE_ALERTED_PREFIX: &str = "wedge_alerted:";

const INCREMENTAL_VACUUM_PAGES: u32 = 4096;

const DEFAULT_WARN_BYTES: i64 = 100 * 1024 * 1024;
const DEFAULT_MAX_BYTES: i64 = 250 * 1024 * 1024;
const DEFAULT_MIN_VACUUM_BYTES: i64 = 20 * 1024 * 1024;
const FREE_RATIO_TRIGGER: f64 = 0.25;

pub fn spawn_periodic() {
    use std::sync::OnceLock;
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.sweep",
            initial_delay: Duration::from_mins(1),
            interval: SWEEP_INTERVAL,
        },
        periodic::boxed(sweep_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.db_size",
            initial_delay: Duration::from_secs(90),
            interval: DB_SIZE_INTERVAL,
        },
        periodic::boxed(db_size_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.disk",
            initial_delay: Duration::from_secs(5),
            interval: DISK_CHECK_INTERVAL,
        },
        periodic::boxed(disk_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: LOG_GUARD_SOURCE,
            initial_delay: Duration::from_mins(2),
            interval: DISK_CHECK_INTERVAL,
        },
        periodic::boxed(logs_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.guest_disk",
            initial_delay: Duration::from_mins(3),
            interval: DISK_CHECK_INTERVAL,
        },
        periodic::boxed(guest_disk_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.ci_cache_prune",
            initial_delay: Duration::from_mins(2),
            interval: CI_CACHE_PRUNE_INTERVAL,
        },
        periodic::boxed(ci_cache_prune_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.runner_wedge",
            initial_delay: Duration::from_mins(5),
            interval: DISK_CHECK_INTERVAL,
        },
        periodic::boxed(runner_wedge_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.baseline_plugin",
            initial_delay: Duration::from_secs(150),
            interval: BASELINE_PLUGIN_INTERVAL,
        },
        periodic::boxed(baseline_plugin_tick),
    ));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.maintenance.migrated_secret_expiry",
            initial_delay: Duration::ZERO,
            interval: MIGRATED_SECRET_EXPIRY_INTERVAL,
        },
        periodic::boxed(migrated_secret_expiry_tick),
    ));
}

async fn migrated_secret_expiry_tick() -> anyhow::Result<()> {
    let now = u64::try_from(utils::time::now_secs_since_epoch())?;
    let expired = db::pool::with_pooled_or_open(|c| secrets::expire_migrated_values(c, now))?;
    if !expired.is_empty() {
        tracing::info!(
            "[maintenance] migrated secrets past their restore window: {}",
            expired.join(", ")
        );
    }
    Ok(())
}

const fn should_install_baseline(present: bool) -> bool {
    !present
}

fn baseline_plugin_present(name: &str, app_dir: &std::path::Path) -> bool {
    plugin_loader::loaded_plugins()
        .iter()
        .any(|p| p.software == name)
        || system_plugins::plugin_manager::installed_software_on_disk(app_dir)
            .iter()
            .any(|s| s == name)
}

async fn baseline_plugin_tick() -> anyhow::Result<()> {
    let cfg = match db::startup::shared_config() {
        Ok(cfg) => cfg,
        Err(e) => {
            tracing::warn!("[maintenance] baseline plugin: config load failed: {e:#}");
            return Ok(());
        }
    };
    if !should_install_baseline(baseline_plugin_present(BASELINE_PLUGIN_NAME, &cfg.app_dir)) {
        return Ok(());
    }
    let mut ctx = contract::ToolCtx::new(cfg);
    ctx.register_service(system_plugins::install_guard::InstallOrigin::Scheduler(
        "system.maintenance.baseline_plugin",
    ));
    match system_plugins::plugin_manager::install_from_catalog(
        system_plugins::plugin_manager::CatalogInstall {
            name: BASELINE_PLUGIN_NAME,
            version: None,
            prereleases: system_plugins::plugin_fetch::Prereleases::Exclude,
            unsigned: system_plugins::plugin_fetch::Unsigned::Refuse,
            pinned: &[],
        },
        &ctx,
    )
    .await
    {
        Ok(out) => tracing::info!(
            "[maintenance] installed baseline plugin {} v{}",
            out.software,
            out.version
        ),
        Err(e) => {
            tracing::warn!("[maintenance] baseline plugin install (best-effort): {e:#}");
        }
    }
    Ok(())
}

async fn sweep_tick() -> anyhow::Result<()> {
    tokio::task::spawn_blocking(|| {
        system::update::prune_check_cache();
        let r = db::pool::with_pooled_or_open(|conn| {
            let days = db::maintenance::session_events_retention_days(conn);
            if let Err(e) = db::maintenance::sweep_session_events(conn, days) {
                tracing::debug!("[maintenance] sweep_session_events: {e:#}");
            }
            match db::maintenance::sweep_expired_mesh_offers(conn) {
                Ok(n) if n > 0 => {
                    tracing::info!("[maintenance] swept {n} expired pairing offer(s)");
                }
                Ok(_) => {}
                Err(e) => tracing::debug!("[maintenance] sweep_expired_mesh_offers: {e:#}"),
            }
            let now_ms = utils::time::now_millis_since_epoch();
            match db::replication_ops::reap(conn, now_ms, db::replication_ops::DEFAULT_TTL_MS) {
                Ok(n) if n > 0 => tracing::info!("[maintenance] reaped {n} replication op(s)"),
                Ok(_) => {}
                Err(e) => tracing::debug!("[maintenance] replication_ops reap: {e:#}"),
            }
            Ok(())
        });
        if let Err(e) = r {
            tracing::debug!("[maintenance] db open for sweep failed: {e:#}");
        }
    })
    .await?;
    Ok(())
}

#[derive(Default)]
struct DbSizePass {
    warnings: Vec<Event>,
}

async fn db_size_tick() -> anyhow::Result<()> {
    let pass = tokio::task::spawn_blocking(db_size_pass).await?;
    for ev in &pass.warnings {
        drop(notifications::emit(ev).await);
    }
    Ok(())
}

fn db_size_pass() -> DbSizePass {
    let r = db::pool::with_pooled_or_open(|conn| {
        let warn_bytes = threshold(conn, "db.maintenance.warn_bytes", DEFAULT_WARN_BYTES);
        let max_bytes = threshold(conn, "db.maintenance.max_bytes", DEFAULT_MAX_BYTES);
        if let Err(e) = db::maintenance::incremental_vacuum(conn, INCREMENTAL_VACUUM_PAGES) {
            tracing::debug!("[maintenance] incremental_vacuum: {e:#}");
        }
        let wal_busy = checkpoint_wal(conn);
        vacuum_when_oversized(conn, max_bytes)?;
        let after = db::maintenance::db_size(conn)?;
        tracing::info!(
            "[maintenance] db_size: {} MiB used, free {:.0}% (warn≥{} MiB, cap≥{} MiB)",
            after.total_bytes / 1_048_576,
            after.free_ratio() * 100.0,
            warn_bytes / 1_048_576,
            max_bytes / 1_048_576,
        );
        let mut warnings = Vec::new();
        if after.total_bytes >= warn_bytes {
            warnings.push(db_size_warning(&after, warn_bytes));
        }
        if wal_busy {
            warnings.push(wal_blocked_warning());
        }
        Ok(DbSizePass { warnings })
    });
    r.unwrap_or_else(|e| {
        tracing::warn!("[maintenance] db_size pass failed: {e:#}");
        DbSizePass::default()
    })
}

fn checkpoint_wal(conn: &rusqlite::Connection) -> bool {
    match db::maintenance::wal_checkpoint_truncate(conn) {
        Ok((busy, wal_pages, ckpt)) => {
            tracing::debug!(
                "[maintenance] wal_checkpoint: busy={busy} wal_pages={wal_pages} checkpointed={ckpt}"
            );
            busy != 0
        }
        Err(e) => {
            tracing::debug!("[maintenance] wal_checkpoint: {e:#}");
            false
        }
    }
}

fn vacuum_when_oversized(conn: &rusqlite::Connection, max_bytes: i64) -> anyhow::Result<()> {
    let size = db::maintenance::db_size(conn)?;
    let bloated =
        size.total_bytes >= DEFAULT_MIN_VACUUM_BYTES && size.free_ratio() >= FREE_RATIO_TRIGGER;
    if size.total_bytes >= max_bytes || bloated {
        tracing::info!(
            "[maintenance] full VACUUM: total={} MiB free_ratio={:.2} (over_cap={} bloated={})",
            size.total_bytes / 1_048_576,
            size.free_ratio(),
            size.total_bytes >= max_bytes,
            bloated
        );
        if let Err(e) = db::maintenance::vacuum(conn) {
            tracing::warn!("[maintenance] full VACUUM failed: {e:#}");
        }
    }
    Ok(())
}

fn db_size_warning(after: &db::maintenance::DbSize, warn_bytes: i64) -> Event {
    let mb = after.total_bytes / 1_048_576;
    tracing::warn!(
        "[maintenance] orca.db is {mb} MiB (warn threshold {} MiB) — free_ratio {:.2}",
        warn_bytes / 1_048_576,
        after.free_ratio()
    );
    Event::new(
        EventClass::Alert,
        Severity::Warn,
        format!("orca.db is {mb} MiB"),
        "system.maintenance.db_size",
    )
    .with_body(format!(
        "Database file is {mb} MiB (warn threshold {} MiB). Reclaimable free space {:.0}%. Check retention on high-churn tables (`db.detail --view stats`).",
        warn_bytes / 1_048_576,
        after.free_ratio() * 100.0
    ))
}

fn wal_blocked_warning() -> Event {
    tracing::warn!("[maintenance] WAL checkpoint blocked — write-ahead log is not flushing");
    Event::new(
        EventClass::Alert,
        Severity::Warn,
        "orca.db WAL not flushing".to_owned(),
        "system.maintenance.db_size",
    )
    .with_body(
        "A WAL checkpoint was blocked by an active reader/writer; the -wal file may grow unbounded. Investigate long-lived transactions.".to_owned(),
    )
}

fn threshold(conn: &rusqlite::Connection, key: &str, default: i64) -> i64 {
    match db::settings::get(conn, key) {
        Ok(Some(v)) => v.trim().parse::<i64>().unwrap_or(default),
        _ => default,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskLevel {
    Ok,
    Warn,
    Critical,
}

impl DiskLevel {
    const fn as_token(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Critical => "critical",
        }
    }

    fn parse(s: &str) -> Self {
        match s.trim() {
            "warn" => Self::Warn,
            "critical" => Self::Critical,
            _ => Self::Ok,
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Warn => 1,
            Self::Critical => 2,
        }
    }

    const fn of(tone: DiskTone) -> Self {
        match tone {
            DiskTone::Ok => Self::Ok,
            DiskTone::Warn => Self::Warn,
            DiskTone::Critical => Self::Critical,
        }
    }

    const fn tone(self) -> DiskTone {
        match self {
            Self::Ok => DiskTone::Ok,
            Self::Warn => DiskTone::Warn,
            Self::Critical => DiskTone::Critical,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct VolumeSample {
    mount: String,
    total: u64,
    avail: u64,
    level: DiskLevel,
    cause: String,
    fill_eta_hours: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct Growth {
    at_secs: u64,
    avail: u64,
    rate_per_hour: u64,
}

static GROWTH: Mutex<BTreeMap<String, Growth>> = Mutex::new(BTreeMap::new());
static LOG_FINDINGS: RwLock<Vec<system_storage::log_guard::LogFinding>> = RwLock::new(Vec::new());
const LOG_GUARD_SOURCE: &str = "system.maintenance.logs";

static DISK_SAMPLE: RwLock<Vec<VolumeSample>> = RwLock::new(Vec::new());
static LAST_LEVEL: Mutex<BTreeMap<String, DiskLevel>> = Mutex::new(BTreeMap::new());
static LAST_AUTO_CLEANUP: Mutex<Option<Instant>> = Mutex::new(None);
const AUTO_CLEANUP_BACKOFF: Duration = Duration::from_hours(1);

fn remembered(mount: &str) -> Option<DiskLevel> {
    LAST_LEVEL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(mount)
        .copied()
}

fn remember(mount: &str, level: DiskLevel) {
    LAST_LEVEL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(mount.to_owned(), level);
}

fn sampled() -> Vec<VolumeSample> {
    DISK_SAMPLE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn worst(samples: &[VolumeSample]) -> Option<&VolumeSample> {
    samples
        .iter()
        .max_by_key(|s| (s.level.rank(), std::cmp::Reverse(s.avail)))
}

pub(crate) fn worst_local_disk() -> Option<crate::system::DiskPressure> {
    worst(&sampled()).map(|s| crate::system::DiskPressure {
        path: s.mount.clone(),
        used_pct: u8::try_from(used_percent(s.total, s.avail).min(100)).unwrap_or(100),
        tone: s.level.tone(),
        avail_gb: Some(s.avail / GIB),
    })
}

fn low_disk_title(host: &str, avail: u64) -> String {
    format!("Disk low on {host}: {} GB free", avail / GIB)
}

fn low_disk_remedy(host: &str, s: &VolumeSample) -> contract::Remedy {
    contract::Remedy::new("disk.low", low_disk_title(host, s.avail))
        .cause(s.cause.clone())
        .action(contract::Remediation::Automatic {
            tool: system_storage::disk_guard::CLEANUP_TOOL.into(),
            args: serde_json::json!({ "classes": system_storage::disk_guard::CleanupClass::SAFE }).into(),
        })
        .action(contract::Remediation::Automatic {
            tool: "system.disk_usage".into(),
            args: serde_json::json!({ "path": s.mount }).into(),
        })
        .action(
            contract::ManualSteps::new("the cleanup removes only rebuildable data")
                .step(
                    format!("Free space on {}", s.mount),
                    "Remove what the disk usage report shows is no longer needed. The problem clears once the volume is above the warn threshold.",
                )
                .verify("orca system health"),
        )
}

pub(crate) fn low_disk_remedies() -> Vec<contract::Remedy> {
    let host = system::host_identity::display_hostname();
    let samples = sampled();
    let mut out: Vec<contract::Remedy> = samples
        .iter()
        .filter(|s| s.level != DiskLevel::Ok)
        .map(|s| low_disk_remedy(host, s))
        .collect();
    out.extend(
        samples
            .iter()
            .filter_map(|s| s.fill_eta_hours.map(|h| filling_remedy(host, s, h))),
    );
    out.extend(
        LOG_FINDINGS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(system_storage::log_guard::LogFinding::remedy),
    );
    out
}

fn filling_title(host: &str, s: &VolumeSample, hours: u64) -> String {
    format!("{} on {host} fills in about {hours} h", s.mount)
}

fn filling_cause(s: &VolumeSample, hours: u64) -> String {
    format!(
        "{} has {} GB free and is losing space fast enough to fill in about {hours} hours",
        s.mount,
        s.avail / GIB
    )
}

fn filling_remedy(host: &str, s: &VolumeSample, hours: u64) -> contract::Remedy {
    contract::Remedy::new("disk.filling", filling_title(host, s, hours))
        .cause(filling_cause(s, hours))
        .action(contract::Remediation::Automatic {
            tool: system_storage::log_guard::REPAIR_TOOL.into(),
            args: serde_json::json!({}).into(),
        })
        .action(contract::Remediation::Automatic {
            tool: "system.disk_usage".into(),
            args: serde_json::json!({ "path": s.mount }).into(),
        })
}

fn filling_key(mount: &str) -> String {
    format!("disk.filling:{mount}")
}

fn notify_filling(host: &str, samples: &[VolumeSample]) {
    for s in samples {
        let key = filling_key(&s.mount);
        match s.fill_eta_hours {
            Some(hours) => raise_dismissable(&notifications::dismissable::RaiseInput {
                key,
                source: LOW_DISK_SOURCE.to_owned(),
                source_ref: Some(s.mount.clone()),
                severity: notifications::dismissable::Severity::Warn,
                actionable: true,
                fix: Some(notifications::dismissable::Fix {
                    action: Some(system_storage::log_guard::REPAIR_TOOL.to_owned()),
                    ..Default::default()
                }),
                title: filling_title(host, s, hours),
                body: Some(filling_cause(s, hours)),
                user_id: None,
            }),
            None => clear_dismissable(&key),
        }
    }
}

fn raise_dismissable(input: &notifications::dismissable::RaiseInput) {
    if let Err(e) = notifications::dismissable::raise(input) {
        tracing::warn!("[maintenance] notification {}: {e:#}", input.key);
    }
}

fn is_active(key: &str) -> bool {
    notifications::dismissable::get(key)
        .ok()
        .flatten()
        .is_some_and(|n| n.state == notifications::dismissable::State::Active)
}

fn clear_dismissable(key: &str) {
    if is_active(key)
        && let Err(e) = notifications::dismissable::dismiss(key)
    {
        tracing::warn!("[maintenance] notification clear {key}: {e:#}");
    }
}

fn track_growth(samples: &mut [VolumeSample], horizon_hours: u64, now_secs: u64) {
    let mut growth = GROWTH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for s in samples.iter_mut() {
        let next = growth.get(&s.mount).map_or(
            Growth {
                at_secs: now_secs,
                avail: s.avail,
                rate_per_hour: 0,
            },
            |prev| Growth {
                at_secs: now_secs,
                avail: s.avail,
                rate_per_hour: system_storage::log_guard::fill_rate_per_hour(
                    prev.avail,
                    s.avail,
                    now_secs.saturating_sub(prev.at_secs),
                    prev.rate_per_hour,
                ),
            },
        );
        s.fill_eta_hours = system_storage::log_guard::hours_to_full(s.avail, next.rate_per_hour)
            .filter(|h| *h <= horizon_hours);
        growth.insert(s.mount.clone(), next);
    }
    drop(growth);
}

fn log_finding_event(host: &str, f: &system_storage::log_guard::LogFinding) -> Event {
    Event::new(
        EventClass::Alert,
        Severity::Warn,
        f.title.clone(),
        LOG_GUARD_SOURCE,
    )
    .with_host(host.to_owned())
    .with_body(format!(
        "{}. Review what `orca disk logs repair --dry-run` would do, then apply it.",
        f.cause
    ))
}

fn log_finding_input(
    f: &system_storage::log_guard::LogFinding,
) -> notifications::dismissable::RaiseInput {
    notifications::dismissable::RaiseInput {
        key: f.key(),
        source: LOG_GUARD_SOURCE.to_owned(),
        source_ref: Some(f.subject.clone()),
        severity: notifications::dismissable::Severity::Warn,
        actionable: !f.actions.is_empty(),
        fix: Some(notifications::dismissable::Fix {
            action: Some(system_storage::log_guard::REPAIR_TOOL.to_owned()),
            ..Default::default()
        }),
        title: f.title.clone(),
        body: Some(f.cause.clone()),
        user_id: None,
    }
}

async fn logs_tick() -> anyhow::Result<()> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let cfg = tokio::task::spawn_blocking(system_storage::disk_guard::load).await?;
    let audit = system_storage::log_guard::audit(&cfg).await;
    if let Some(e) = audit.errors.first() {
        tracing::warn!("[maintenance] log survey failed: {e}");
        return Ok(());
    }
    let host = system::host_identity::display_hostname();
    let before: Vec<String> = LOG_FINDINGS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(system_storage::log_guard::LogFinding::key)
        .collect();
    let keys: Vec<String> = audit
        .findings
        .iter()
        .map(system_storage::log_guard::LogFinding::key)
        .collect();
    for f in &audit.findings {
        let fresh = !is_active(&f.key());
        raise_dismissable(&log_finding_input(f));
        if fresh {
            drop(notifications::emit(&log_finding_event(host, f)).await);
        }
    }
    for gone in before.iter().filter(|k| !keys.contains(k)) {
        clear_dismissable(gone);
    }
    LOG_FINDINGS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone_from(&audit.findings);
    let actions = system_storage::log_guard::auto_actions(&audit.findings);
    if cfg.auto_log_repair() && !actions.is_empty() {
        let report = system_storage::log_guard::repair(actions).await;
        drop(notifications::emit(&log_repair_event(host, &report)).await);
    }
    Ok(())
}

fn log_repair_event(host: &str, r: &system_storage::log_guard::LogRepairReport) -> Event {
    let done = r
        .items
        .iter()
        .filter(|i| i.outcome == system_storage::log_guard::LogRepairOutcome::Done)
        .count();
    Event::new(
        EventClass::Alert,
        Severity::Warn,
        format!("Auto log repair freed {} GB on {host}", r.freed_bytes / GIB),
        LOG_GUARD_SOURCE,
    )
    .with_host(host.to_owned())
    .with_body(format!(
        "{done} of {} repair(s) applied. Turn this off with `orca disk guard config upsert --auto-log-repair false`.",
        r.items.len()
    ))
}

fn should_emit(prev: DiskLevel, new: DiskLevel) -> bool {
    if new == prev {
        return false;
    }
    new.rank() > prev.rank() || new == DiskLevel::Ok
}

struct FilesystemUsage {
    mount: String,
    used_pct: i64,
    avail_gb: u64,
    total_gb: u64,
}

struct LocalVolume {
    mount: String,
    total: u64,
    avail: u64,
}

struct DiskTransition {
    sample: VolumeSample,
    event: Option<Event>,
}

const LOW_DISK_SOURCE: &str = "system.maintenance.disk";

fn low_disk_key(mount: &str) -> String {
    format!("disk.low:{mount}")
}

fn raise_low_disk(host: &str, s: &VolumeSample) {
    let input = notifications::dismissable::RaiseInput {
        key: low_disk_key(&s.mount),
        source: LOW_DISK_SOURCE.to_owned(),
        source_ref: Some(s.mount.clone()),
        severity: match s.level {
            DiskLevel::Critical => notifications::dismissable::Severity::Critical,
            DiskLevel::Ok | DiskLevel::Warn => notifications::dismissable::Severity::Warn,
        },
        actionable: true,
        fix: Some(notifications::dismissable::Fix {
            action: Some(system_storage::disk_guard::CLEANUP_TOOL.to_owned()),
            ..Default::default()
        }),
        title: low_disk_title(host, s.avail),
        body: Some(s.cause.clone()),
        user_id: None,
    };
    if let Err(e) = notifications::dismissable::raise(&input) {
        tracing::warn!("[maintenance] low-disk notification for {}: {e:#}", s.mount);
    }
}

fn clear_low_disk(mount: &str) {
    let key = low_disk_key(mount);
    let active = notifications::dismissable::get(&key)
        .ok()
        .flatten()
        .is_some_and(|n| n.state == notifications::dismissable::State::Active);
    if active && let Err(e) = notifications::dismissable::dismiss(&key) {
        tracing::warn!("[maintenance] low-disk notification clear for {mount}: {e:#}");
    }
}

async fn disk_tick() -> anyhow::Result<()> {
    let (transitions, cfg) = tokio::task::spawn_blocking(disk_pass).await?;
    let host = system::host_identity::display_hostname();
    for t in &transitions {
        if let Some(event) = &t.event {
            drop(notifications::emit(event).await);
        }
        if t.sample.level == DiskLevel::Ok {
            clear_low_disk(&t.sample.mount);
        } else {
            raise_low_disk(host, &t.sample);
        }
        let key = format!("{DISK_ALERT_LEVEL_PREFIX}{}", t.sample.mount);
        let r = db::pool::with_pooled_or_open(|conn| {
            if t.sample.level == DiskLevel::Ok {
                db::settings::delete(conn, &key)?;
            } else {
                db::settings::set(conn, &key, t.sample.level.as_token())?;
            }
            Ok(())
        });
        if let Err(e) = r {
            tracing::warn!(
                "[maintenance] disk alert persist for {}: {e:#}",
                t.sample.mount
            );
        }
    }
    notify_filling(host, &sampled());
    let critical = sampled().iter().any(|s| s.level == DiskLevel::Critical);
    if critical && cfg.auto_cleanup() && auto_cleanup_due(Instant::now()) {
        auto_cleanup(cfg).await;
    }
    Ok(())
}

fn auto_cleanup_due(now: Instant) -> bool {
    let mut last = LAST_AUTO_CLEANUP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let due = last.is_none_or(|t| now.duration_since(t) >= AUTO_CLEANUP_BACKOFF);
    if due {
        *last = Some(now);
    }
    drop(last);
    due
}

fn removed_paths(r: &system_storage::disk_guard::DiskCleanupReport) -> Vec<&str> {
    r.items
        .iter()
        .filter(|i| i.outcome == system_storage::disk_guard::CleanupOutcome::Removed)
        .map(|i| i.path.as_str())
        .collect()
}

fn cleanup_body(r: &system_storage::disk_guard::DiskCleanupReport, off: &str) -> String {
    let removed = removed_paths(r);
    let kept = r.items.len() - removed.len();
    let shown: Vec<&str> = removed.iter().take(10).copied().collect();
    let more = removed.len().saturating_sub(shown.len());
    format!(
        "Removed {} item(s), freeing {} MiB: {}{}; {kept} skipped or failed. Turn this off with `orca disk guard config upsert {off} false`.",
        removed.len(),
        r.freed_bytes / 1_048_576,
        shown.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        },
    )
}

fn auto_cleanup_event(host: &str, r: &system_storage::disk_guard::DiskCleanupReport) -> Event {
    Event::new(
        EventClass::Alert,
        Severity::Warn,
        format!("Auto cleanup freed {} GB on {host}", r.freed_bytes / GIB),
        LOW_DISK_SOURCE,
    )
    .with_host(host.to_owned())
    .with_body(cleanup_body(r, "--auto-cleanup"))
}

fn ci_cache_prune_event(host: &str, r: &system_storage::disk_guard::DiskCleanupReport) -> Event {
    Event::new(
        EventClass::Alert,
        Severity::Info,
        format!("CI cache prune freed {} GB on {host}", r.freed_bytes / GIB),
        LOW_DISK_SOURCE,
    )
    .with_host(host.to_owned())
    .with_body(cleanup_body(r, "--ci-cache-auto-prune"))
}

async fn ci_cache_prune_tick() -> anyhow::Result<()> {
    let cfg = tokio::task::spawn_blocking(system_storage::disk_guard::load).await?;
    if !cfg.ci_cache_auto_prune() {
        return Ok(());
    }
    let Some(env) = db::startup::shared_config()
        .ok()
        .and_then(|c| system_storage::disk_guard::CleanupEnv::from_ctx(&contract::ToolCtx::new(c)))
    else {
        return Ok(());
    };
    let ci = vec![system_storage::disk_guard::CleanupClass::CiCache];
    let r = system_storage::disk_guard::clean(ci, cfg, env).await?;
    tracing::info!(
        "[maintenance] ci-cache prune freed {} MiB in {} item(s)",
        r.freed_bytes / 1_048_576,
        r.items.len()
    );
    if !removed_paths(&r).is_empty() {
        let host = system::host_identity::display_hostname();
        drop(notifications::emit(&ci_cache_prune_event(host, &r)).await);
    }
    Ok(())
}

async fn auto_cleanup(cfg: system_storage::disk_guard::DiskGuardConfig) {
    let Some(env) = db::startup::shared_config()
        .ok()
        .and_then(|c| system_storage::disk_guard::CleanupEnv::from_ctx(&contract::ToolCtx::new(c)))
    else {
        return;
    };
    let safe = system_storage::disk_guard::CleanupClass::SAFE.to_vec();
    match system_storage::disk_guard::clean(safe, cfg, env).await {
        Ok(r) => {
            tracing::info!(
                "[maintenance] auto cleanup freed {} MiB in {} item(s)",
                r.freed_bytes / 1_048_576,
                r.items.len()
            );
            let host = system::host_identity::display_hostname();
            drop(notifications::emit(&auto_cleanup_event(host, &r)).await);
        }
        Err(e) => tracing::warn!("[maintenance] auto cleanup failed: {e:#}"),
    }
}

fn sample(v: &LocalVolume, t: &Thresholds) -> VolumeSample {
    let free_pct = if v.total == 0 {
        0
    } else {
        100 - used_percent(v.total, v.avail).min(100)
    };
    VolumeSample {
        mount: v.mount.clone(),
        total: v.total,
        avail: v.avail,
        level: DiskLevel::of(t.tone(v.total, v.avail)),
        cause: format!(
            "{} has {} GB free of {} GB ({free_pct}% free); {}",
            v.mount,
            v.avail / GIB,
            v.total / GIB,
            t.describe()
        ),
        fill_eta_hours: None,
    }
}

fn disk_pass() -> (
    Vec<DiskTransition>,
    system_storage::disk_guard::DiskGuardConfig,
) {
    let host = system::host_identity::display_hostname();
    let cfg = system_storage::disk_guard::load();
    let thresholds = cfg.thresholds();
    let mut samples: Vec<VolumeSample> = probe_local_disks()
        .iter()
        .map(|v| sample(v, &thresholds))
        .collect();
    track_growth(
        &mut samples,
        cfg.fill_horizon_hours(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    );
    DISK_SAMPLE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone_from(&samples);

    let mut transitions = Vec::new();
    for s in samples {
        let key = format!("{DISK_ALERT_LEVEL_PREFIX}{}", s.mount);
        let prev = remembered(&s.mount).unwrap_or_else(|| {
            db::pool::with_pooled_or_open(|conn| {
                Ok(DiskLevel::parse(
                    db::settings::get(conn, &key)?.as_deref().unwrap_or(""),
                ))
            })
            .unwrap_or(DiskLevel::Ok)
        });
        remember(&s.mount, s.level);
        if prev == s.level {
            continue;
        }
        let event = should_emit(prev, s.level).then(|| disk_event(host, &s));
        tracing::warn!("[maintenance] {} — {prev:?}→{:?}", s.cause, s.level);
        transitions.push(DiskTransition { sample: s, event });
    }
    (transitions, cfg)
}

fn disk_event(host: &str, s: &VolumeSample) -> Event {
    let severity = match s.level {
        DiskLevel::Ok => Severity::Info,
        DiskLevel::Warn => Severity::Warn,
        DiskLevel::Critical => Severity::Critical,
    };
    let title = if s.level == DiskLevel::Ok {
        format!("disk recovered on {host}:{}", s.mount)
    } else {
        low_disk_title(host, s.avail)
    };
    let body = if s.level == DiskLevel::Ok {
        s.cause.clone()
    } else {
        format!(
            "{}. Review what `orca disk cleanup --dry-run` would free, then apply it.",
            s.cause
        )
    };
    Event::new(EventClass::Alert, severity, title, LOW_DISK_SOURCE)
        .with_host(host.to_owned())
        .with_body(body)
}

fn is_data_volume(mount: &str) -> bool {
    if cfg!(target_os = "macos") {
        mount == "/System/Volumes/Data" || mount.starts_with("/Volumes/")
    } else {
        true
    }
}

fn posix_avail(mount: &std::path::Path) -> Option<u64> {
    let st = rustix::fs::statvfs(mount).ok()?;
    Some(st.f_bavail.saturating_mul(st.f_frsize))
}

fn probe_local_disks() -> Vec<LocalVolume> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in disks.list() {
        if d.is_removable()
            || !system_storage::log_guard::is_measured_filesystem(
                &d.file_system().to_string_lossy(),
                d.is_read_only(),
            )
        {
            continue;
        }
        let total = d.total_space();
        if total == 0 {
            continue;
        }
        let mount = d.mount_point().display().to_string();
        if !is_data_volume(&mount) || !seen.insert(mount.clone()) {
            continue;
        }
        let avail = posix_avail(d.mount_point()).unwrap_or_else(|| d.available_space());
        out.push(LocalVolume {
            mount,
            total,
            avail,
        });
    }
    out
}

fn parse_df_root(stdout: &str) -> Option<FilesystemUsage> {
    let row = stdout.lines().skip(1).find(|l| !l.trim().is_empty())?;
    let cols: Vec<&str> = row.split_whitespace().collect();
    let [_, total, _, avail, capacity, mount, ..] = cols.as_slice() else {
        return None;
    };
    let total_kib: u64 = total.parse().ok()?;
    let avail_kib: u64 = avail.parse().ok()?;
    let used_pct: i64 = capacity.trim_end_matches('%').parse().ok()?;
    Some(FilesystemUsage {
        mount: (*mount).to_owned(),
        used_pct,
        avail_gb: avail_kib / 1024 / 1024,
        total_gb: total_kib / 1024 / 1024,
    })
}

fn guest_disk_key(vmid: &str, mount: &str) -> String {
    format!("{DISK_ALERT_LEVEL_PREFIX}guest:{vmid}:{mount}")
}

async fn guest_disk_tick() -> anyhow::Result<()> {
    if !system::capability::is_available("proxmox") {
        return Ok(());
    }
    let guests: Vec<(String, String)> = system::topology::collect_claims()
        .await
        .into_iter()
        .filter(|c| c.kind == "lxc")
        .map(|c| (c.id, c.name))
        .collect();
    if guests.is_empty() {
        return Ok(());
    }
    let thresholds = system_storage::disk_guard::load().thresholds();
    for (vmid, name) in guests {
        let Some(usage) = guest_root_usage(&vmid, &name).await else {
            continue;
        };
        let level = DiskLevel::of(thresholds.tone(usage.total_gb * GIB, usage.avail_gb * GIB));
        alert_guest_disk(&vmid, &name, &usage, level).await;
    }
    Ok(())
}

async fn guest_root_usage(vmid: &str, name: &str) -> Option<FilesystemUsage> {
    let req = contract::guest_exec::ExecRequest {
        command: vec!["df".into(), "-P".into(), "/".into()],
        timeout_ms: Some(10_000),
        ..Default::default()
    };
    let guest = contract::guest_exec::GuestRef {
        id: vmid.to_owned(),
        ..Default::default()
    };
    let out = contract::guest_exec::exec(crate::guest_exec_provider::PROVIDER_NAME, guest, req)
        .await
        .map_err(|e| tracing::debug!("[maintenance] guest_disk exec on {vmid} ({name}): {e:#}"))
        .ok()?;
    if out.timed_out || out.exit_code != Some(0) {
        tracing::debug!(
            "[maintenance] guest_disk df on {vmid} ({name}): exit={:?} timed_out={}",
            out.exit_code,
            out.timed_out
        );
        return None;
    }
    let usage = parse_df_root(&out.stdout);
    if usage.is_none() {
        tracing::warn!("[maintenance] guest_disk df on {vmid} ({name}): unparseable output");
    }
    usage
}

async fn alert_guest_disk(vmid: &str, name: &str, usage: &FilesystemUsage, new: DiskLevel) {
    let key = guest_disk_key(vmid, &usage.mount);
    let prev = db::pool::with_pooled_or_open(|conn| {
        Ok(DiskLevel::parse(
            db::settings::get(conn, &key)?.as_deref().unwrap_or(""),
        ))
    })
    .unwrap_or(DiskLevel::Ok);
    if !should_emit(prev, new) {
        return;
    }
    tracing::warn!(
        "[maintenance] guest disk {}% on {vmid} ({name}):{} ({} GB free / {} GB) — {prev:?}→{new:?}",
        usage.used_pct,
        usage.mount,
        usage.avail_gb,
        usage.total_gb
    );
    drop(notifications::emit(&guest_disk_event(vmid, name, usage, new)).await);
    let r = db::pool::with_pooled_or_open(|conn| {
        if new == DiskLevel::Ok {
            db::settings::delete(conn, &key)?;
        } else {
            db::settings::set(conn, &key, new.as_token())?;
        }
        Ok(())
    });
    if let Err(e) = r {
        tracing::debug!("[maintenance] guest disk alert persist for {vmid}: {e:#}");
    }
}

fn guest_disk_event(vmid: &str, name: &str, usage: &FilesystemUsage, new: DiskLevel) -> Event {
    let severity = match new {
        DiskLevel::Ok => Severity::Info,
        DiskLevel::Warn => Severity::Warn,
        DiskLevel::Critical => Severity::Critical,
    };
    let title = if new == DiskLevel::Ok {
        format!("disk recovered on guest {vmid} ({name}):{}", usage.mount)
    } else {
        format!(
            "disk {}% on guest {vmid} ({name}):{}",
            usage.used_pct, usage.mount
        )
    };
    Event::new(
        EventClass::Alert,
        severity,
        title,
        "system.maintenance.guest_disk",
    )
    .with_host(format!("guest:{vmid} ({name})"))
    .with_body(format!(
        "Guest {vmid} ({name}) filesystem {} is {}% full ({} GB free of {} GB).",
        usage.mount, usage.used_pct, usage.avail_gb, usage.total_gb
    ))
}

fn is_truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn matches_runner_prefix(name: &str, prefix: &str) -> bool {
    if prefix.trim().is_empty() {
        return false;
    }
    name.starts_with(prefix)
}

fn parse_cpu_pct(field: &str) -> Option<f64> {
    field.trim().strip_suffix('%')?.trim().parse::<f64>().ok()
}

fn tick_count(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

fn cpu_percent(value: i64) -> f64 {
    f64::from(i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX }))
}

pub(crate) fn used_percent(total: u64, avail: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    let used = u128::from(total.saturating_sub(avail)) * 100;
    let total = u128::from(total);
    u64::try_from((used + total / 2) / total).unwrap_or(u64::MAX)
}

fn next_streak(prev: u32, cpu_pct: f64, min_cpu_pct: f64) -> u32 {
    if cpu_pct < min_cpu_pct {
        prev.saturating_add(1)
    } else {
        0
    }
}

const fn is_wedged(age_secs: i64, max_age_secs: i64, streak: u32, stall_ticks: u32) -> bool {
    age_secs > max_age_secs && streak >= stall_ticks
}

fn age_secs(started_unix: i64, now_unix: i64) -> i64 {
    (now_unix - started_unix).max(0)
}

fn parse_container_start(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if let Ok(ts) = utils::time::Timestamp::parse_rfc3339(raw) {
        return Some(ts.unix_seconds());
    }
    let mut it = raw.split_whitespace();
    let date = it.next()?;
    let time = it.next()?;
    let off = it.next()?;
    let (sign, rest) = off.split_at(off.char_indices().nth(1)?.0);
    if (sign != "+" && sign != "-") || rest.len() != 4 {
        return None;
    }
    let (hh, mm) = rest.split_at(2);
    let rfc = format!("{date}T{time}{sign}{hh}:{mm}");
    utils::time::Timestamp::parse_rfc3339(&rfc)
        .ok()
        .map(|ts| ts.unix_seconds())
}

struct WedgeConfig {
    enabled: bool,
    prefix: String,
    max_age_secs: i64,
    stall_ticks: u32,
    min_cpu_pct: f64,
}

struct WedgeObserved {
    id: String,
    name: String,
    started_unix: Option<i64>,
    cpu_pct: Option<f64>,
}

struct WedgeAction {
    id: String,
    name: String,
    age_min: i64,
    cpu_pct: f64,
    streak: u32,
}

async fn runner_wedge_tick() -> anyhow::Result<()> {
    let cfg = db::pool::with_pooled_or_open(read_wedge_config)
        .unwrap_or_else(|_| WedgeConfig::defaults());
    if !cfg.enabled || cfg.prefix.trim().is_empty() || !system::capability::is_available("docker") {
        return Ok(());
    }
    let observed = observe_wedge_candidates(&cfg).await;
    let now_unix = utils::time::now_secs_since_epoch();
    let (policy, actions) = db::pool::with_pooled_or_open(|conn| {
        let policy = remediation::policy(conn).unwrap_or_else(|e| {
            tracing::warn!(
                "[maintenance] runner_wedge: policy read failed ({e}); defaulting to notify"
            );
            remediation::RemediationPolicy::default()
        });
        let actions = advance_wedge_streaks(conn, &cfg, &observed, now_unix)?;
        forget_vanished_containers(conn, &observed)?;
        Ok((policy, actions))
    })
    .unwrap_or_else(|e| {
        tracing::debug!("[maintenance] runner_wedge: state pass failed: {e:#}");
        (remediation::RemediationPolicy::default(), Vec::new())
    });
    for action in &actions {
        remediate_wedge(action, &policy).await;
    }
    Ok(())
}

impl WedgeConfig {
    fn defaults() -> Self {
        Self {
            enabled: false,
            prefix: DEFAULT_WEDGE_PREFIX.to_owned(),
            max_age_secs: DEFAULT_WEDGE_MAX_AGE_MIN * 60,
            stall_ticks: tick_count(DEFAULT_WEDGE_STALL_TICKS),
            min_cpu_pct: cpu_percent(DEFAULT_WEDGE_MIN_CPU_PCT),
        }
    }
}

fn read_wedge_config(conn: &rusqlite::Connection) -> anyhow::Result<WedgeConfig> {
    let enabled =
        db::settings::get(conn, "ci.runner.wedge.enabled")?.is_some_and(|v| is_truthy(&v));
    let prefix = db::settings::get(conn, "ci.runner.wedge.container_prefix")?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_WEDGE_PREFIX.to_owned());
    let max_age_min = threshold(
        conn,
        "ci.runner.wedge.max_age_min",
        DEFAULT_WEDGE_MAX_AGE_MIN,
    );
    let stall_ticks = threshold(
        conn,
        "ci.runner.wedge.stall_ticks",
        DEFAULT_WEDGE_STALL_TICKS,
    );
    let min_cpu_pct = threshold(
        conn,
        "ci.runner.wedge.min_cpu_pct",
        DEFAULT_WEDGE_MIN_CPU_PCT,
    );
    Ok(WedgeConfig {
        enabled,
        prefix,
        max_age_secs: max_age_min.max(0) * 60,
        stall_ticks: tick_count(stall_ticks),
        min_cpu_pct: cpu_percent(min_cpu_pct),
    })
}

fn advance_wedge_streaks(
    conn: &rusqlite::Connection,
    cfg: &WedgeConfig,
    observed: &[WedgeObserved],
    now_unix: i64,
) -> anyhow::Result<Vec<WedgeAction>> {
    let mut actions: Vec<WedgeAction> = Vec::new();
    for o in observed {
        let streak_key = format!("{WEDGE_STREAK_PREFIX}{}", o.id);
        let prev: u32 = db::settings::get(conn, &streak_key)?
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        let streak = o
            .cpu_pct
            .map_or(0, |cpu| next_streak(prev, cpu, cfg.min_cpu_pct));
        db::settings::set(conn, &streak_key, &streak.to_string())?;

        let age = o.started_unix.map_or(0, |s| age_secs(s, now_unix));
        let wedged =
            o.started_unix.is_some() && is_wedged(age, cfg.max_age_secs, streak, cfg.stall_ticks);
        let alerted_key = format!("{WEDGE_ALERTED_PREFIX}{}", o.id);
        if wedged && db::settings::get(conn, &alerted_key)?.is_none() {
            actions.push(WedgeAction {
                id: o.id.clone(),
                name: o.name.clone(),
                age_min: age / 60,
                cpu_pct: o.cpu_pct.unwrap_or(0.0),
                streak,
            });
        }
    }
    Ok(actions)
}

fn forget_vanished_containers(
    conn: &rusqlite::Connection,
    observed: &[WedgeObserved],
) -> anyhow::Result<()> {
    let present: std::collections::HashSet<&str> = observed.iter().map(|o| o.id.as_str()).collect();
    for prefix in [WEDGE_STREAK_PREFIX, WEDGE_ALERTED_PREFIX] {
        for (key, _) in db::settings::list_prefix(conn, prefix)? {
            let id = key.strip_prefix(prefix).unwrap_or(&key);
            if !present.contains(id)
                && let Err(e) = db::settings::delete(conn, &key)
            {
                tracing::debug!("[maintenance] runner_wedge: state cleanup {key}: {e:#}");
            }
        }
    }
    Ok(())
}

async fn remediate_wedge(action: &WedgeAction, policy: &remediation::RemediationPolicy) {
    let killed = policy.acts() && docker_kill(&action.id).await;
    if !(policy.notifies() || killed) {
        return;
    }
    emit_wedge_event(action, killed).await;
    let alerted_key = format!("{WEDGE_ALERTED_PREFIX}{}", action.id);
    let r = db::pool::with_pooled_or_open(|conn| {
        db::settings::set(conn, &alerted_key, "1")?;
        Ok(())
    });
    if let Err(e) = r {
        tracing::debug!("[maintenance] runner_wedge: dedup persist failed: {e:#}");
    }
}

async fn observe_wedge_candidates(cfg: &WedgeConfig) -> Vec<WedgeObserved> {
    let ps = docker_output(&[
        "ps",
        "--no-trunc",
        "--filter",
        &format!("name={}", cfg.prefix),
        "--format",
        "{{.ID}}\t{{.Names}}\t{{.CreatedAt}}",
    ])
    .await;
    let mut candidates: Vec<(String, String, String)> = Vec::new();
    for line in ps.lines() {
        let mut cols = line.split('\t');
        let (Some(id), Some(name), created) = (cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        if matches_runner_prefix(name, &cfg.prefix) {
            candidates.push((
                id.to_owned(),
                name.to_owned(),
                created.unwrap_or("").to_owned(),
            ));
        }
    }
    if candidates.is_empty() {
        return Vec::new();
    }

    let stats = docker_output(&[
        "stats",
        "--no-stream",
        "--format",
        "{{.Container}}\t{{.CPUPerc}}",
    ])
    .await;
    let cpu_rows: Vec<(String, f64)> = stats
        .lines()
        .filter_map(|l| {
            let mut c = l.split('\t');
            let token = c.next()?.trim().to_owned();
            let pct = parse_cpu_pct(c.next()?)?;
            Some((token, pct))
        })
        .collect();

    let mut observed = Vec::new();
    for (id, name, created) in candidates {
        let started_raw =
            docker_output(&["inspect", "--format", "{{.State.StartedAt}}", &id]).await;
        let started_unix =
            parse_container_start(started_raw.trim()).or_else(|| parse_container_start(&created));
        let cpu_pct = cpu_rows
            .iter()
            .find(|(token, _)| *token == name || id.starts_with(token.as_str()))
            .map(|(_, pct)| *pct);
        observed.push(WedgeObserved {
            id,
            name,
            started_unix,
            cpu_pct,
        });
    }
    observed
}

async fn docker_output(args: &[&str]) -> String {
    let fut = async {
        utils::privileged::host_command("docker")?
            .args(args)
            .output()
            .await
    };
    match tokio::time::timeout(Duration::from_secs(15), fut).await {
        Ok(Ok(o)) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(Ok(o)) => {
            tracing::debug!(
                "[maintenance] runner_wedge docker {:?} exited {}: {}",
                args,
                o.status,
                String::from_utf8_lossy(&o.stderr).trim()
            );
            String::new()
        }
        Ok(Err(e)) => {
            tracing::debug!("[maintenance] runner_wedge docker {args:?} spawn: {e:#}");
            String::new()
        }
        Err(_) => {
            tracing::debug!("[maintenance] runner_wedge docker {args:?} timed out");
            String::new()
        }
    }
}

async fn docker_kill(id: &str) -> bool {
    let fut = async {
        utils::privileged::host_command("docker")?
            .args(["kill", id])
            .output()
            .await
    };
    match tokio::time::timeout(Duration::from_secs(15), fut).await {
        Ok(Ok(o)) if o.status.success() => {
            tracing::warn!("[maintenance] runner_wedge: killed wedged container {id}");
            true
        }
        Ok(Ok(o)) => {
            tracing::warn!(
                "[maintenance] runner_wedge: docker kill {id} exited {}: {}",
                o.status,
                String::from_utf8_lossy(&o.stderr).trim()
            );
            false
        }
        Ok(Err(e)) => {
            tracing::warn!("[maintenance] runner_wedge: docker kill {id} spawn: {e:#}");
            false
        }
        Err(_) => {
            tracing::warn!("[maintenance] runner_wedge: docker kill {id} timed out");
            false
        }
    }
}

async fn emit_wedge_event(action: &WedgeAction, killed: bool) {
    let host = sysinfo::System::host_name().unwrap_or_else(|| "this host".to_owned());
    let verb = if killed { "killed" } else { "flagged" };
    let title = format!("wedged gitea runner container {verb} on {host}");
    let body = format!(
        "Container {} on {host} has been Up ~{} min with observed CPU {:.2}% across {} consecutive idle check(s) — the frozen-job-holding-a-runner-slot signature. Action: {}.",
        action.name,
        action.age_min,
        action.cpu_pct,
        action.streak,
        if killed {
            "killed (docker kill)"
        } else {
            "flagged only (policy did not authorize kill)"
        }
    );
    let event = Event::new(
        EventClass::Alert,
        Severity::Warn,
        title,
        "system.maintenance.runner_wedge",
    )
    .with_host(host)
    .with_body(body);
    drop(notifications::emit(&event).await);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn_with_settings() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at TEXT
            );",
        )
        .unwrap();
        conn
    }

    fn volume(mount: &str, total_gb: u64, avail_gb: u64) -> LocalVolume {
        LocalVolume {
            mount: mount.into(),
            total: total_gb * GIB,
            avail: avail_gb * GIB,
        }
    }

    #[test]
    fn a_sample_names_the_volume_its_free_space_and_the_thresholds() {
        let t = system_storage::disk_guard::DiskGuardConfig::default().thresholds();
        let s = sample(&volume("/data", 300, 34), &t);
        assert_eq!(s.level, DiskLevel::Warn);
        assert!(
            s.cause.starts_with("/data has 34 GB free of 300 GB ("),
            "{}",
            s.cause
        );
        assert!(
            s.cause.contains("critical below 5% or 10 GB"),
            "{}",
            s.cause
        );
        assert_eq!(sample(&volume("/data", 1000, 500), &t).level, DiskLevel::Ok);
        assert_eq!(
            sample(&volume("/data", 1000, 9), &t).level,
            DiskLevel::Critical
        );
    }

    #[test]
    fn the_worst_volume_is_the_highest_level_then_least_free() {
        let t = system_storage::disk_guard::DiskGuardConfig::default().thresholds();
        let samples = vec![
            sample(&volume("/a", 1000, 500), &t),
            sample(&volume("/b", 1000, 20), &t),
            sample(&volume("/c", 1000, 25), &t),
        ];
        assert_eq!(worst(&samples).map(|s| s.mount.as_str()), Some("/b"));
        assert_eq!(worst(&[]), None);
    }

    #[test]
    fn the_low_disk_offer_plans_only_the_safe_classes() {
        let t = system_storage::disk_guard::DiskGuardConfig::default().thresholds();
        let r = low_disk_remedy("mint", &sample(&volume("/data", 1000, 34), &t));
        let Some(contract::Remediation::Automatic { args, .. }) = r.actions.first() else {
            panic!("the cleanup offer comes first");
        };
        let classes: Vec<system_storage::disk_guard::CleanupClass> =
            serde_json::from_value(args.0["classes"].clone()).unwrap();
        assert_eq!(
            classes,
            system_storage::disk_guard::CleanupClass::SAFE.to_vec()
        );
        assert!(!classes.contains(&system_storage::disk_guard::CleanupClass::Worktrees));
    }

    #[test]
    fn auto_cleanup_waits_out_its_backoff() {
        let start = Instant::now();
        *LAST_AUTO_CLEANUP.lock().unwrap() = None;
        assert!(auto_cleanup_due(start));
        assert!(!auto_cleanup_due(start + Duration::from_mins(5)));
        assert!(auto_cleanup_due(start + AUTO_CLEANUP_BACKOFF));
    }

    #[test]
    fn the_last_level_is_kept_in_memory() {
        remember("/mem-test", DiskLevel::Critical);
        assert_eq!(remembered("/mem-test"), Some(DiskLevel::Critical));
        assert_eq!(remembered("/never-seen"), None);
    }

    #[test]
    fn posix_free_space_is_what_the_volume_can_write_now() {
        let avail = posix_avail(std::path::Path::new("/")).unwrap();
        assert!(avail > 0);
    }

    #[test]
    fn a_low_disk_remedy_offers_the_cleanup_plan_first() {
        let t = system_storage::disk_guard::DiskGuardConfig::default().thresholds();
        let r = low_disk_remedy("mint", &sample(&volume("/data", 1000, 34), &t));
        assert_eq!(r.id, "disk.low");
        assert_eq!(r.title, "Disk low on mint: 34 GB free");
        assert!(matches!(
            r.actions.first(),
            Some(contract::Remediation::Automatic { tool, .. }) if tool == "disk.cleanup"
        ));
    }

    #[test]
    fn only_data_volumes_are_sampled_on_macos() {
        if cfg!(target_os = "macos") {
            assert!(is_data_volume("/System/Volumes/Data"));
            assert!(is_data_volume("/Volumes/ext"));
            assert!(!is_data_volume("/"));
            assert!(!is_data_volume("/System/Volumes/VM"));
        } else {
            assert!(is_data_volume("/"));
        }
    }

    #[test]
    fn threshold_returns_default_when_unset() {
        let conn = conn_with_settings();
        assert_eq!(
            threshold(&conn, "db.maintenance.warn_bytes", DEFAULT_WARN_BYTES),
            DEFAULT_WARN_BYTES
        );
    }

    #[test]
    fn threshold_reads_override_when_present() {
        let conn = conn_with_settings();
        db::settings::set(&conn, "db.maintenance.max_bytes", "12345").unwrap();
        assert_eq!(
            threshold(&conn, "db.maintenance.max_bytes", DEFAULT_MAX_BYTES),
            12345
        );
    }

    #[test]
    fn threshold_trims_whitespace() {
        let conn = conn_with_settings();
        db::settings::set(&conn, "k", "  777  ").unwrap();
        assert_eq!(threshold(&conn, "k", 1), 777);
    }

    #[test]
    fn threshold_falls_back_on_unparseable_value() {
        let conn = conn_with_settings();
        db::settings::set(&conn, "k", "not-a-number").unwrap();
        assert_eq!(
            threshold(&conn, "k", DEFAULT_MIN_VACUUM_BYTES),
            DEFAULT_MIN_VACUUM_BYTES
        );
    }

    #[test]
    fn threshold_accepts_negative_override() {
        let conn = conn_with_settings();
        db::settings::set(&conn, "k", "-5").unwrap();
        assert_eq!(threshold(&conn, "k", 100), -5);
    }

    #[test]
    fn should_install_baseline_only_when_absent() {
        assert!(should_install_baseline(false));
        assert!(!should_install_baseline(true));
    }

    #[test]
    fn should_emit_on_increase() {
        assert!(should_emit(DiskLevel::Ok, DiskLevel::Warn));
        assert!(should_emit(DiskLevel::Warn, DiskLevel::Critical));
        assert!(should_emit(DiskLevel::Ok, DiskLevel::Critical));
    }

    #[test]
    fn should_emit_on_recovery_to_ok() {
        assert!(should_emit(DiskLevel::Warn, DiskLevel::Ok));
        assert!(should_emit(DiskLevel::Critical, DiskLevel::Ok));
    }

    #[test]
    fn should_not_emit_when_unchanged() {
        assert!(!should_emit(DiskLevel::Ok, DiskLevel::Ok));
        assert!(!should_emit(DiskLevel::Warn, DiskLevel::Warn));
        assert!(!should_emit(DiskLevel::Critical, DiskLevel::Critical));
    }

    #[test]
    fn should_not_emit_on_partial_drop() {
        assert!(!should_emit(DiskLevel::Critical, DiskLevel::Warn));
    }

    #[test]
    fn disk_level_token_roundtrips() {
        for l in [DiskLevel::Ok, DiskLevel::Warn, DiskLevel::Critical] {
            assert_eq!(DiskLevel::parse(l.as_token()), l);
        }
        assert_eq!(DiskLevel::parse(""), DiskLevel::Ok);
        assert_eq!(DiskLevel::parse("bogus"), DiskLevel::Ok);
    }

    #[test]
    fn parse_df_root_reads_capacity_and_avail() {
        let out = "Filesystem     1024-blocks     Used Available Capacity Mounted on\n\
                   /dev/rootfs       10485760  6291456   4194304      60% /\n";
        let u = parse_df_root(out).expect("should parse");
        assert_eq!(u.used_pct, 60);
        assert_eq!(u.mount, "/");
        assert_eq!(u.total_gb, 10);
        assert_eq!(u.avail_gb, 4);
    }

    #[test]
    fn parse_df_root_rejects_header_only_and_garbage() {
        assert!(
            parse_df_root("Filesystem 1024-blocks Used Available Capacity Mounted on\n").is_none()
        );
        assert!(parse_df_root("").is_none());
        assert!(parse_df_root("not a df table at all\n").is_none());
    }

    #[test]
    fn runner_cache_trim_is_not_scheduled() {
        let src = include_str!("maintenance.rs");
        assert!(!src.contains(concat!("system.maintenance.", "runner_cache\"")));
        assert!(!src.contains(concat!("ci.runner.cache.", "dir")));
    }

    #[test]
    fn guest_disk_key_namespaces_by_vmid() {
        assert_eq!(guest_disk_key("100", "/"), "disk_alert_level:guest:100:/");
    }

    #[test]
    fn db_size_pass_defaults_are_ordered() {
        const {
            assert!(DEFAULT_WARN_BYTES < DEFAULT_MAX_BYTES);
            assert!(DEFAULT_MIN_VACUUM_BYTES < DEFAULT_WARN_BYTES);
            assert!(FREE_RATIO_TRIGGER > 0.0 && FREE_RATIO_TRIGGER < 1.0);
        }
    }

    #[test]
    fn db_size_pass_default_has_no_warnings() {
        let pass = DbSizePass::default();
        assert!(pass.warnings.is_empty());
    }

    fn with_temp_db<R>(f: impl FnOnce() -> R) -> R {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), f)
    }

    #[test]
    fn db_size_pass_on_fresh_db_stays_under_warn_threshold() {
        let pass = with_temp_db(db_size_pass);
        assert!(
            pass.warnings.is_empty(),
            "fresh db should not warn: {:?}",
            pass.warnings.iter().map(|e| &e.title).collect::<Vec<_>>()
        );
    }

    #[test]
    fn db_size_pass_warns_when_over_configured_warn_bytes() {
        let pass = with_temp_db(|| {
            db::pool::with_pooled_or_open(|conn| {
                db::settings::set(conn, "db.maintenance.warn_bytes", "1").unwrap();
                Ok(())
            })
            .unwrap();
            db_size_pass()
        });
        assert_eq!(pass.warnings.len(), 1, "expected exactly one size warning");
        let ev = &pass.warnings[0];
        assert_eq!(ev.source, "system.maintenance.db_size");
        assert!(
            ev.title.contains("orca.db is"),
            "unexpected title: {}",
            ev.title
        );
        assert!(matches!(ev.severity, Severity::Warn));
    }

    async fn with_temp_db_async<F, Fut, R>(f: F) -> R
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = R>,
    {
        let dir = tempfile::tempdir().unwrap();
        db::with_db_path(dir.path().join("orca.db"), f()).await
    }

    #[tokio::test]
    async fn sweep_tick_completes_on_migrated_db() {
        let res = with_temp_db_async(sweep_tick).await;
        assert!(res.is_ok(), "sweep_tick failed: {res:?}");
    }

    #[tokio::test]
    async fn migrated_secret_expiry_tick_drops_values_past_their_window() {
        let kept = with_temp_db_async(|| async {
            db::pool::with_pooled_or_open(|conn| {
                secrets::upsert(conn, "p.main.key", "inline", "", None)?;
                secrets::retain_migrated_value(conn, "p.main.key", "v", 0)
            })
            .unwrap();
            migrated_secret_expiry_tick().await.unwrap();
            db::pool::with_pooled_or_open(|conn| {
                db::settings::secret_migrated_value_get(conn, "p.main.key")
            })
            .unwrap()
        })
        .await;
        assert_eq!(kept, None);
    }

    #[tokio::test]
    async fn db_size_tick_completes_on_migrated_db() {
        let res = with_temp_db_async(|| async {
            db::pool::with_pooled_or_open(|conn| {
                db::settings::set(conn, "db.maintenance.warn_bytes", "1").unwrap();
                Ok(())
            })
            .unwrap();
            db_size_tick().await
        })
        .await;
        assert!(res.is_ok(), "db_size_tick failed: {res:?}");
    }

    #[test]
    fn parse_cpu_pct_parses_and_rejects() {
        assert_eq!(parse_cpu_pct("0.00%"), Some(0.0));
        assert_eq!(parse_cpu_pct("12.50%"), Some(12.5));
        assert_eq!(parse_cpu_pct("  3.00% "), Some(3.0));
        assert_eq!(parse_cpu_pct("nan-percent"), None);
        assert_eq!(parse_cpu_pct("12.5"), None);
        assert_eq!(parse_cpu_pct(""), None);
    }

    #[test]
    fn next_streak_extends_below_and_resets_at_or_above() {
        assert_eq!(next_streak(2, 0.0, 1.0), 3);
        assert_eq!(next_streak(2, 0.5, 1.0), 3);
        assert_eq!(next_streak(2, 1.0, 1.0), 0);
        assert_eq!(next_streak(5, 9.0, 1.0), 0);
    }

    #[test]
    fn is_wedged_requires_age_and_streak() {
        assert!(is_wedged(1801, 1800, 2, 2));
        assert!(!is_wedged(1800, 1800, 5, 2));
        assert!(!is_wedged(3600, 1800, 1, 2));
        assert!(is_wedged(3600, 1800, 2, 2));
    }

    #[test]
    fn matches_runner_prefix_startswith_and_blank_matches_nothing() {
        let p = "GITEA-ACTIONS-TASK-";
        assert!(matches_runner_prefix(
            "GITEA-ACTIONS-TASK-1-WORKFLOW-ci-JOB-x-abc",
            p
        ));
        assert!(!matches_runner_prefix("some-other-container", p));
        assert!(!matches_runner_prefix("GITEA-ACTIONS-TASK-1", ""));
        assert!(!matches_runner_prefix("anything", "   "));
    }

    #[test]
    fn age_secs_saturates_non_negative() {
        assert_eq!(age_secs(1000, 2800), 1800);
        assert_eq!(age_secs(2800, 1000), 0);
        assert_eq!(age_secs(1000, 1000), 0);
    }

    #[test]
    fn parse_container_start_handles_rfc3339_and_created_at() {
        let a = parse_container_start("2026-09-14T12:00:00Z").unwrap();
        let b = parse_container_start("2026-09-14 12:00:00 +0000 UTC").unwrap();
        assert_eq!(a, b);
        assert_eq!(parse_container_start("not-a-time"), None);
    }

    #[test]
    fn is_truthy_matrix() {
        for v in ["1", "true", "TRUE", "yes", "on", "  On "] {
            assert!(is_truthy(v), "{v} should be truthy");
        }
        for v in ["0", "false", "no", "off", "", "maybe"] {
            assert!(!is_truthy(v), "{v} should be falsey");
        }
    }

    #[tokio::test]
    async fn docker_runs_through_the_refusing_host_command_seam() {
        assert!(!docker_kill("orca-test-container").await);
        assert!(docker_output(&["ps"]).await.is_empty());
    }
}
