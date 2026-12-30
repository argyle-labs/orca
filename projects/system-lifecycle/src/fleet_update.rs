use std::time::Duration;

use anyhow::{Context, Result};
use derive_tool::orca_tool;

use crate::commands::{SystemUpdateArgs, SystemUpdateResult};
use mesh::fleet_targets::{Target, fleet_targets};
use mesh::subscribe::{self, FleetUpdateEvent, FleetUpdateFrame};
pub use system::fleet::{FleetPluginResult, FleetSystemResult, FleetUpdateOutput, UpdateRowStatus};
use system_plugins::plugin_manager::{
    PluginListArgs, PluginLoadStatus, PluginUpdateArgs, PluginUpdateOutput,
};

const HEALTH_GATE_POLL: Duration = Duration::from_secs(5);
fn run_record_path(started: &utils::time::Timestamp) -> Option<std::path::PathBuf> {
    let dir = contract::config::paths::orca_home()?.join(contract::config::APP_LOGS_SUBDIR);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(run_record_filename(started)))
}

fn run_record_filename(started: &utils::time::Timestamp) -> String {
    format!(
        "fleet-update-{}.json",
        started.to_rfc3339().replace(':', "-")
    )
}

fn persist(out: &FleetUpdateOutput, path: Option<&std::path::Path>) {
    let Some(path) = path else { return };
    match serde_json::to_vec_pretty(out) {
        Ok(bytes) => {
            if let Err(e) = std::fs::write(path, bytes) {
                tracing::warn!(path = %path.display(), error = %e, "fleet-update run record not written");
            }
        }
        Err(e) => tracing::warn!(error = %e, "fleet-update run record not serializable"),
    }
}

#[derive(Default)]
struct FleetProgressSeen {
    notes: usize,
    systems: usize,
    errors: usize,
}

fn publish_new_progress(out: &FleetUpdateOutput, seen: &mut FleetProgressSeen) {
    for note in out.notes.iter().skip(seen.notes) {
        subscribe::publish_fleet_update(FleetUpdateEvent::of(&FleetUpdateFrame::Note {
            text: note.clone(),
        }));
    }
    seen.notes = seen.notes.max(out.notes.len());
    for row in out.systems.iter().skip(seen.systems) {
        subscribe::publish_fleet_update(FleetUpdateEvent::of(&FleetUpdateFrame::System {
            system: row.clone(),
        }));
    }
    seen.systems = seen.systems.max(out.systems.len());
    for err in out.errors.iter().skip(seen.errors) {
        subscribe::publish_fleet_update(FleetUpdateEvent::of(&FleetUpdateFrame::Error {
            text: err.clone(),
        }));
    }
    seen.errors = seen.errors.max(out.errors.len());
}

const FLEET_LOCK_TTL: Duration = Duration::from_mins(90);

fn fleet_lock_path() -> Option<std::path::PathBuf> {
    Some(contract::config::paths::orca_home()?.join("fleet-update.lock"))
}

#[derive(Debug)]
pub struct FleetLock {
    path: std::path::PathBuf,
}

impl Drop for FleetLock {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.path.display(), error = %e, "fleet lock not released");
        }
    }
}

fn lock_is_stale(started: &str, now: &utils::time::Timestamp) -> bool {
    let Ok(started) = utils::time::Timestamp::parse_rfc3339(started) else {
        return false;
    };
    now.unix_seconds().saturating_sub(started.unix_seconds())
        > i64::try_from(FLEET_LOCK_TTL.as_secs()).unwrap_or(i64::MAX)
}

#[derive::orca_struct(no_schema, default, verbatim, no_clone, no_debug)]
#[serde(default)]
struct LockRecord {
    host: String,
    pid: Option<u32>,
    started_at: String,
}

fn lock_refusal(rec: &LockRecord) -> String {
    let host = if rec.host.is_empty() {
        "unknown"
    } else {
        &rec.host
    };
    let started = if rec.started_at.is_empty() {
        "unknown time"
    } else {
        &rec.started_at
    };
    let pid = rec.pid.map(|p| format!(" pid {p}")).unwrap_or_default();
    format!(
        "a fleet roll is already in flight (started by {host}{pid} at {started}) — \
         the fleet must never be updated concurrently, because each run's health gate \
         would be judging a version the other run is changing underneath it. Wait for \
         it, or pass `--fleet-option break-lock` if that run is genuinely stuck."
    )
}

fn lock_record(now: &utils::time::Timestamp) -> Vec<u8> {
    let rec = LockRecord {
        host: system::host_identity::cli_hostname_or_fallback(),
        pid: Some(std::process::id()),
        started_at: now.to_rfc3339(),
    };
    serde_json::to_vec_pretty(&rec).unwrap_or_default()
}

pub fn acquire_fleet_lock(
    break_lock: bool,
    now: &utils::time::Timestamp,
) -> Result<Option<FleetLock>, String> {
    let Some(path) = fleet_lock_path() else {
        return Ok(None);
    };
    acquire_fleet_lock_at(path, break_lock, now)
}

fn acquire_fleet_lock_at(
    path: std::path::PathBuf,
    break_lock: bool,
    now: &utils::time::Timestamp,
) -> Result<Option<FleetLock>, String> {
    use std::io::Write as _;
    if let Some(dir) = path.parent()
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        tracing::warn!(dir = %dir.display(), error = %e, "fleet lock dir not created");
    }
    for _ in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(e) = file.write_all(&lock_record(now)) {
                    tracing::warn!(path = %path.display(), error = %e, "fleet lock not written");
                }
                return Ok(Some(FleetLock { path }));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let rec: LockRecord = std::fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default();
                if !break_lock && !lock_is_stale(&rec.started_at, now) {
                    return Err(lock_refusal(&rec));
                }
                if let Err(e) = std::fs::remove_file(&path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(format!(
                        "stale fleet lock {} not removable: {e}",
                        path.display()
                    ));
                }
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "fleet lock not taken");
                return Ok(None);
            }
        }
    }
    Err("another roll took the fleet lock at the same moment; retry".to_owned())
}

impl FleetLock {
    pub fn renew(&self) {
        let tmp = self.path.with_extension("renew");
        let written = std::fs::write(&tmp, lock_record(&utils::time::now()))
            .and_then(|()| std::fs::rename(&tmp, &self.path));
        if let Err(e) = written {
            tracing::warn!(path = %self.path.display(), error = %e, "fleet lock not renewed");
        }
    }
}

fn norm(v: &str) -> &str {
    v.trim_start_matches('v')
}

pub async fn dispatch_at<T: contract::OrcaTool>(
    t: &Target,
    args: T::Args,
    ctx: &contract::ToolCtx,
) -> Result<T::Output> {
    if t.is_local {
        <T as contract::OrcaTool>::run(args, ctx).await
    } else {
        dispatch::cli::exec_remote::<T>(&t.peer_ref, args, ctx).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateTiming {
    pub poll: Duration,
    pub probes: u32,
    pub stable: u32,
}

impl GateTiming {
    pub const APPLY: Self = Self {
        poll: HEALTH_GATE_POLL,
        probes: 36,
        stable: 2,
    };
    pub const RECOVERY: Self = Self {
        poll: HEALTH_GATE_POLL,
        probes: 72,
        stable: 2,
    };

    fn window_secs(self) -> u64 {
        self.poll.as_secs().saturating_mul(u64::from(self.probes))
    }
}

#[must_use]
pub fn gate_converged(out: &system::fleet::SystemUpdateOutput, target: &str) -> bool {
    !out.current_version.is_empty() && norm(&out.current_version) == norm(target)
}

pub async fn health_gate(
    t: &Target,
    target: &str,
    ctx: &contract::ToolCtx,
    timing: GateTiming,
) -> std::result::Result<(), String> {
    let mut probe_ctx = ctx.clone();
    probe_ctx.set_dry_run(true);
    let mut streak = 0;
    let mut last = String::from("no probe answered");
    for _ in 0..timing.probes {
        tokio::time::sleep(timing.poll).await;
        let probe = SystemUpdateArgs {
            self_only: true,
            ..Default::default()
        };
        match dispatch_at::<crate::commands::SystemUpdate>(t, probe, &probe_ctx).await {
            Ok(SystemUpdateResult::Update(out)) if gate_converged(&out, target) => {
                streak += 1;
                if streak >= timing.stable {
                    return Ok(());
                }
            }
            Ok(SystemUpdateResult::Update(out)) => {
                streak = 0;
                last = format!("it reports {}", out.current_version);
            }
            Ok(_) => {
                streak = 0;
                last = "unexpected non-update system.update result".into();
            }
            Err(e) => {
                streak = 0;
                let msg = e.to_string();
                if net::probe_error::classify(&msg) == net::probe_error::ProbeErrorClass::Permanent
                {
                    return Err(format!(
                        "health-gate cannot verify {target}: {msg} (unretryable)"
                    ));
                }
                last = msg;
            }
        }
    }
    Err(format!(
        "health-gate saw no {} consecutive probes on {target} within {}s; last: {last}",
        timing.stable,
        timing.window_secs()
    ))
}

const ASLEEP_SKIPPED: &str = "asleep, skipped";

fn leg_ctx(ctx: &contract::ToolCtx, execute: bool) -> contract::ToolCtx {
    let mut leg = ctx.clone();
    if !execute {
        leg.set_dry_run(true);
    }
    leg
}

fn leg_args(leg: Leg<'_>) -> SystemUpdateArgs {
    SystemUpdateArgs {
        self_only: true,
        dry_run_leg: true,
        version: leg.version.map(str::to_owned),
        ..Default::default()
    }
}

async fn run_system(t: &Target, leg: Leg<'_>, ctx: &contract::ToolCtx) -> FleetSystemResult {
    let execute = leg.execute;
    let mut row = FleetSystemResult {
        host: t.host.clone(),
        id: t.peer_id.clone(),
        ..Default::default()
    };
    if !t.is_local && db::reachability::is_asleep(&t.peer_id) {
        row.status = UpdateRowStatus::Asleep;
        row.reason = Some(ASLEEP_SKIPPED.into());
        return row;
    }
    match dispatch_at::<crate::commands::SystemUpdate>(t, leg_args(leg), &leg_ctx(ctx, execute))
        .await
    {
        Ok(SystemUpdateResult::Update(out)) => {
            row.current = Some(out.current_version.clone());
            row.target.clone_from(&out.latest);
            if execute {
                row.applied.clone_from(&out.applied);
            }
            (row.status, row.reason) = system_row_outcome(&out, leg);
        }
        Ok(_) => {
            row.status = UpdateRowStatus::Failed;
            row.reason = Some("unexpected non-update system.update result".into());
        }
        Err(e) => {
            row.status = UpdateRowStatus::Failed;
            row.reason = Some(format!("{e:#}"));
        }
    }
    row
}

fn system_row_outcome(
    out: &system::fleet::SystemUpdateOutput,
    leg: Leg<'_>,
) -> (UpdateRowStatus, Option<String>) {
    let execute = leg.execute;
    let available = out.update_available.or_else(|| {
        let latest = out.latest.as_deref().filter(|l| !l.is_empty())?;
        (!out.current_version.is_empty())
            .then(|| system::update_state::is_update_available(&out.current_version, latest))
    });
    let blocked = out.fetch_blocked == Some(true) && available != Some(false);
    let blocked_reason = || {
        out.fetch_blocked_reason
            .clone()
            .unwrap_or_else(|| "this host cannot fetch release assets".into())
    };
    if !out.errors.is_empty() {
        let errors = out.errors.join("; ");
        return if blocked {
            (
                UpdateRowStatus::Blocked,
                Some(format!("{}; {errors}", blocked_reason())),
            )
        } else {
            (UpdateRowStatus::Failed, Some(errors))
        };
    }
    if execute && out.applied.is_some() {
        return (UpdateRowStatus::Updated, None);
    }
    if leg
        .version
        .is_some_and(|v| norm(v) == norm(&out.current_version))
    {
        return (UpdateRowStatus::UpToDate, None);
    }
    match available {
        Some(true) if blocked => (UpdateRowStatus::Blocked, Some(blocked_reason())),
        Some(true) if execute => {
            if out.notes.is_empty() {
                (
                    UpdateRowStatus::Unknown,
                    Some("host applied nothing and gave no reason".into()),
                )
            } else {
                (UpdateRowStatus::Failed, Some(out.notes.join("; ")))
            }
        }
        Some(true) => (UpdateRowStatus::UpdateAvailable, None),
        Some(false) => (UpdateRowStatus::UpToDate, None),
        None => (
            UpdateRowStatus::Unknown,
            Some("host reported no channel-latest version to compare against".into()),
        ),
    }
}

#[derive(Clone, Copy)]
struct RollMode<'a> {
    execute: bool,
    prerelease: bool,
    name: Option<&'a str>,
    version: Option<&'a str>,
    pins: &'a crate::plugin_pin::HeldPlugins,
}

async fn run_plugins(
    t: &Target,
    mode: RollMode<'_>,
    ctx: &contract::ToolCtx,
    out: &mut FleetUpdateOutput,
) {
    if !t.is_local && db::reachability::is_asleep(&t.peer_id) {
        return;
    }
    let list = match dispatch_at::<system_plugins::plugin_manager::PluginList>(
        t,
        PluginListArgs::default(),
        ctx,
    )
    .await
    {
        Ok(l) => l,
        Err(e) => {
            out.errors
                .push(format!("{}: plugin list failed: {e:#}", t.host));
            return;
        }
    };

    let (installed, pinned): (Vec<_>, Vec<_>) = list
        .plugins
        .into_iter()
        .filter(|p| {
            matches!(
                p.status,
                PluginLoadStatus::Loaded | PluginLoadStatus::InstalledNotLoaded
            ) && mode.name.is_none_or(|want| p.name == want)
        })
        .partition(|p| mode.version.is_some() || mode.pins.of(&p.name, &t.peer_id).is_none());
    out.plugins.extend(pinned.into_iter().map(|p| {
        let version = mode
            .pins
            .of(&p.name, &t.peer_id)
            .unwrap_or_default()
            .to_owned();
        FleetPluginResult {
            host: t.host.clone(),
            id: t.peer_id.clone(),
            reason: Some(format!("pinned to {version}")),
            target: Some(version),
            installed: p.installed_version,
            name: p.name,
            status: UpdateRowStatus::Pinned,
            applied: None,
        }
    }));

    if mode.execute {
        for p in installed {
            let row = probe_or_apply(t, &p.name, p.installed_version.clone(), mode, ctx).await;
            out.plugins.push(row);
        }
        return;
    }
    let probes = installed
        .iter()
        .map(|p| probe_or_apply(t, &p.name, p.installed_version.clone(), mode, ctx));
    out.plugins.extend(futures::future::join_all(probes).await);
}

async fn probe_or_apply(
    t: &Target,
    name: &str,
    installed: Option<String>,
    mode: RollMode<'_>,
    ctx: &contract::ToolCtx,
) -> FleetPluginResult {
    let args = PluginUpdateArgs {
        unsigned: system_plugins::plugin_fetch::Unsigned::Refuse,
        expected_digests: Vec::new(),
        name: Some(name.to_owned()),
        id: None,
        all_systems: None,
        version: mode.version.map(str::to_owned),
        prereleases: system_plugins::plugin_fetch::Prereleases::included(mode.prerelease),
    };
    let mut row = FleetPluginResult {
        host: t.host.clone(),
        id: t.peer_id.clone(),
        name: name.to_owned(),
        installed,
        ..Default::default()
    };
    if row
        .installed
        .as_deref()
        .is_some_and(system_plugins::install_record::is_unstamped)
    {
        row.status = UpdateRowStatus::Unknown;
        row.reason = Some(PREDATES_INSTALL_RECORDS.to_owned());
        return row;
    }
    match dispatch_at::<system_plugins::plugin_manager::PluginUpdate>(
        t,
        args,
        &leg_ctx(ctx, mode.execute),
    )
    .await
    {
        Ok(out) => {
            (row.status, row.reason, row.applied) = plugin_row_outcome(&out);
            row.target = (!out.target_version.is_empty()).then_some(out.target_version);
            row.installed = out.installed_version;
        }
        Err(e) => {
            row.status = UpdateRowStatus::Failed;
            row.reason = Some(format!("{e:#}"));
        }
    }
    row
}

const PREDATES_INSTALL_RECORDS: &str = "remote predates install records; update it first";

fn plugin_row_outcome(
    out: &PluginUpdateOutput,
) -> (UpdateRowStatus, Option<String>, Option<String>) {
    let target = out.target_version.as_str();
    if target.is_empty() {
        return (UpdateRowStatus::Unknown, Some(out.note.clone()), None);
    }
    if let Some(e) = out.load_error.as_ref().filter(|_| !out.executed) {
        return (
            UpdateRowStatus::UpdateAvailable,
            Some(format!("installed, failed to load: {e}")),
            None,
        );
    }
    let installed = out.installed_version.as_deref();
    let changed = installed.is_none_or(|cur| norm(cur) != norm(target));
    if out.executed && changed {
        return (UpdateRowStatus::Updated, None, Some(target.to_owned()));
    }
    if out.update_available && !out.executed {
        return (UpdateRowStatus::UpdateAvailable, None, None);
    }
    match installed {
        Some(cur) if system::update_state::is_newer_full(cur, target) => (
            UpdateRowStatus::UpToDate,
            Some("installed version newer than catalog".into()),
            None,
        ),
        _ => (UpdateRowStatus::UpToDate, None, None),
    }
}

pub async fn fleet_update(
    req: system::fleet::FleetUpdateRequest,
    ctx: &contract::ToolCtx,
) -> Result<FleetUpdateOutput> {
    let execute = req.execute && !ctx.dry_run();
    let started = utils::time::now();
    let mut run = FleetRun::start(execute, &started);

    let _lock = if execute {
        match acquire_fleet_lock(req.lock == system::fleet::FleetLockPolicy::Break, &started) {
            Ok(l) => l,
            Err(refusal) => return Ok(run.refuse(refusal)),
        }
    } else {
        None
    };

    let targets = match dialable_targets() {
        Ok(t) => t,
        Err(refusal) => return Ok(run.refuse(refusal)),
    };
    run.checkpoint();

    let plan = FleetPlan {
        prerelease: system::update_state::prerelease_for_this_host(req.prerelease),
        daemons_only: req.scope == system::fleet::FleetUpdateScope::DaemonsOnly,
    };
    let version = req.version.as_deref();
    let targets = if let Some(v) = version {
        run.note(format!("rolling every system to {v}"));
        targets
    } else {
        run.note("rolling each system to the newest release on its own channel".to_owned());
        skip_pinned(targets, &mut run)
    };
    if !execute {
        probe_fleet(&targets, plan, version, ctx, &mut run).await;
        return Ok(run.out);
    }
    roll_remote_daemons(&targets, version, ctx, &mut run).await;
    roll_plugins(&targets, plan, ctx, &mut run).await;
    roll_local_daemon(&targets, version, ctx, &mut run).await;
    Ok(run.out)
}

fn skip_pinned(targets: Vec<Target>, run: &mut FleetRun) -> Vec<Target> {
    let pins = match crate::update_pin::PinTable::load() {
        Ok(pins) => pins,
        Err(e) => {
            run.out
                .errors
                .push(format!("cannot read version pins: {e:#}"));
            return Vec::new();
        }
    };
    let (pinned, rolling): (Vec<Target>, Vec<Target>) = targets
        .into_iter()
        .partition(|t| pins.of(&t.peer_id).is_some());
    for t in pinned {
        let version = pins.of(&t.peer_id).unwrap_or_default().to_owned();
        run.out.systems.push(FleetSystemResult {
            host: t.host,
            id: t.peer_id,
            status: UpdateRowStatus::Pinned,
            reason: Some(format!("pinned to {version}")),
            target: Some(version),
            ..Default::default()
        });
    }
    rolling
}

#[derive(Clone, Copy)]
struct Leg<'a> {
    execute: bool,
    version: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct FleetPlan {
    prerelease: bool,
    daemons_only: bool,
}

struct FleetRun {
    out: FleetUpdateOutput,
    record: Option<std::path::PathBuf>,
    progress_seen: FleetProgressSeen,
}

impl FleetRun {
    fn start(execute: bool, started: &utils::time::Timestamp) -> Self {
        let mut out = FleetUpdateOutput {
            dry_run: !execute,
            ..Default::default()
        };
        let record = run_record_path(started);
        if let Some(p) = record.as_deref() {
            out.run_record = Some(p.display().to_string());
            out.notes.push(format!("run record: {}", p.display()));
        }
        Self {
            out,
            record,
            progress_seen: FleetProgressSeen::default(),
        }
    }

    fn checkpoint(&mut self) {
        persist(&self.out, self.record.as_deref());
        publish_new_progress(&self.out, &mut self.progress_seen);
    }

    fn refuse(mut self, refusal: String) -> FleetUpdateOutput {
        self.out.errors.push(refusal);
        self.checkpoint();
        self.out
    }

    fn note(&mut self, note: String) {
        tracing::info!("{note}");
        self.out.notes.push(note);
    }
}

fn dialable_targets() -> Result<Vec<Target>, String> {
    let targets = fleet_targets().map_err(|e| format!("enumerate fleet peers: {e:#}"))?;
    if targets.iter().any(|t| !t.is_local)
        && let Some(refusal) =
            controller_dial_readiness(&mesh::pki_dir(), utils::build_info::version())
    {
        return Err(refusal);
    }
    Ok(targets)
}

async fn probe_fleet(
    targets: &[Target],
    plan: FleetPlan,
    version: Option<&str>,
    ctx: &contract::ToolCtx,
    run: &mut FleetRun,
) {
    let leg = Leg {
        execute: false,
        version,
    };
    let held = crate::plugin_pin::HeldPlugins::load().unwrap_or_else(|e| {
        run.out
            .errors
            .push(format!("cannot read plugin pins: {e:#}"));
        crate::plugin_pin::HeldPlugins::default()
    });
    let pins = &held;
    let probes = targets.iter().map(|t| async move {
        let row = run_system(t, leg, ctx).await;
        let mut plugins = FleetUpdateOutput::default();
        if !plan.daemons_only {
            let mode = RollMode {
                execute: false,
                prerelease: plan.prerelease,
                name: None,
                version: None,
                pins,
            };
            run_plugins(t, mode, ctx, &mut plugins).await;
        }
        (row, plugins)
    });
    for (row, plugins) in futures::future::join_all(probes).await {
        note_system_progress(&row);
        run.out.systems.push(row);
        run.out.plugins.extend(plugins.plugins);
        run.out.errors.extend(plugins.errors);
    }
    run.checkpoint();
}

async fn roll_remote_daemons(
    targets: &[Target],
    version: Option<&str>,
    ctx: &contract::ToolCtx,
    run: &mut FleetRun,
) {
    let leg = Leg {
        execute: true,
        version,
    };
    for t in targets.iter().filter(|t| !t.is_local) {
        let mut row = run_system(t, leg, ctx).await;
        if row.status == UpdateRowStatus::Updated
            && let Some(applied) = row.applied.clone()
        {
            run.note(format!("{}: applied {applied}, health-gating…", t.host));
            let note = match health_gate(t, &applied, ctx, GateTiming::APPLY).await {
                Err(e) => {
                    row.status = UpdateRowStatus::Failed;
                    row.reason = Some(e.clone());
                    format!("{}: {e}", t.host)
                }
                Ok(()) => format!("{}: healthy on {applied}", t.host),
            };
            run.note(note);
        }
        note_system_progress(&row);
        run.out.systems.push(row);
        run.checkpoint();
    }

    let remote_rows: Vec<&FleetSystemResult> = run
        .out
        .systems
        .iter()
        .filter(|r| !r.id.is_empty())
        .collect();
    if let Some(diag) = all_peers_unreached(&remote_rows) {
        tracing::warn!("{diag}");
        run.out.errors.push(diag);
    }

    let applied: Vec<&str> = run
        .out
        .systems
        .iter()
        .filter_map(|r| r.applied.as_deref())
        .collect();
    if let Some(note) = gate_skew_note(utils::build_info::version(), &applied) {
        run.note(note);
    }
}

async fn roll_plugins(
    targets: &[Target],
    plan: FleetPlan,
    ctx: &contract::ToolCtx,
    run: &mut FleetRun,
) {
    if plan.daemons_only {
        run.out.notes.push(
            "plugin phase SKIPPED (--fleet-option daemons-only): no plugin was probed or \
                   updated on any host"
                .to_owned(),
        );
        return;
    }
    let pins = match crate::plugin_pin::HeldPlugins::load() {
        Ok(pins) => pins,
        Err(e) => {
            run.out
                .errors
                .push(format!("cannot read plugin pins: {e:#}"));
            return;
        }
    };
    let mode = RollMode {
        execute: true,
        prerelease: plan.prerelease,
        name: None,
        version: None,
        pins: &pins,
    };
    for t in targets {
        run_plugins(t, mode, ctx, &mut run.out).await;
        run.checkpoint();
    }
}

async fn roll_local_daemon(
    targets: &[Target],
    version: Option<&str>,
    ctx: &contract::ToolCtx,
    run: &mut FleetRun,
) {
    let leg = Leg {
        execute: true,
        version,
    };
    for t in targets.iter().filter(|t| t.is_local) {
        run.note(format!(
            "{}: applying LOCALLY last — this daemon restarts, so the caller's \
             connection drops here; the run record above is the durable copy",
            t.host
        ));
        run.checkpoint();
        let row = run_system(t, leg, ctx).await;
        note_system_progress(&row);
        run.out.systems.push(row);
        run.checkpoint();
    }
}

fn controller_dial_readiness(pki_dir: &std::path::Path, version: &str) -> Option<String> {
    let st = pki::mesh_cert_status(pki_dir, version);
    let mut missing = Vec::new();
    if !st.membership.member {
        missing.push("mesh CA certificate");
    }
    if st.leaf_client.is_none() {
        missing.push("mesh client certificate");
    }
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "controller is not ready to dial the mesh: {} missing from {}. Every peer would be \
         reported unreachable and the fault is LOCAL, not on the targets. If this daemon just \
         restarted, let it finish starting and retry; otherwise re-join the mesh.",
        missing.join(" and "),
        pki_dir.display()
    ))
}

fn is_unreached(msg: &str) -> bool {
    const NEVER_REACHED: &[&str] = &[
        "No route to host",
        "Connection refused",
        "Operation timed out",
        "connection timed out",
        "error sending request",
        "dns error",
        "Network is unreachable",
        "no route to host",
    ];
    NEVER_REACHED.iter().any(|n| msg.contains(n))
}

fn all_peers_unreached(rows: &[&FleetSystemResult]) -> Option<String> {
    if rows.len() < 2 {
        return None;
    }
    if !rows.iter().all(|r| {
        r.status == UpdateRowStatus::Failed
            && r.applied.is_none()
            && r.reason.as_deref().is_some_and(is_unreached)
    }) {
        return None;
    }
    Some(format!(
        "all {} remote hosts were unreachable, every one with a connect-level error. That is \
         overwhelmingly a CONTROLLER-side fault (mesh transport not ready, or this host's own \
         networking), not {} independent target failures — check this host before the peers.",
        rows.len(),
        rows.len()
    ))
}

fn gate_skew_note(controller_version: &str, applied: &[&str]) -> Option<String> {
    let newer = applied
        .iter()
        .find(|v| norm(v) != norm(controller_version))?;
    Some(format!(
        "gate-skew: this controller ran the health-gate logic of {controller_version} for the \
         whole fan-out while rolling peers to {newer} — the controller updates itself LAST, so \
         any health-gate change in {newer} was NOT exercised by this roll. Re-run once this \
         daemon is on {newer} to validate it (#623)."
    ))
}

fn note_system_progress(row: &FleetSystemResult) {
    let reason = row.reason.as_deref().unwrap_or("");
    match row.status {
        UpdateRowStatus::Failed => tracing::warn!(host = %row.host, "FAILED: {reason}"),
        UpdateRowStatus::Blocked => tracing::warn!(host = %row.host, "BLOCKED: {reason}"),
        UpdateRowStatus::Updated => tracing::info!(
            host = %row.host,
            "applied {}",
            row.applied.as_deref().unwrap_or("?")
        ),
        status @ (UpdateRowStatus::UpToDate
        | UpdateRowStatus::UpdateAvailable
        | UpdateRowStatus::Asleep
        | UpdateRowStatus::Pinned
        | UpdateRowStatus::Unknown) => tracing::info!(
            host = %row.host,
            current = row.current.as_deref().unwrap_or("?"),
            target = row.target.as_deref().unwrap_or("?"),
            ?status,
            "probed"
        ),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MeshFleetUpdateHook;

#[async_trait::async_trait]
impl system::fleet::FleetUpdateHook for MeshFleetUpdateHook {
    async fn fleet_update(
        &self,
        req: system::fleet::FleetUpdateRequest,
        ctx: &contract::ToolCtx,
    ) -> Result<FleetUpdateOutput> {
        fleet_update(req, ctx).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MeshPluginFleetUpdateHook;

#[async_trait::async_trait]
impl system::fleet::PluginFleetUpdateHook for MeshPluginFleetUpdateHook {
    async fn plugin_update(
        &self,
        req: system::fleet::PluginFleetRequest,
        ctx: &contract::ToolCtx,
    ) -> Result<system::fleet::PluginFleetOutput> {
        let targets = plugin_targets(fleet_targets()?, &req.scope)?;
        plugin_fleet_update(&targets, &req, ctx).await
    }
}

fn plugin_targets(
    targets: Vec<Target>,
    scope: &system::fleet::PluginFleetScope,
) -> Result<Vec<Target>> {
    use system::fleet::PluginFleetScope;
    let chosen: Vec<Target> = targets
        .into_iter()
        .filter(|t| match scope {
            PluginFleetScope::Local => t.is_local,
            PluginFleetScope::System(id) => t.peer_id.eq_ignore_ascii_case(id),
            PluginFleetScope::AllSystems => true,
        })
        .collect();
    if let PluginFleetScope::System(id) = scope
        && chosen.is_empty()
    {
        return Err(crate::commands::invalid_args(format!(
            "no system with id {id}"
        )));
    }
    Ok(chosen)
}

async fn plugin_fleet_update(
    targets: &[Target],
    req: &system::fleet::PluginFleetRequest,
    ctx: &contract::ToolCtx,
) -> Result<system::fleet::PluginFleetOutput> {
    let pins = crate::plugin_pin::HeldPlugins::load()?;
    let mode = RollMode {
        execute: req.execute,
        prerelease: req.prerelease,
        name: req.name.as_deref(),
        version: req.version.as_deref(),
        pins: &pins,
    };
    let mut out = FleetUpdateOutput::default();
    for t in targets {
        run_plugins(t, mode, ctx, &mut out).await;
    }
    Ok(system::fleet::PluginFleetOutput {
        rows: out.plugins,
        errors: out.errors,
    })
}

fn newest_record_in(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| {
            n.starts_with("fleet-update-")
                && std::path::Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    names.sort();
    names.pop().map(|n| dir.join(n))
}

#[derive::orca_struct(default, no_clone)]
pub struct FleetUpdateStatusOutput {
    #[orca(
        skip_if_none,
        description = "The roll itself, exactly as the run record has it."
    )]
    pub run: Option<FleetUpdateOutput>,
    #[orca(
        skip_if_none,
        description = "Absolute path of the record this came from."
    )]
    pub run_record: Option<String>,
    #[orca(
        skip_if_none,
        description = "Seconds since the record was last written. A roll updates it after every host, so a small age means one is probably still running and a large one means this is the last completed roll. Stated as an age rather than \"running: true/false\" because a controller killed mid-roll leaves a record that nothing will ever finish, and claiming it is live would be a guess."
    )]
    pub record_age_secs: Option<u64>,
    #[orca(
        skip_if_none,
        description = "Why there is nothing to report, when there is nothing."
    )]
    pub note: Option<String>,
}

#[derive::orca_struct(args, copy)]
#[orca(default)]
pub struct FleetUpdateStatusArgs {}

#[orca_tool(
    id = "571ac827-75cf-7dd5-986c-1df54473e9c2",
    domain = "system",
    verb = "update.status",
    description = "Report the outcome of the most recent fleet roll on this host.\n\nA fleet roll takes longer than an MCP client's idle timeout, so the client aborts and the operator is left genuinely unsure what applied — the call reported failure while having done real, partial work (#626). The roll already writes a run record after EVERY host; nothing could read it back, so recovering the outcome meant SSH and a JSON file by hand.\n\nRead-only: it reports what a roll recorded, and never starts or resumes one."
)]
fn fleet_update_status(
    _args: FleetUpdateStatusArgs,
    _ctx: &contract::ToolCtx,
) -> Result<FleetUpdateStatusOutput> {
    let Some(dir) =
        contract::config::paths::orca_home().map(|h| h.join(contract::config::APP_LOGS_SUBDIR))
    else {
        return Ok(FleetUpdateStatusOutput {
            note: Some("no orca home on this host, so no run records are kept".into()),
            ..Default::default()
        });
    };
    let Some(path) = newest_record_in(&dir) else {
        return Ok(FleetUpdateStatusOutput {
            note: Some(format!(
                "no fleet-update run record under {}",
                dir.display()
            )),
            ..Default::default()
        });
    };
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("read run record {}", path.display()))?;
    let run: FleetUpdateOutput = serde_json::from_str(&raw)
        .with_context(|| format!("parse run record {}", path.display()))?;
    let record_age_secs = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs());
    Ok(FleetUpdateStatusOutput {
        run: Some(run),
        run_record: Some(path.display().to_string()),
        record_age_secs,
        note: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mesh::fleet_targets::LOCAL_PEER;

    #[test]
    fn run_record_filename_is_shell_safe_and_sorts_chronologically() {
        let a = run_record_filename(
            &utils::time::Timestamp::parse_rfc3339("2026-09-26T04:05:54Z").unwrap(),
        );
        assert!(!a.contains(':'), "colons are awkward in shells: {a}");
        assert!(
            a.starts_with("fleet-update-")
                && std::path::Path::new(&a)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
            "{a}"
        );
        let b = run_record_filename(
            &utils::time::Timestamp::parse_rfc3339("2026-09-26T05:00:00Z").unwrap(),
        );
        assert!(a < b, "records must sort chronologically: {a} !< {b}");
    }

    #[test]
    fn persist_writes_a_reloadable_report() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rec.json");
        let mut out = FleetUpdateOutput::default();
        out.notes.push("dunmo: healthy on 0.2.1-rc.5".into());
        out.errors.push("brisk: unreachable".into());
        persist(&out, Some(&path));

        let back: FleetUpdateOutput =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(back.notes, out.notes);
        assert_eq!(back.errors, out.errors);
    }

    #[test]
    fn persist_without_a_path_is_a_noop_not_a_panic() {
        persist(&FleetUpdateOutput::default(), None);
    }

    #[test]
    fn the_fleet_lock_is_exclusive_until_released_or_stale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fleet-update.lock");
        let now = utils::time::now();
        let held = acquire_fleet_lock_at(path.clone(), false, &now)
            .unwrap()
            .unwrap();
        let refusal = acquire_fleet_lock_at(path.clone(), false, &now).unwrap_err();
        assert!(refusal.contains("already in flight"), "{refusal}");
        held.renew();
        assert!(
            acquire_fleet_lock_at(path.clone(), false, &now).is_err(),
            "renewal keeps it held"
        );
        drop(held);
        let again = acquire_fleet_lock_at(path.clone(), false, &now).unwrap();
        assert!(again.is_some(), "a released lock is free");
        drop(again);
        std::fs::write(
            &path,
            serde_json::to_vec(&LockRecord {
                host: "gone".into(),
                pid: None,
                started_at: "2020-01-01T00:00:00Z".into(),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(
            acquire_fleet_lock_at(path, false, &now).unwrap().is_some(),
            "a stale lock is taken over"
        );
    }

    #[test]
    fn lock_is_stale_only_past_the_ttl() {
        let start = "2026-09-26T04:00:00Z";
        let at = |s: &str| utils::time::Timestamp::parse_rfc3339(s).unwrap();
        assert!(!lock_is_stale(start, &at("2026-09-26T05:29:00Z")));
        assert!(lock_is_stale(start, &at("2026-09-26T06:00:00Z")));
    }

    #[test]
    fn an_unparseable_lock_timestamp_is_treated_as_held() {
        let now = utils::time::now();
        assert!(!lock_is_stale("", &now));
        assert!(!lock_is_stale("not a timestamp", &now));
    }

    #[test]
    fn lock_refusal_names_the_holder_and_when_it_started() {
        let msg = lock_refusal(&LockRecord {
            host: "harlo".into(),
            pid: Some(4242),
            started_at: "2026-09-26T04:05:54Z".into(),
        });
        assert!(msg.contains("harlo"), "{msg}");
        assert!(msg.contains("4242"), "{msg}");
        assert!(msg.contains("2026-09-26T04:05:54Z"), "{msg}");
        assert!(msg.contains("--fleet-option break-lock"), "{msg}");
    }

    #[test]
    fn lock_refusal_degrades_without_fields() {
        let msg = lock_refusal(&LockRecord::default());
        assert!(msg.contains("unknown"), "{msg}");
        assert!(msg.contains("--fleet-option break-lock"), "{msg}");
    }

    #[test]
    fn norm_strips_leading_v() {
        assert_eq!(norm("v0.1.9"), "0.1.9");
        assert_eq!(norm("0.1.9"), "0.1.9");
    }

    #[tokio::test]
    async fn an_asleep_host_is_skipped_and_says_so() {
        let peer_id = uuid::Uuid::now_v7().to_string();
        db::reachability::mark_asleep(&peer_id, std::time::Instant::now());
        let target = Target {
            host: "brisk".into(),
            peer_ref: peer_id.clone(),
            peer_id: peer_id.clone(),
            is_local: false,
        };
        let ctx =
            contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()));
        let row = run_system(
            &target,
            Leg {
                execute: true,
                version: None,
            },
            &ctx,
        )
        .await;
        assert_eq!(row.status, UpdateRowStatus::Asleep);
        assert_eq!(row.reason.as_deref(), Some("asleep, skipped"));
        let mut plugins = FleetUpdateOutput::default();
        run_plugins(
            &target,
            RollMode {
                execute: true,
                prerelease: false,
                name: None,
                version: None,
                pins: &crate::plugin_pin::HeldPlugins::default(),
            },
            &ctx,
            &mut plugins,
        )
        .await;
        assert!(plugins.errors.is_empty());
        db::reachability::remove(&peer_id);
    }

    #[tokio::test]
    async fn a_remote_reporting_zero_is_unknown_and_never_reinstalled() {
        let target = Target {
            host: "elder".into(),
            peer_ref: "id-elder".into(),
            peer_id: "id-elder".into(),
            is_local: false,
        };
        let ctx =
            contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()));
        let row = probe_or_apply(
            &target,
            "bazarr",
            Some("0".into()),
            RollMode {
                execute: true,
                prerelease: false,
                name: None,
                version: None,
                pins: &crate::plugin_pin::HeldPlugins::default(),
            },
            &ctx,
        )
        .await;
        assert_eq!(row.status, UpdateRowStatus::Unknown);
        assert_eq!(row.reason.as_deref(), Some(PREDATES_INSTALL_RECORDS));
        assert_eq!(row.applied, None);
        assert_eq!(row.id, "id-elder");
    }

    fn fleet_of_three() -> Vec<Target> {
        ["a", "b", "c"]
            .into_iter()
            .map(|h| Target {
                host: h.to_owned(),
                peer_id: format!("id-{h}"),
                peer_ref: format!("id-{h}"),
                is_local: h == "c",
            })
            .collect()
    }

    #[test]
    fn plugin_scopes_pick_the_local_system_one_system_or_all() {
        use system::fleet::PluginFleetScope;
        let hosts = |scope: PluginFleetScope| -> Vec<String> {
            plugin_targets(fleet_of_three(), &scope)
                .unwrap()
                .into_iter()
                .map(|t| t.host)
                .collect()
        };
        assert_eq!(hosts(PluginFleetScope::Local), ["c"]);
        assert_eq!(hosts(PluginFleetScope::System("ID-B".into())), ["b"]);
        assert_eq!(hosts(PluginFleetScope::AllSystems), ["a", "b", "c"]);
        let err = plugin_targets(fleet_of_three(), &PluginFleetScope::System("id-z".into()))
            .expect_err("unknown system");
        assert_eq!(
            err.downcast_ref::<contract::OrcaError>()
                .and_then(|e| e.code.as_deref()),
            Some("args.invalid")
        );
    }

    const PINNED: &str = "019f0000-0000-7000-8000-0000000000c1";
    const FREE: &str = "019f0000-0000-7000-8000-0000000000c2";

    async fn release_server(tag: &str) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/argyle-labs/orca/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"tag_name": tag, "assets": [{}]},
            ])))
            .mount(&server)
            .await;
        server
    }

    async fn probe_own_source(id: &str, server: &wiremock::MockServer) -> FleetSystemResult {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            tmp.path(),
        )));
        std::fs::write(tmp.path().join("machine_id"), id).expect("seed machine_id");
        let api = format!("{}/api/v1/repos/argyle-labs/orca", server.uri());
        let target = Target {
            host: format!("host-{id}"),
            peer_id: id.into(),
            peer_ref: LOCAL_PEER.into(),
            is_local: true,
        };
        db::with_db_path(tmp.path().join("orca.db"), async {
            system::release_source::set(vec![system::release_source::ReleaseSource::Gitea(api)])
                .expect("set sources");
            run_system(
                &target,
                Leg {
                    execute: false,
                    version: None,
                },
                &ctx,
            )
            .await
        })
        .await
    }

    #[tokio::test]
    async fn each_system_in_a_roll_resolves_its_own_release_source() {
        let first = release_server("v998.0.0").await;
        let second = release_server("v999.0.0").await;
        let rows = [
            probe_own_source(FREE, &first).await,
            probe_own_source(PINNED, &second).await,
        ];
        let targets: Vec<Option<&str>> = rows.iter().map(|r| r.target.as_deref()).collect();
        assert_eq!(targets, [Some("v998.0.0"), Some("v999.0.0")], "{rows:?}");
        assert!(
            rows.iter().all(|r| r.status != UpdateRowStatus::Failed),
            "{rows:?}"
        );
    }

    #[test]
    fn a_pinned_version_reaches_a_remote_leg() {
        let args = leg_args(Leg {
            execute: true,
            version: Some("v1.2.3"),
        });
        assert_eq!(args.version.as_deref(), Some("v1.2.3"));
        assert!(args.self_only && args.dry_run_leg);
    }

    fn remote(id: &str) -> Target {
        Target {
            host: format!("host-{id}"),
            peer_id: id.into(),
            peer_ref: id.into(),
            is_local: false,
        }
    }

    #[tokio::test]
    async fn an_unpinned_roll_skips_and_lists_a_pinned_system() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (rolling, out) = db::with_db_path(tmp.path().join("orca.db"), async {
            let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
                tmp.path(),
            )));
            db::pool::Db::process()
                .write(|c| db::settings::set(c, db::config_store::LOCAL_SYSTEM_ID_SETTING, PINNED))
                .expect("seed local id");
            crate::update_pin::update_pin_set(
                crate::update_pin::UpdatePinSetArgs {
                    version: "1.2.3".into(),
                    id: Some(PINNED.parse().expect("system id")),
                },
                &ctx,
            )
            .expect("pin set");
            let mut run = FleetRun {
                out: FleetUpdateOutput::default(),
                record: None,
                progress_seen: FleetProgressSeen::default(),
            };
            let rolling = skip_pinned(vec![remote(PINNED), remote(FREE)], &mut run);
            (rolling, run.out)
        })
        .await;
        assert_eq!(rolling.len(), 1);
        assert_eq!(rolling[0].peer_id, FREE);
        let row = &out.systems[0];
        assert_eq!(row.id, PINNED);
        assert_eq!(row.status, UpdateRowStatus::Pinned);
        assert_eq!(row.reason.as_deref(), Some("pinned to v1.2.3"));
    }

    #[tokio::test]
    async fn dispatch_at_local_runs_in_process_never_mesh_exec() {
        use contract::{OrcaTool, OrcaToolDef};
        use std::sync::Arc;

        #[derive::orca_struct(verbatim, no_clone, no_debug)]
        struct A;
        #[derive::orca_struct(verbatim, no_clone, partial_eq)]
        struct Out {
            ran_local: bool,
        }
        struct Probe;
        impl OrcaToolDef for Probe {
            const ID: &'static str = "e7ecf45c-4197-7531-9ee2-ad6fd051fa14";
            type Args = A;
            type Output = Out;
            const NAME: &'static str = "test.probe";
            const DESCRIPTION: &'static str = "probe";
            const REMOTE_OK: bool = true;
        }
        #[async_trait::async_trait]
        impl OrcaTool for Probe {
            async fn run(_args: A, _ctx: &contract::ToolCtx) -> Result<Out> {
                Ok(Out { ran_local: true })
            }
        }

        let cfg = Arc::new(contract::config::Config::sandboxed());
        let ctx = contract::ToolCtx::new(cfg);

        let local = Target {
            host: "self".into(),
            peer_id: String::new(),
            peer_ref: LOCAL_PEER.to_owned(),
            is_local: true,
        };
        let out = dispatch_at::<Probe>(&local, A, &ctx).await.unwrap();
        assert_eq!(out, Out { ran_local: true });

        let remote = Target {
            host: "peer".into(),
            peer_id: "id-peer".into(),
            peer_ref: "id-peer".into(),
            is_local: false,
        };
        assert!(dispatch_at::<Probe>(&remote, A, &ctx).await.is_err());
    }

    #[test]
    fn declares_no_empty_domain_update_tool() {
        assert!(
            dispatch::cli::ops().all(|o| !o.domain.is_empty()),
            "no op may register with an empty domain"
        );
    }

    #[test]
    fn bare_orca_update_is_a_cli_alias_for_system_update() {
        let root = dispatch::cli::build_root(clap::Command::new("orca"));
        let m = root
            .clone()
            .try_get_matches_from(["orca", "update"])
            .expect("`orca update` must parse");
        let (name, sub) = m.subcommand().expect("update subcommand present");
        assert_eq!(name, "update");
        assert_eq!(sub.get_one::<String>("id"), None);
        assert!(
            root.clone()
                .try_get_matches_from(["orca", "update", "--scope", "fleet"])
                .is_err(),
            "`--scope` must no longer parse"
        );
        assert!(
            root.clone()
                .try_get_matches_from(["orca", "update", "--execute"])
                .is_err(),
            "`--execute` must no longer parse"
        );
        let m = root
            .try_get_matches_from(["orca", "update", "--fleet-option", "prerelease"])
            .expect("`orca update --fleet-option` must parse");
        let (_, sub) = m.subcommand().unwrap();
        assert!(
            sub.get_many::<crate::commands::FleetOption>("fleet_options")
                .is_some_and(|mut o| o.any(|f| *f == crate::commands::FleetOption::Prerelease))
        );
        assert_eq!(
            dispatch::cli::alias_target("update"),
            Some(("system", "update"))
        );
    }

    #[test]
    fn hook_forwards_to_the_fan_out() {
        fn assert_hook<T: system::fleet::FleetUpdateHook>() {}
        assert_hook::<MeshFleetUpdateHook>();
    }

    fn errored(host: &str, err: &str) -> FleetSystemResult {
        FleetSystemResult {
            host: host.into(),
            id: format!("id-{host}"),
            status: UpdateRowStatus::Failed,
            reason: Some(err.into()),
            ..Default::default()
        }
    }

    #[test]
    fn every_peer_unreached_is_reported_as_one_controller_fault() {
        let rows = [
            errored(
                "a",
                "connect 10.0.0.1:12002: No route to host (os error 65)",
            ),
            errored(
                "b",
                "connect 10.0.0.2:12002: No route to host (os error 65)",
            ),
        ];
        let refs: Vec<&FleetSystemResult> = rows.iter().collect();
        let diag = all_peers_unreached(&refs).expect("should diagnose locally");
        assert!(diag.contains("CONTROLLER-side"), "{diag}");
        assert!(diag.contains("all 2 remote hosts"), "{diag}");
    }

    #[test]
    fn a_peer_that_answered_and_refused_is_not_a_controller_fault() {
        let rows = [
            errored(
                "a",
                "connect 10.0.0.1:12002: No route to host (os error 65)",
            ),
            errored(
                "b",
                "mesh/exec refused: system.update: permission denied (ref x)",
            ),
        ];
        let refs: Vec<&FleetSystemResult> = rows.iter().collect();
        assert!(all_peers_unreached(&refs).is_none());
    }

    #[test]
    fn one_unreachable_peer_is_that_peers_problem_not_the_controllers() {
        let rows = [errored("a", "connect 10.0.0.1:12002: No route to host")];
        let refs: Vec<&FleetSystemResult> = rows.iter().collect();
        assert!(all_peers_unreached(&refs).is_none());
    }

    #[test]
    fn a_partially_successful_roll_is_never_blamed_on_the_controller() {
        let ok = FleetSystemResult {
            host: "a".into(),
            id: "id-a".into(),
            applied: Some("0.2.1".into()),
            status: UpdateRowStatus::Updated,
            ..Default::default()
        };
        let rows = [ok, errored("b", "No route to host")];
        let refs: Vec<&FleetSystemResult> = rows.iter().collect();
        assert!(all_peers_unreached(&refs).is_none());

        let gate_failed = FleetSystemResult {
            applied: Some("0.2.1".into()),
            ..errored(
                "a",
                "health-gate timed out; last probe error: Connection refused",
            )
        };
        let rows = [gate_failed, errored("b", "No route to host")];
        let refs: Vec<&FleetSystemResult> = rows.iter().collect();
        assert!(all_peers_unreached(&refs).is_none());
    }

    use system::fleet::SystemUpdateOutput;

    fn sys_out(
        current: &str,
        latest: Option<&str>,
        available: Option<bool>,
        blocked: Option<bool>,
    ) -> SystemUpdateOutput {
        SystemUpdateOutput {
            current_version: current.into(),
            latest: latest.map(Into::into),
            update_available: available,
            fetch_blocked: blocked,
            fetch_blocked_reason: blocked
                .filter(|b| *b)
                .map(|_| "no github_token and no trusted peer".into()),
            ..Default::default()
        }
    }

    fn on_leg(execute: bool) -> Leg<'static> {
        Leg {
            execute,
            version: None,
        }
    }

    #[test]
    fn a_leg_already_on_the_requested_version_is_up_to_date() {
        let out = SystemUpdateOutput {
            current_version: "1.2.3".into(),
            latest: Some("v2.0.0".into()),
            update_available: Some(true),
            notes: vec!["already on v1.2.3".into()],
            ..Default::default()
        };
        let leg = Leg {
            execute: true,
            version: Some("v1.2.3"),
        };
        assert_eq!(
            system_row_outcome(&out, leg),
            (UpdateRowStatus::UpToDate, None)
        );
    }

    #[test]
    fn system_row_status_table() {
        use UpdateRowStatus::*;
        let cases: &[(&str, SystemUpdateOutput, bool, UpdateRowStatus)] = &[
            (
                "current",
                sys_out("0.2.1", Some("0.2.1"), Some(false), Some(false)),
                false,
                UpToDate,
            ),
            (
                "newer",
                sys_out("0.2.0", Some("0.2.1"), Some(true), Some(false)),
                false,
                UpdateAvailable,
            ),
            (
                "blocked",
                sys_out("0.2.0", Some("0.2.1"), Some(true), Some(true)),
                false,
                Blocked,
            ),
            (
                "blocked but current",
                sys_out("0.2.1", Some("0.2.1"), Some(false), Some(true)),
                false,
                UpToDate,
            ),
            (
                "old peer, newer",
                sys_out("0.2.0", Some("0.2.1"), Some(true), None),
                false,
                UpdateAvailable,
            ),
            (
                "old peer, no flag",
                sys_out("0.2.0", Some("0.2.1"), None, None),
                false,
                UpdateAvailable,
            ),
            (
                "old peer, no flag, current",
                sys_out("0.2.1", Some("0.2.1"), None, None),
                false,
                UpToDate,
            ),
            (
                "nothing to compare",
                sys_out("0.2.1", None, None, None),
                false,
                Unknown,
            ),
            (
                "empty latest",
                sys_out("0.2.1", Some(""), None, None),
                false,
                Unknown,
            ),
            (
                "empty current",
                sys_out("", Some("0.2.1"), None, None),
                false,
                Unknown,
            ),
        ];
        for (name, out, execute, want) in cases {
            assert_eq!(system_row_outcome(out, on_leg(*execute)).0, *want, "{name}");
        }
    }

    #[test]
    fn system_row_status_with_errors() {
        use UpdateRowStatus::*;
        let cases: &[(&str, SystemUpdateOutput, bool, UpdateRowStatus)] = &[
            (
                "errors, blocked but current",
                SystemUpdateOutput {
                    errors: vec!["list versions failed: 503".into()],
                    ..sys_out("0.2.1", Some("0.2.1"), Some(false), Some(true))
                },
                true,
                Failed,
            ),
            (
                "errors, blocked, newer",
                SystemUpdateOutput {
                    errors: vec!["apply failed: 404".into()],
                    ..sys_out("0.2.0", Some("0.2.1"), Some(true), Some(true))
                },
                true,
                Blocked,
            ),
        ];
        for (name, out, execute, want) in cases {
            assert_eq!(system_row_outcome(out, on_leg(*execute)).0, *want, "{name}");
        }
    }

    #[test]
    fn a_dry_run_is_never_updated() {
        let mut out = sys_out("0.2.0", Some("0.2.1"), Some(true), Some(false));
        out.applied = Some("0.2.1".into());
        assert_eq!(
            system_row_outcome(&out, on_leg(false)).0,
            UpdateRowStatus::UpdateAvailable
        );
        assert_eq!(
            system_row_outcome(&out, on_leg(true)),
            (UpdateRowStatus::Updated, None)
        );
    }

    #[test]
    fn host_errors_fail_the_row_unless_the_host_cannot_fetch() {
        let mut out = sys_out("0.2.0", Some("0.2.1"), Some(true), Some(false));
        out.errors = vec!["check failed: 503".into()];
        let (status, reason) = system_row_outcome(&out, on_leg(true));
        assert_eq!(status, UpdateRowStatus::Failed);
        assert_eq!(reason.as_deref(), Some("check failed: 503"));

        let mut out = sys_out("0.2.0", Some("0.2.1"), Some(true), Some(true));
        out.errors = vec!["delegate failed".into()];
        let (status, reason) = system_row_outcome(&out, on_leg(true));
        assert_eq!(status, UpdateRowStatus::Blocked);
        let reason = reason.unwrap();
        assert!(
            reason.contains("github_token") && reason.contains("delegate failed"),
            "{reason}"
        );
    }

    #[test]
    fn an_execute_that_applied_nothing_says_why() {
        let mut out = sys_out("0.2.0", Some("0.2.1"), Some(true), Some(false));
        out.notes = vec!["apply failed (403); delegate: up to date".into()];
        let (status, reason) = system_row_outcome(&out, on_leg(true));
        assert_eq!(status, UpdateRowStatus::Failed);
        assert_eq!(
            reason.as_deref(),
            Some("apply failed (403); delegate: up to date")
        );

        let out = sys_out("0.2.0", Some("0.2.1"), Some(true), Some(false));
        let (status, reason) = system_row_outcome(&out, on_leg(true));
        assert_eq!(status, UpdateRowStatus::Unknown);
        assert!(reason.is_some());
    }

    fn plugin_out(installed: Option<&str>, target: &str, executed: bool) -> PluginUpdateOutput {
        PluginUpdateOutput {
            name: "peacock".into(),
            installed_version: installed.map(Into::into),
            target_version: target.into(),
            update_available: system_plugins::plugin_manager::plugin_update_available(
                installed, target,
            ),
            executed,
            note: "note".into(),
            load_error: None,
            rows: Vec::new(),
            errors: Vec::new(),
        }
    }

    #[test]
    fn a_plugin_that_failed_to_load_reads_as_installed_not_missing() {
        let mut out = plugin_out(None, "0.1.1", false);
        out.load_error = Some(system_plugins::plugin_manager::PluginLoadError {
            reason: system_plugins::plugin_manager::PluginLoadFailure::CrashedOnStart,
            message: "exit 3".into(),
        });
        let (status, reason, applied) = plugin_row_outcome(&out);
        assert_eq!(status, UpdateRowStatus::UpdateAvailable);
        let reason = reason.expect("reason");
        assert!(
            reason.starts_with("installed, failed to load: "),
            "{reason}"
        );
        assert!(!reason.contains("not installed"), "{reason}");
        assert!(applied.is_none());
    }

    #[test]
    fn plugin_row_status_table() {
        use UpdateRowStatus::*;
        let cases = [
            (
                "current",
                plugin_out(Some("0.1.0"), "0.1.0", false),
                UpToDate,
                None,
            ),
            (
                "newer, dry run",
                plugin_out(Some("0.1.0"), "0.1.1", false),
                UpdateAvailable,
                None,
            ),
            (
                "not installed",
                plugin_out(None, "0.1.1", false),
                UpdateAvailable,
                None,
            ),
            (
                "updated",
                plugin_out(Some("0.1.0"), "0.1.1", true),
                Updated,
                Some("0.1.1"),
            ),
            (
                "installed fresh",
                plugin_out(None, "0.1.1", true),
                Updated,
                Some("0.1.1"),
            ),
            (
                "reinstalled same",
                plugin_out(Some("0.1.0"), "v0.1.0", true),
                UpToDate,
                None,
            ),
            (
                "catalog older (#751)",
                plugin_out(Some("0.1.0"), "0.0.2-rc.3", false),
                UpToDate,
                None,
            ),
        ];
        for (name, out, want, applied) in &cases {
            let (status, _, got_applied) = plugin_row_outcome(out);
            assert_eq!(status, *want, "{name}");
            assert_eq!(got_applied.as_deref(), *applied, "{name}");
        }
    }

    #[test]
    fn a_plugin_newer_than_the_catalog_says_so() {
        let (status, reason, applied) =
            plugin_row_outcome(&plugin_out(Some("0.1.0"), "0.0.2-rc.3", false));
        assert_eq!(status, UpdateRowStatus::UpToDate);
        assert_eq!(
            reason.as_deref(),
            Some("installed version newer than catalog")
        );
        assert_eq!(applied, None);
    }

    #[test]
    fn a_sideloaded_plugin_is_unknown_with_the_hosts_note() {
        let mut out = plugin_out(Some("0.1.0"), "", false);
        out.note = "sideloaded plugin 'x' has no catalog release source; cannot update".into();
        let (status, reason, _) = plugin_row_outcome(&out);
        assert_eq!(status, UpdateRowStatus::Unknown);
        assert!(reason.unwrap().contains("sideloaded"));
    }

    #[test]
    fn rows_serialize_one_status_and_reason() {
        let row = FleetSystemResult {
            host: "kolvo".into(),
            id: "id-kolvo".into(),
            current: Some("0.2.0".into()),
            target: Some("0.2.1".into()),
            status: UpdateRowStatus::UpdateAvailable,
            ..Default::default()
        };
        let v = serde_json::to_value(&row).unwrap();
        assert_eq!(v["status"], "update_available");
        for gone in ["updateAvailable", "error", "blocked", "blockedReason"] {
            assert!(v.get(gone).is_none(), "{gone} still on the wire");
        }
        let v = serde_json::to_value(FleetPluginResult::default()).unwrap();
        assert_eq!(v["status"], "unknown");
        for gone in ["updateAvailable", "updated", "note", "error"] {
            assert!(v.get(gone).is_none(), "{gone} still on the wire");
        }
    }

    #[test]
    fn a_record_written_before_row_status_still_parses() {
        let raw = r#"{
            "dryRun": false,
            "systems": [{"host": "kolvo", "id": "id-kolvo", "current": "0.2.0",
                "target": "0.2.1", "updateAvailable": true, "applied": "0.2.1",
                "error": null, "blocked": false, "blockedReason": null}],
            "plugins": [{"host": "kolvo", "name": "peacock", "installed": "0.1.0",
                "target": "0.1.1", "updateAvailable": true, "updated": true, "error": null}],
            "notes": [],
            "errors": []
        }"#;
        let run: FleetUpdateOutput = serde_json::from_str(raw).unwrap();
        assert_eq!(run.systems[0].status, UpdateRowStatus::Unknown);
        assert_eq!(run.systems[0].applied.as_deref(), Some("0.2.1"));
        assert_eq!(run.plugins[0].status, UpdateRowStatus::Unknown);
    }

    #[test]
    fn dial_readiness_refuses_when_mesh_material_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let refusal =
            controller_dial_readiness(dir.path(), "0.2.1").expect("an empty pki dir cannot dial");
        assert!(refusal.contains("controller is not ready"), "{refusal}");
        assert!(refusal.contains("LOCAL"), "{refusal}");
    }

    #[test]
    fn rolling_peers_past_the_controller_discloses_the_gate_blind_spot() {
        let note = gate_skew_note("0.2.1-rc.6", &["0.2.1-rc.7"]).expect("skew present");
        assert!(note.contains("gate-skew"), "{note}");
        assert!(note.contains("NOT exercised"), "{note}");
    }

    #[test]
    fn no_gate_skew_when_the_controller_is_already_on_the_rolled_version() {
        assert!(gate_skew_note("0.2.1-rc.7", &["0.2.1-rc.7"]).is_none());
        assert!(gate_skew_note("0.2.1-rc.7", &["v0.2.1-rc.7"]).is_none());
    }

    #[test]
    fn no_gate_skew_when_nothing_was_applied() {
        assert!(gate_skew_note("0.2.1-rc.7", &[]).is_none());
    }

    #[test]
    fn the_newest_record_is_the_one_reported() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "fleet-update-2026-09-26T04-05-54Z.json",
            "fleet-update-2026-09-29T02-53-40Z.json",
            "fleet-update-2026-09-27T19-43-21Z.json",
        ] {
            std::fs::write(dir.path().join(name), "{}").unwrap();
        }
        let got = newest_record_in(dir.path()).unwrap();
        assert!(
            got.ends_with("fleet-update-2026-09-29T02-53-40Z.json"),
            "got: {}",
            got.display()
        );
    }

    #[test]
    fn unrelated_files_in_the_log_dir_are_not_run_records() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("daemon.log"), "x").unwrap();
        std::fs::write(dir.path().join("fleet-update-notes.txt"), "x").unwrap();
        assert!(newest_record_in(dir.path()).is_none());
    }

    #[test]
    fn an_empty_log_dir_reports_nothing_rather_than_failing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(newest_record_in(dir.path()).is_none());
    }

    #[test]
    fn a_persisted_roll_reads_back_as_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fleet-update-2026-09-29T02-53-40Z.json");
        let out = FleetUpdateOutput {
            dry_run: false,
            notes: vec!["kolvo: applied 0.2.1-rc.8".into()],
            ..Default::default()
        };
        persist(&out, Some(&path));

        let found = newest_record_in(dir.path()).expect("record found");
        let raw = std::fs::read_to_string(&found).unwrap();
        let back: FleetUpdateOutput = serde_json::from_str(&raw).unwrap();
        assert!(!back.dry_run);
        assert_eq!(back.notes, vec!["kolvo: applied 0.2.1-rc.8".to_owned()]);
    }
}
