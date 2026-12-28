use crate::autofs::{self, PrivilegedOp, run_privileged};
use crate::mount_exec::MountReq;
use crate::mount_guard::{self, GuardView, HostPlatform};
use crate::mount_managers::{self, OtherManager};
use crate::source_election::{self, Election};
use crate::{mounts, replication, shares};
use contract::{ManualSteps, Remedy};
use notifications::dismissable::{RaiseInput, Severity, State};
use plugin_toolkit::route::Route;
use plugin_toolkit::storage::{
    MountHealth, RemountAggression, RemountPolicy, ServiceOwner, SourceProbe, audit_replication,
    probe_source, probe_source_nfs, resolve_replication_status,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use system::remediation::{self, RemediationPolicy};
use system::{host_identity, periodic};
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

const NOTIFY_SOURCE: &str = "remediation:storage.converge";

pub const INTERVAL_SECS: u64 = 30;
pub const PROBE_TIMEOUT_SECS: u64 = 5;
pub const CONFIRM_TICKS: u32 = 2;

const MOUNTFAIL_BACKOFF_TICKS: u32 = 5;
const MOUNTFAIL_BACKOFF_CAP_TICKS: u32 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredMount {
    pub target: String,
    pub backend: String,
    pub fstype: String,
    pub sources: Vec<String>,
    pub routes: Vec<Route>,
    pub remount_policy: RemountPolicy,
    pub replication: Option<String>,
    pub options: String,
    pub credential: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Mount { target: String },
    Unmount { target: String },
}

pub fn desired_for_host(this_host: &str) -> anyhow::Result<Vec<DesiredMount>> {
    let by_id: HashMap<String, shares::EndpointRow> = shares::endpoint_db::list()?
        .into_iter()
        .filter(|s| s.enabled)
        .map(|s| (s.id.clone(), s))
        .collect();

    let mut out = Vec::new();
    for m in mounts::endpoint_db::list()? {
        if !m.enabled || m.host != this_host {
            continue;
        }
        if m.guest.as_deref().is_some_and(|g| !g.trim().is_empty()) {
            continue;
        }
        let Some(share) = by_id.get(&m.share_id) else {
            continue;
        };
        let routes: Vec<Route> = share.routes.iter().cloned().collect();
        let sources: Vec<String> = routes
            .iter()
            .filter(|r| r.enabled)
            .map(|r| source_of_route(&share.fstype, r))
            .collect();
        if sources.is_empty() {
            continue;
        }
        let remount_policy = m.remount_policy.unwrap_or_default();
        out.push(DesiredMount {
            target: m.target,
            backend: share.backend.clone(),
            fstype: share.fstype.clone(),
            sources,
            routes,
            remount_policy,
            replication: share.replication.clone(),
            options: share.options.clone(),
            credential: share.credential.clone(),
        });
    }
    Ok(out)
}

pub fn desired_guest_mounts_for_host(
    this_host: &str,
) -> anyhow::Result<Vec<plugin_toolkit::storage::GuestMountSpec>> {
    let by_id: HashMap<String, shares::EndpointRow> = shares::endpoint_db::list()?
        .into_iter()
        .filter(|s| s.enabled)
        .map(|s| (s.id.clone(), s))
        .collect();

    let mut out = Vec::new();
    for m in mounts::endpoint_db::list()? {
        let Some(guest) = m.guest.as_deref().map(str::trim).filter(|g| !g.is_empty()) else {
            continue;
        };
        if !m.enabled || m.host != this_host {
            continue;
        }
        let Some(share) = by_id.get(&m.share_id) else {
            continue;
        };
        let sources: Vec<String> = share
            .routes
            .iter()
            .filter(|r| r.enabled)
            .map(|r| source_of_route(&share.fstype, r))
            .collect();
        if sources.is_empty() {
            continue;
        }
        let spec = plugin_toolkit::storage::GuestMountSpec {
            guest: guest.to_owned(),
            target: m.target,
            backend: share.backend.clone(),
            fstype: share.fstype.clone(),
            sources,
            options: share.options.clone(),
            credential: share.credential.clone(),
        };
        out.push(spec);
    }
    Ok(out)
}

#[must_use]
pub fn source_of_route(fstype: &str, route: &Route) -> String {
    match route.path.as_deref() {
        Some(path) if fstype.starts_with("nfs") => format!("{}:{}", route.value, path),
        Some(path) => format!("//{}{}", route.value, path),
        None => route.value.clone(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence {
    Missing,
    Healthy,
    Stale,
}

const fn classify(absent_from_table: bool, health: MountHealth) -> Presence {
    if absent_from_table {
        return Presence::Missing;
    }
    match health {
        MountHealth::Missing | MountHealth::Unknown => Presence::Missing,
        MountHealth::Stale | MountHealth::Timeout | MountHealth::Error => Presence::Stale,
        MountHealth::Ok | MountHealth::WriteDenied => Presence::Healthy,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FailoverSignal {
    pub elected: Election,
    pub active: Option<String>,
    pub busy: bool,
    pub replication_healthy: Option<bool>,
}

async fn replication_health_by_target(desired: &[DesiredMount]) -> HashMap<String, Option<bool>> {
    if !desired.iter().any(|d| d.replication.is_some()) {
        return HashMap::new();
    }
    let by_id: HashMap<String, replication::EndpointRow> = match replication::endpoint_db::list() {
        Ok(rows) => rows.into_iter().map(|r| (r.id.clone(), r)).collect(),
        Err(e) => {
            warn!("replication: relationship list failed; failover gate holds: {e}");
            HashMap::new()
        }
    };
    let mut resolved: HashMap<String, Option<bool>> = HashMap::new();
    let mut out: HashMap<String, Option<bool>> = HashMap::new();
    for d in desired {
        let Some(rep_id) = d.replication.as_deref() else {
            continue;
        };
        let healthy = if let Some(cached) = resolved.get(rep_id) {
            *cached
        } else {
            let h = if let Some(rel) = by_id.get(rep_id) {
                gate_audit(rel).await
            } else {
                warn!(
                    "replication: share references unknown relationship `{rep_id}`; failover gate holds"
                );
                None
            };
            resolved.insert(rep_id.to_owned(), h);
            h
        };
        out.insert(d.target.clone(), healthy);
    }
    out
}

async fn gate_audit(rel: &replication::EndpointRow) -> Option<bool> {
    let mode = match rel.replication_mode() {
        Ok(mode) => mode,
        Err(e) => {
            warn!(
                "replication: `{}` has an invalid mode; failover gate holds: {e}",
                rel.name
            );
            return Some(false);
        }
    };
    let members = rel.replication_members();
    let status = resolve_replication_status(&rel.provider, &rel.folder, &members).await?;
    let audit = audit_replication(&mode, &members, Some(status));
    if !audit.passed {
        warn!(
            "replication: `{}` fails its audit; failover gate holds: {:?}",
            rel.name, audit.findings
        );
    }
    Some(audit.passed)
}

fn should_swap(d: &DesiredMount, sig: &FailoverSignal) -> bool {
    let pol = &d.remount_policy;
    if !pol.failover.enabled {
        return false;
    }
    let trans = source_election::transition(&d.sources, sig.active.as_deref(), &sig.elected);
    let candidate = match trans {
        source_election::Transition::FailBack { .. } => pol.failover.return_to_primary,
        source_election::Transition::Degrade { .. } => true,
        source_election::Transition::Mount { .. } => sig.active.is_some(),
        source_election::Transition::Unchanged | source_election::Transition::EmptyTarget => false,
    };
    if !candidate {
        return false;
    }
    if d.replication.is_some() && sig.replication_healthy != Some(true) {
        return false;
    }
    !(pol.aggression == RemountAggression::Safe && sig.busy)
}

fn keep_stale_counter_key(key: &str, desired: &[DesiredMount]) -> bool {
    key.starts_with("failover:")
        || key.starts_with("mountfail:")
        || key.starts_with("mountfails:")
        || desired.iter().any(|d| d.target == key)
}

fn options_drifted(desired: &str, live: &[String]) -> bool {
    let desired: Vec<&str> = desired
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();

    let soft = |toks: &dyn Fn(&str) -> bool| -> Option<bool> {
        if toks("soft") {
            Some(true)
        } else if toks("hard") {
            Some(false)
        } else {
            None
        }
    };
    let desired_has = |t: &str| desired.contains(&t);
    let live_has = |t: &str| live.iter().any(|x| x == t);
    if let Some(d) = soft(&desired_has)
        && let Some(l) = soft(&live_has)
        && d != l
    {
        return true;
    }

    if desired_has("softreval") != live_has("softreval") {
        return true;
    }

    let keyed = |toks: &[&str], key: &str| -> Option<String> {
        let prefix = format!("{key}=");
        toks.iter()
            .find_map(|t| t.strip_prefix(&prefix).map(str::to_owned))
    };
    let live_str: Vec<&str> = live.iter().map(String::as_str).collect();
    for key in ["vers", "timeo", "retrans", "nconnect"] {
        if let Some(want) = keyed(&desired, key)
            && keyed(&live_str, key).as_deref() != Some(want.as_str())
        {
            return true;
        }
    }
    false
}

fn norm_source(s: &str) -> String {
    fn trim(p: &str) -> &str {
        p.trim_end_matches('/')
    }
    if let Some(rest) = s.strip_prefix("//") {
        return match rest.split_once('/') {
            Some((host, path)) => format!("//{}/{}", host.to_ascii_lowercase(), trim(path)),
            None => format!("//{}", rest.to_ascii_lowercase()),
        };
    }
    if s.starts_with('[')
        && let Some((host, path)) = s.split_once("]:")
    {
        return format!("{}]:{}", host.to_ascii_lowercase(), trim(path));
    }
    if let Some((host, path)) = s.split_once(':') {
        return format!("{}:{}", host.to_ascii_lowercase(), trim(path));
    }
    trim(&s.to_ascii_lowercase()).to_owned()
}

fn same_source(a: &str, b: &str) -> bool {
    norm_source(a) == norm_source(b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DriftDecision {
    Remount,
    DeferBusySafe,
    NotOnElected,
    NoElection,
}

fn drift_action(
    elected: Option<&str>,
    active: Option<&str>,
    aggression: RemountAggression,
    busy: bool,
) -> DriftDecision {
    let Some(elected) = elected else {
        return DriftDecision::NoElection;
    };
    if !active.is_some_and(|a| same_source(elected, a)) {
        return DriftDecision::NotOnElected;
    }
    if aggression == RemountAggression::Safe && busy {
        return DriftDecision::DeferBusySafe;
    }
    DriftDecision::Remount
}

#[must_use]
pub fn plan<S: std::hash::BuildHasher>(
    desired: &[DesiredMount],
    mounted_any: &HashSet<String, S>,
    mounted_healthy: &HashSet<String, S>,
    failover: &HashMap<String, FailoverSignal, S>,
    option_drift: &HashSet<String, S>,
) -> Vec<Action> {
    let desired_targets: HashSet<&str> = desired.iter().map(|d| d.target.as_str()).collect();
    let mut actions = Vec::new();

    for d in desired {
        let mounted = mounted_any.contains(&d.target);
        let healthy = mounted_healthy.contains(&d.target);
        if !mounted {
            actions.push(Action::Mount {
                target: d.target.clone(),
            });
        } else if !healthy
            || failover
                .get(&d.target)
                .is_some_and(|sig| should_swap(d, sig))
            || option_drift.contains(&d.target)
        {
            actions.push(Action::Unmount {
                target: d.target.clone(),
            });
            actions.push(Action::Mount {
                target: d.target.clone(),
            });
        }
    }

    for t in mounted_any {
        if !desired_targets.contains(t.as_str()) {
            actions.push(Action::Unmount { target: t.clone() });
        }
    }
    actions
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MountExec {
    Proceed,
    Adopt,
    Foreign(String),
}

fn mount_execution(elected: &str, desired: &[String], active: Option<&str>) -> MountExec {
    match active {
        None => MountExec::Proceed,
        Some(a) if same_source(a, elected) || desired.iter().any(|s| same_source(s, a)) => {
            MountExec::Adopt
        }
        Some(a) => MountExec::Foreign(a.to_owned()),
    }
}

type Ledger = BTreeMap<String, String>;

fn converge_state_dir(home: &utils::home::HomeEnv) -> Option<PathBuf> {
    home.orca_home()
}

fn ledger_file(state_dir: &Path) -> PathBuf {
    state_dir.join("managed_mounts.json")
}

fn load_ledger_at(path: &Path) -> Ledger {
    let Ok(bytes) = std::fs::read(path) else {
        return Ledger::new();
    };
    serde_json::from_slice::<Ledger>(&bytes)
        .map(|l| {
            l.into_iter()
                .map(|(t, s)| (mount_guard::norm_path(&t), s))
                .collect()
        })
        .unwrap_or_default()
}

fn save_ledger_at(path: &Path, ledger: &Ledger) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let bytes = serde_json::to_vec(ledger).unwrap_or_else(|_| b"{}".to_vec());
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn load_ledger(state_dir: Option<&Path>) -> Ledger {
    state_dir
        .map(|d| load_ledger_at(&ledger_file(d)))
        .unwrap_or_default()
}

fn save_ledger(state_dir: Option<&Path>, ledger: &Ledger) {
    if let Some(d) = state_dir
        && let Err(e) = save_ledger_at(&ledger_file(d), ledger)
    {
        warn!("[converge] could not persist managed-mount ledger: {e}");
    }
}

fn adopt_owns(active_source: &str, active_fstype: &str, desired: &[String]) -> bool {
    matches!(active_fstype, "nfs" | "nfs4" | "cifs" | "smb3")
        && desired.iter().any(|s| same_source(s, active_source))
}

fn adopt_desired_owned(
    ledger: &mut Ledger,
    desired: &[DesiredMount],
    active_by_norm: &HashMap<String, &str>,
    fstype_by_norm: &HashMap<String, String>,
) {
    for d in desired {
        let nt = mount_guard::norm_path(&d.target);
        if ledger.contains_key(&nt) {
            continue;
        }
        if let Some(active) = active_by_norm.get(&nt).copied()
            && adopt_owns(
                active,
                fstype_by_norm.get(&nt).map_or("", String::as_str),
                &d.sources,
            )
        {
            ledger.insert(nt, active.to_owned());
        }
    }
}

fn stale_unowned_key(target: &str) -> String {
    format!("converge:stale-unowned:{target}")
}

fn stale_unowned_resolved(
    desired: &[DesiredMount],
    ledger: &Ledger,
    health_by_target: &HashMap<String, MountHealth>,
) -> Vec<String> {
    desired
        .iter()
        .filter(|d| {
            ledger.contains_key(&mount_guard::norm_path(&d.target))
                || health_by_target.get(&d.target) == Some(&MountHealth::Ok)
        })
        .map(|d| stale_unowned_key(&d.target))
        .collect()
}

fn mounted_sources(reqs: &[MountReq]) -> HashMap<String, String> {
    reqs.iter()
        .map(|r| (mount_guard::norm_path(&r.target), r.source.clone()))
        .collect()
}

fn record_mounted_sources(
    ledger: &mut Ledger,
    source_by_target: &HashMap<String, String>,
    changed: &[String],
) {
    for t in changed {
        let t = mount_guard::norm_path(t);
        if let Some(src) = source_by_target.get(&t) {
            ledger.insert(t, src.clone());
        }
    }
}

fn orphan_targets(ledger: &Ledger, desired_targets: &HashSet<String>) -> Vec<String> {
    let desired: HashSet<String> = desired_targets
        .iter()
        .map(|t| mount_guard::norm_path(t))
        .collect();
    ledger
        .keys()
        .filter(|t| !desired.contains(*t))
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OrphanAction {
    Unmount,
    Forget,
    ForgetForeign(String),
}

fn orphan_action(recorded_source: &str, active: Option<&str>) -> OrphanAction {
    match active {
        None => OrphanAction::Forget,
        Some(a) if same_source(a, recorded_source) => OrphanAction::Unmount,
        Some(a) => OrphanAction::ForgetForeign(a.to_owned()),
    }
}

fn retain_owned_unmounts(actions: Vec<Action>, ledger: &Ledger) -> Vec<Action> {
    actions
        .into_iter()
        .filter(|a| match a {
            Action::Unmount { target } => ledger.contains_key(&mount_guard::norm_path(target)),
            Action::Mount { .. } => true,
        })
        .collect()
}

#[must_use]
pub fn mount_req(
    d: &DesiredMount,
    source: &str,
    secret_file: Option<crate::mount_exec::SecretFile>,
) -> MountReq {
    MountReq {
        source: source.to_owned(),
        target: d.target.clone(),
        fstype: d.fstype.clone(),
        options: d.options.clone(),
        secret_file,
    }
}

async fn resolve_secret_file(d: &DesiredMount) -> Option<crate::mount_exec::SecretFile> {
    let cred = d.credential.as_deref().filter(|c| !c.is_empty())?;
    let Some(backend) = plugin_toolkit::storage::backend(&d.backend) else {
        warn!(
            "[converge] {} declares a credential but backend `{}` is not registered; \
             mount will fail closed",
            d.target, d.backend
        );
        return None;
    };
    let spec = plugin_toolkit::storage::MountSpec {
        backend: d.backend.clone(),
        target: d.target.clone(),
        fstype: d.fstype.clone(),
        source: d.sources.first().cloned().unwrap_or_default(),
        failover_sources: d.sources.iter().skip(1).cloned().collect(),
        options: Some(d.options.clone()),
        credential: match plugin_toolkit::storage::SecretRef::from_stored(cred) {
            Ok(r) => Some(r),
            Err(e) => {
                warn!(
                    "[converge] {} credential is not a valid secret ref: {e}; mount will fail closed",
                    d.target
                );
                return None;
            }
        },
        remount_policy: None,
        enabled: true,
    };
    match backend.validate_spec(&spec).await {
        Ok(normalized) => normalized
            .secret_file
            .map(|sf| crate::mount_exec::SecretFile {
                path: sf.path,
                contents: sf.contents,
            }),
        Err(e) => {
            warn!(
                "[converge] {} secret-file render failed: {e}; mount will fail closed",
                d.target
            );
            None
        }
    }
}

async fn resolve_secret_files(
    desired: &[DesiredMount],
) -> HashMap<String, crate::mount_exec::SecretFile> {
    let mut out = HashMap::new();
    for d in desired {
        if let Some(sf) = resolve_secret_file(d).await {
            out.insert(d.target.clone(), sf);
        }
    }
    out
}

fn written_secret_files() -> &'static Mutex<HashMap<String, String>> {
    static WRITTEN: std::sync::OnceLock<Mutex<HashMap<String, String>>> =
        std::sync::OnceLock::new();
    WRITTEN.get_or_init(Default::default)
}

fn secret_file_keep(
    desired: &[DesiredMount],
    resolved: &HashMap<String, crate::mount_exec::SecretFile>,
) -> Vec<String> {
    let mut keep: std::collections::BTreeSet<String> =
        resolved.values().map(|sf| sf.path.clone()).collect();
    for d in desired {
        if d.credential.as_deref().is_some_and(|c| !c.is_empty())
            && !resolved.contains_key(&d.target)
        {
            keep.insert(plugin_toolkit::storage::secret_file_path(&d.target));
        }
    }
    keep.into_iter().collect()
}

fn secret_file_sync(
    files: &[&crate::mount_exec::SecretFile],
    keep: &[String],
    written: &HashMap<String, String>,
) -> Option<Vec<crate::mount_exec::SecretFile>> {
    let writes: Vec<_> = files
        .iter()
        .filter(|sf| {
            written.get(&sf.path) != Some(&utils::hash::sha256_hex(sf.contents.as_bytes()))
        })
        .map(|sf| (*sf).clone())
        .collect();
    let dropped = written.keys().any(|p| !keep.contains(p));
    (!writes.is_empty() || dropped).then_some(writes)
}

async fn sync_secret_files(
    secret_files: &HashMap<String, crate::mount_exec::SecretFile>,
    keep: &[String],
) {
    let files: Vec<_> = secret_files.values().collect();
    let Some(writes) = ({
        let written = written_secret_files()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        secret_file_sync(&files, keep, &written)
    }) else {
        return;
    };
    let r = run_privileged(&PrivilegedOp::SecretFiles {
        files: writes.clone(),
        keep_secret_files: keep.to_vec(),
    })
    .await;
    for e in &r.errors {
        warn!("[converge] secret-file error: {e}");
    }
    let mut written = written_secret_files()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    written.retain(|p, _| keep.contains(p));
    for sf in writes.iter().filter(|sf| r.changed.contains(&sf.path)) {
        info!("[converge] wrote managed secret-file {}", sf.path);
        written.insert(
            sf.path.clone(),
            utils::hash::sha256_hex(sf.contents.as_bytes()),
        );
    }
}

fn host_of_source(source: &str) -> Option<String> {
    let host = match source.strip_prefix("//") {
        Some(rest) => {
            let authority = rest.split('/').next().unwrap_or("");
            authority.rsplit('@').next().unwrap_or("")
        }
        None => source.split_once(':')?.0,
    }
    .trim();
    (!host.is_empty()).then(|| host.to_owned())
}

async fn probe_live(source: &str, fstype: &str, probe: SourceProbe, timeout: Duration) -> bool {
    let resolved = probe.resolve(fstype);
    let (src, fst) = (source.to_owned(), fstype.to_owned());
    tokio::task::spawn_blocking(move || match resolved {
        SourceProbe::Nfs => {
            host_of_source(&src).is_some_and(|host| probe_source_nfs(&host, timeout))
        }
        SourceProbe::Tcp | SourceProbe::Auto => probe_source(&src, &fst, timeout),
    })
    .await
    .unwrap_or(false)
}

async fn elect(
    sources: &[String],
    backed_off: &HashSet<String>,
    fstype: &str,
    probe: SourceProbe,
    timeout: Duration,
) -> Election {
    for (index, s) in candidate_order(sources, backed_off) {
        if probe_live(s, fstype, probe, timeout).await {
            return Election::Elected {
                source: s.clone(),
                index,
            };
        }
    }
    Election::Empty
}

fn candidate_order<'a>(
    sources: &'a [String],
    backed_off: &HashSet<String>,
) -> Vec<(usize, &'a String)> {
    let (fresh, failed): (Vec<_>, Vec<_>) = sources
        .iter()
        .enumerate()
        .partition(|(_, s)| !backed_off.contains(*s));
    fresh.into_iter().chain(failed).collect()
}

fn mountfail_key(target: &str, source: &str) -> String {
    format!("mountfail:{target}|{source}")
}

fn backed_off_sources(c: &HashMap<String, u32>, d: &DesiredMount) -> HashSet<String> {
    d.sources
        .iter()
        .filter(|s| c.contains_key(&mountfail_key(&d.target, s)))
        .cloned()
        .collect()
}

fn mountfails_key(target: &str, source: &str) -> String {
    format!("mountfails:{target}|{source}")
}

fn backoff_ticks(failures: u32, jitter: u64) -> u32 {
    let doublings = failures.saturating_sub(1).min(16);
    let base = MOUNTFAIL_BACKOFF_TICKS
        .saturating_mul(1 << doublings)
        .min(MOUNTFAIL_BACKOFF_CAP_TICKS);
    let spread = u64::from(base / 4 + 1);
    base + u32::try_from(jitter % spread).unwrap_or(0)
}

fn tick_mountfail_backoff(
    c: &mut HashMap<String, u32>,
    desired: &[DesiredMount],
    held: &HashSet<String>,
) {
    c.retain(|k, n| {
        let (rest, ticking) = match (k.strip_prefix("mountfail:"), k.strip_prefix("mountfails:")) {
            (Some(rest), _) => (rest, true),
            (None, Some(rest)) => (rest, false),
            (None, None) => return true,
        };
        let target = rest.split_once('|').map_or(rest, |(t, _)| t);
        if held.contains(target) {
            return true;
        }
        if !desired.iter().any(|d| d.target == target) {
            return false;
        }
        if ticking {
            *n = n.saturating_sub(1);
        }
        *n > 0
    });
}

fn record_mount_outcomes(
    c: &mut HashMap<String, u32>,
    attempted: &[(String, String)],
    changed: &[String],
    jitter: u64,
) {
    for (target, source) in attempted {
        let key = mountfail_key(target, source);
        let fails = mountfails_key(target, source);
        if changed.contains(target) {
            c.remove(&key);
            c.remove(&fails);
        } else {
            let failures = c.get(&fails).copied().unwrap_or(0).saturating_add(1);
            c.insert(fails, failures);
            c.insert(key, backoff_ticks(failures, jitter));
        }
    }
}

fn backoff_jitter() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now())
}

fn elected_source(election: &Election) -> Option<String> {
    match election {
        Election::Elected { source, .. } => Some(source.clone()),
        Election::Empty => None,
    }
}

#[must_use]
pub fn spawn() -> JoinHandle<()> {
    let counters = Arc::new(Mutex::new(HashMap::<String, u32>::new()));
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "storage.converge.run",
            initial_delay: Duration::from_secs(12),
            interval: Duration::from_secs(INTERVAL_SECS),
        },
        periodic::boxed(move || {
            let counters = Arc::clone(&counters);
            async move {
                let state_dir = converge_state_dir(&utils::home::HomeEnv::from_process());
                tick(&counters, state_dir.as_deref()).await
            }
        }),
    )
}

type Counters = Mutex<HashMap<String, u32>>;
type ConfirmedSwap = (String, Election, Option<String>);

fn lock_counters(
    counters: &Counters,
) -> anyhow::Result<std::sync::MutexGuard<'_, HashMap<String, u32>>> {
    counters
        .lock()
        .map_err(|_| anyhow::anyhow!("converge counters poisoned"))
}

struct TableView {
    count_by_target: HashMap<String, usize>,
    fstype_by_norm: HashMap<String, String>,
    active_by_target: HashMap<String, String>,
    live_options_by_target: HashMap<String, Vec<String>>,
}

impl TableView {
    fn read() -> Self {
        let mount_table = plugin_toolkit::storage::mount_table().unwrap_or_default();
        let mut count_by_target: HashMap<String, usize> = HashMap::new();
        for e in &mount_table {
            *count_by_target.entry(e.mountpoint.clone()).or_insert(0) += 1;
        }
        let fstype_by_norm = mount_table
            .iter()
            .map(|e| (mount_guard::norm_path(&e.mountpoint), e.fstype.clone()))
            .collect();
        let active_by_target = mount_table
            .iter()
            .map(|e| (e.mountpoint.clone(), e.source.clone()))
            .collect();
        let live_options_by_target = mount_table
            .into_iter()
            .map(|e| (e.mountpoint, e.options))
            .collect();
        Self {
            count_by_target,
            fstype_by_norm,
            active_by_target,
            live_options_by_target,
        }
    }

    fn active_by_norm(&self) -> HashMap<String, &str> {
        self.active_by_target
            .iter()
            .map(|(t, s)| (mount_guard::norm_path(t), s.as_str()))
            .collect()
    }

    fn active_options_by_target(&self) -> HashMap<String, String> {
        self.live_options_by_target
            .iter()
            .map(|(t, opts)| (t.clone(), opts.join(",")))
            .collect()
    }
}

fn warn_stacked_owned(count_by_target: &HashMap<String, usize>, ledger: &Ledger) {
    for (t, n) in count_by_target {
        let t = mount_guard::norm_path(t);
        if *n > 1 && ledger.contains_key(&t) {
            warn!(
                "[converge] {t} is owned by orca but {n} mounts are stacked there; \
                 the top one may be foreign — ownership checks see only the top"
            );
        }
    }
}

fn release_orphans(
    ledger: &mut Ledger,
    desired_targets: &HashSet<String>,
    active_by_norm: &HashMap<String, &str>,
) -> Vec<String> {
    let mut orphan_unmounts = Vec::new();
    for t in orphan_targets(ledger, desired_targets) {
        let recorded = ledger.get(&t).cloned().unwrap_or_default();
        match orphan_action(&recorded, active_by_norm.get(&t).copied()) {
            OrphanAction::Unmount => orphan_unmounts.push(t),
            OrphanAction::Forget => {
                ledger.remove(&t);
            }
            OrphanAction::ForgetForeign(active) => {
                warn!(
                    "[converge] removed placement {t} is now occupied by {active} \
                     (orca mounted {recorded}); not releasing a mount orca does not own"
                );
                ledger.remove(&t);
            }
        }
    }
    orphan_unmounts
}

#[derive(Default)]
struct Presences {
    mounted_any: HashSet<String>,
    healthy: HashSet<String>,
    stale_now: HashSet<String>,
    health_by_target: HashMap<String, MountHealth>,
}

async fn probe_presence(desired: &[DesiredMount], timeout: Duration) -> Presences {
    let mut out = Presences::default();
    for d in desired {
        let absent = autofs::target_has_no_mount(&d.target).await;
        let health = autofs::probe(&d.target, timeout).await;
        let recorded = match classify(absent, health) {
            Presence::Missing => MountHealth::Missing,
            Presence::Healthy => {
                out.mounted_any.insert(d.target.clone());
                out.healthy.insert(d.target.clone());
                MountHealth::Ok
            }
            Presence::Stale => {
                out.mounted_any.insert(d.target.clone());
                out.stale_now.insert(d.target.clone());
                MountHealth::Stale
            }
        };
        out.health_by_target.insert(d.target.clone(), recorded);
    }
    out
}

fn confirm_stale(
    counters: &Counters,
    desired: &[DesiredMount],
    stale_now: &HashSet<String>,
) -> anyhow::Result<HashSet<String>> {
    Ok(tick_stale_counters(
        &mut *lock_counters(counters)?,
        desired,
        stale_now,
    ))
}

fn tick_stale_counters(
    c: &mut HashMap<String, u32>,
    desired: &[DesiredMount],
    stale_now: &HashSet<String>,
) -> HashSet<String> {
    c.retain(|t, _| keep_stale_counter_key(t, desired));
    let mut confirmed = HashSet::new();
    for d in desired {
        if !stale_now.contains(&d.target) {
            c.remove(&d.target);
            continue;
        }
        let n = c.entry(d.target.clone()).or_insert(0);
        *n += 1;
        if *n >= CONFIRM_TICKS {
            confirmed.insert(d.target.clone());
            *n = 0;
        }
    }
    confirmed
}

fn backoff_by_target(
    counters: &Counters,
    desired: &[DesiredMount],
    held: &HashSet<String>,
) -> anyhow::Result<HashMap<String, HashSet<String>>> {
    let mut c = lock_counters(counters)?;
    tick_mountfail_backoff(&mut c, desired, held);
    Ok(desired
        .iter()
        .map(|d| (d.target.clone(), backed_off_sources(&c, d)))
        .collect())
}

struct Elections {
    by_target: HashMap<String, Election>,
    backed_off: HashMap<String, HashSet<String>>,
    timeout: Duration,
}

impl Elections {
    async fn run(
        desired: &[DesiredMount],
        backed_off: HashMap<String, HashSet<String>>,
        timeout: Duration,
    ) -> Self {
        let mut out = Self {
            by_target: HashMap::new(),
            backed_off,
            timeout,
        };
        for d in desired {
            let e = out.elect_fresh(d).await;
            out.by_target.insert(d.target.clone(), e);
        }
        out
    }

    async fn elect_fresh(&self, d: &DesiredMount) -> Election {
        let none = HashSet::new();
        elect(
            &d.sources,
            self.backed_off.get(&d.target).unwrap_or(&none),
            &d.fstype,
            d.remount_policy.failover.probe,
            self.timeout,
        )
        .await
    }

    fn all_backed_off(&self, d: &DesiredMount) -> bool {
        self.backed_off
            .get(&d.target)
            .is_some_and(|off| !d.sources.is_empty() && d.sources.iter().all(|s| off.contains(s)))
    }

    async fn source_for(&self, d: &DesiredMount) -> Option<String> {
        match self.by_target.get(d.target.as_str()) {
            Some(e) => elected_source(e),
            None => elected_source(&self.elect_fresh(d).await),
        }
    }
}

struct SwapContext<'a> {
    healthy: &'a HashSet<String>,
    elections: &'a Elections,
    active_by_target: &'a HashMap<String, String>,
    repl_health: &'a HashMap<String, Option<bool>>,
}

fn confirm_swaps(
    counters: &Counters,
    desired: &[DesiredMount],
    cx: &SwapContext<'_>,
) -> anyhow::Result<Vec<ConfirmedSwap>> {
    Ok(tick_swap_counters(
        &mut *lock_counters(counters)?,
        desired,
        cx,
    ))
}

fn tick_swap_counters(
    c: &mut HashMap<String, u32>,
    desired: &[DesiredMount],
    cx: &SwapContext<'_>,
) -> Vec<ConfirmedSwap> {
    c.retain(|k, _| {
        k.strip_prefix("failover:")
            .is_none_or(|t| desired.iter().any(|d| d.target == t))
    });
    let mut confirmed = Vec::new();
    for d in desired {
        let key = format!("failover:{}", d.target);
        if !cx.healthy.contains(&d.target) {
            c.remove(&key);
            continue;
        }
        let election = cx
            .elections
            .by_target
            .get(&d.target)
            .cloned()
            .unwrap_or(Election::Empty);
        let active = cx.active_by_target.get(&d.target).cloned();
        let dry = FailoverSignal {
            elected: election.clone(),
            active: active.clone(),
            busy: false,
            replication_healthy: cx.repl_health.get(&d.target).copied().flatten(),
        };
        if !should_swap(d, &dry) {
            c.remove(&key);
            continue;
        }
        let n = c.entry(key).or_insert(0);
        *n += 1;
        if *n >= d.remount_policy.failover.confirm_ticks.max(1) {
            *n = 0;
            confirmed.push((d.target.clone(), election, active));
        }
    }
    confirmed
}

async fn failover_signals(
    counters: &Counters,
    desired: &[DesiredMount],
    healthy: &HashSet<String>,
    elections: &Elections,
    active_by_target: &HashMap<String, String>,
) -> anyhow::Result<HashMap<String, FailoverSignal>> {
    let repl_health = replication_health_by_target(desired).await;
    let cx = SwapContext {
        healthy,
        elections,
        active_by_target,
        repl_health: &repl_health,
    };
    let confirmed_swaps = confirm_swaps(counters, desired, &cx)?;
    let mut failover = HashMap::new();
    for (target, election, active) in confirmed_swaps {
        let busy = autofs::is_busy(&target).await;
        let replication_healthy = repl_health.get(&target).copied().flatten();
        failover.insert(
            target,
            FailoverSignal {
                elected: election,
                active,
                busy,
                replication_healthy,
            },
        );
    }
    Ok(failover)
}

#[derive(Default)]
struct DriftScan {
    by_target: HashMap<String, bool>,
    remount: HashSet<String>,
}

struct DriftInputs<'a> {
    health_by_target: &'a HashMap<String, MountHealth>,
    table: &'a TableView,
    failover: &'a HashMap<String, FailoverSignal>,
    elections: &'a Elections,
}

async fn scan_option_drift(desired: &[DesiredMount], inputs: &DriftInputs<'_>) -> DriftScan {
    let mut out = DriftScan::default();
    for d in desired {
        if inputs.health_by_target.get(&d.target) != Some(&MountHealth::Ok) {
            continue;
        }
        let Some(live) = inputs.table.live_options_by_target.get(&d.target) else {
            continue;
        };
        if !options_drifted(&d.options, live) {
            continue;
        }
        out.by_target.insert(d.target.clone(), true);
        if inputs
            .failover
            .get(&d.target)
            .is_some_and(|sig| should_swap(d, sig))
        {
            continue;
        }
        let elected = inputs
            .elections
            .by_target
            .get(&d.target)
            .and_then(elected_source);
        let active = inputs
            .table
            .active_by_target
            .get(&d.target)
            .map(String::as_str);
        let busy = autofs::is_busy(&d.target).await;
        let decision = drift_action(
            elected.as_deref(),
            active,
            d.remount_policy.aggression,
            busy,
        );
        if report_drift_decision(d, decision, active, elected.as_deref()) {
            out.remount.insert(d.target.clone());
        }
    }
    out
}

fn report_drift_decision(
    d: &DesiredMount,
    decision: DriftDecision,
    active: Option<&str>,
    elected: Option<&str>,
) -> bool {
    match decision {
        DriftDecision::Remount => {
            info!(
                "[converge] {} option drift (desired `{}`); scheduling lazy re-option remount",
                d.target, d.options
            );
            true
        }
        DriftDecision::DeferBusySafe => {
            info!(
                "[converge] {} option drift (desired `{}`); deferring remount — busy under \
                 Safe, will re-option when idle",
                d.target, d.options
            );
            false
        }
        DriftDecision::NotOnElected => {
            info!(
                "[converge] {} option drift (desired `{}`) but live source {active:?} is not the \
                 elected source {elected:?}; leaving re-option to the failover/pin path",
                d.target, d.options
            );
            false
        }
        DriftDecision::NoElection => {
            warn!(
                "[converge] {} option drift (desired `{}`) but no live elected source; skipping \
                 re-option this tick",
                d.target, d.options
            );
            false
        }
    }
}

struct MountWork {
    unmounts: Vec<String>,
    reqs: Vec<MountReq>,
}

struct MountPlanning<'a> {
    by_target: HashMap<&'a str, &'a DesiredMount>,
    elections: &'a Elections,
    table: &'a TableView,
    active_by_norm: &'a HashMap<String, &'a str>,
    secret_files: &'a HashMap<String, crate::mount_exec::SecretFile>,
}

fn adopt_or_refuse(
    target: &str,
    src: &str,
    d: &DesiredMount,
    planning: &MountPlanning<'_>,
    ledger: &mut Ledger,
) -> bool {
    let active = planning
        .table
        .active_by_target
        .get(target)
        .map(String::as_str);
    match mount_execution(src, &d.sources, active) {
        MountExec::Adopt => {
            let nt = mount_guard::norm_path(target);
            if let Some(active) = planning.active_by_norm.get(&nt).copied()
                && !ledger.contains_key(&nt)
                && adopt_owns(
                    active,
                    planning
                        .table
                        .fstype_by_norm
                        .get(&nt)
                        .map_or("", String::as_str),
                    &d.sources,
                )
            {
                ledger.insert(nt, active.to_owned());
            }
            info!(
                "[converge] {target} already mounted from a desired source; adopting (no remount)"
            );
            false
        }
        MountExec::Foreign(active) => {
            warn!(
                "[converge] {target} occupied by foreign mount {active} \
                 (desired {src}); refusing to stack — a safe replace \
                 requires the drain/unmount path, leaving as-is"
            );
            false
        }
        MountExec::Proceed => true,
    }
}

async fn split_actions(
    actions: &[Action],
    planning: &MountPlanning<'_>,
    ledger: &mut Ledger,
) -> MountWork {
    let mut work = MountWork {
        unmounts: Vec::new(),
        reqs: Vec::new(),
    };
    for a in actions {
        let target = match a {
            Action::Unmount { target } => {
                work.unmounts.push(target.clone());
                continue;
            }
            Action::Mount { target } => target,
        };
        let Some(d) = planning.by_target.get(target.as_str()).copied() else {
            continue;
        };
        if planning.elections.all_backed_off(d) {
            debug!("[converge] {target}: every source is backing off after failed mounts; holding");
            continue;
        }
        let Some(src) = planning.elections.source_for(d).await else {
            warn!(
                "[converge] {target} has NO live source ({} ordered sources down); leaving unmounted",
                d.sources.len()
            );
            continue;
        };
        if !work.unmounts.contains(target) && !adopt_or_refuse(target, &src, d, planning, ledger) {
            continue;
        }
        info!("[converge] {target}: elected source {src}");
        work.reqs.push(mount_req(
            d,
            &src,
            planning.secret_files.get(target).cloned(),
        ));
    }
    work
}

async fn run_unmounts(unmounts: &[String], orphan_unmounts: &[String], ledger: &mut Ledger) {
    if unmounts.is_empty() {
        return;
    }
    let orphan_set: HashSet<&str> = orphan_unmounts.iter().map(String::as_str).collect();
    let r = run_privileged(&PrivilegedOp::Unmount {
        targets: unmounts.to_vec(),
    })
    .await;
    for e in &r.errors {
        warn!("[converge] unmount error: {e}");
    }
    for t in &r.changed {
        if orphan_set.contains(t.as_str()) {
            ledger.remove(&mount_guard::norm_path(t));
            info!("[converge] unmounted removed placement {t}");
        } else {
            info!("[converge] released {t} (remounting)");
        }
    }
}

async fn run_mounts(
    reqs: Vec<MountReq>,
    secret_keep: &[String],
    counters: &Counters,
    ledger: &mut Ledger,
) -> anyhow::Result<()> {
    if reqs.is_empty() {
        return Ok(());
    }
    let source_by_target = mounted_sources(&reqs);
    let attempted: Vec<(String, String)> = reqs
        .iter()
        .map(|r| (r.target.clone(), r.source.clone()))
        .collect();
    let r = run_privileged(&PrivilegedOp::Mount {
        mounts: reqs,
        keep_secret_files: secret_keep.to_vec(),
    })
    .await;
    record_mounted_sources(ledger, &source_by_target, &r.changed);
    let attempted = earned_attempts(attempted, &r.deferred);
    let mut outcomes = lock_counters(counters)?;
    record_mount_outcomes(&mut outcomes, &attempted, &r.changed, backoff_jitter());
    drop(outcomes);
    for t in &r.changed {
        info!("[converge] mounted {t}");
    }
    for e in &r.errors {
        warn!("[converge] mount error: {e}");
    }
    for t in &r.deferred {
        debug!("[converge] mount of {t} deferred to the next tick");
    }
    Ok(())
}

fn earned_attempts(attempted: Vec<(String, String)>, deferred: &[String]) -> Vec<(String, String)> {
    attempted
        .into_iter()
        .filter(|(target, _)| !deferred.contains(target))
        .collect()
}

fn surface_unowned_stale(
    confirmed_stale: &HashSet<String>,
    ledger: &Ledger,
    active_by_norm: &HashMap<String, &str>,
) {
    for t in confirmed_stale {
        let nt = mount_guard::norm_path(t);
        if ledger.contains_key(&nt) {
            continue;
        }
        let active = active_by_norm
            .get(&nt)
            .copied()
            .unwrap_or("an unknown source");
        warn!("[converge] {t} is stale but held by unowned mount {active}; not remounting");
        raise_notification(
            stale_unowned_key(t),
            Severity::Warn,
            false,
            format!("Stale mount at {t} is not managed by orca"),
            format!(
                "{t} is stale but occupied by {active}, which orca did not mount; \
                 release it manually so orca can remount the placement."
            ),
        );
    }
}

fn sweepable<'a>(desired: &'a [DesiredMount], guard: &GuardView) -> Vec<&'a DesiredMount> {
    desired
        .iter()
        .filter(|d| guard.admits(&d.target).is_ok())
        .collect()
}

async fn backend_recovery_sweep(desired: &[DesiredMount], timeout: Duration) {
    let policy = remediation_policy();
    if !policy.acts() {
        debug!("[converge] remediation disabled; skipping backend consumer recovery sweep");
        return;
    }
    let guard = mount_guard::host_view(&mount_guard::host_ledger_path(), mount_guard::unix_now());
    let merged = crate::storage_tools::recover_backends_only(
        sweepable(desired, &guard)
            .into_iter()
            .map(|d| (d.backend.as_str(), d.target.as_str())),
        timeout,
    )
    .await;
    for t in &merged.recovered {
        info!("[converge] backend recovered consumer-stale mount {t}");
    }
    for t in &merged.remounted {
        info!("[converge] backend remounted absent mount {t}");
    }
    for t in &merged.still_stale {
        warn!("[converge] backend reports {t} still stale after recovery");
    }
    for t in &merged.still_missing {
        warn!("[converge] backend could not remount absent mount {t}");
    }
    for e in &merged.errors {
        warn!("[converge] backend recover error: {e}");
    }
    if policy.notifies() && !merged.recovered.is_empty() {
        raise_notification(
            "remediation:converge:backend-recovered".to_owned(),
            Severity::Info,
            false,
            "Backend recovered stale consumer mounts".to_owned(),
            format!("Recovered consumer-stale mounts: {:?}", merged.recovered),
        );
    }
}

async fn probe_confirmed_presence(
    counters: &Counters,
    desired: &[DesiredMount],
    timeout: Duration,
) -> anyhow::Result<(Presences, HashSet<String>)> {
    let mut presence = probe_presence(desired, timeout).await;
    let confirmed_stale = confirm_stale(counters, desired, &presence.stale_now)?;
    for d in desired {
        if presence.stale_now.contains(&d.target) && !confirmed_stale.contains(&d.target) {
            presence.healthy.insert(d.target.clone());
        }
    }
    Ok((presence, confirmed_stale))
}

async fn failover_and_drift(
    counters: &Counters,
    desired: &[DesiredMount],
    presence: &Presences,
    elections: &Elections,
    table: &TableView,
) -> anyhow::Result<(HashMap<String, FailoverSignal>, DriftScan)> {
    let failover = failover_signals(
        counters,
        desired,
        &presence.healthy,
        elections,
        &table.active_by_target,
    )
    .await?;
    let drift = scan_option_drift(
        desired,
        &DriftInputs {
            health_by_target: &presence.health_by_target,
            table,
            failover: &failover,
            elections,
        },
    )
    .await;
    Ok((failover, drift))
}

struct Holds {
    guard: GuardView,
    foreign: BTreeMap<String, Vec<OtherManager>>,
    platform: HostPlatform,
    unreadable_table: Option<String>,
    untrusted_root: Option<String>,
    outside_roots: BTreeMap<String, String>,
    unowned_s3: BTreeMap<String, String>,
}

impl Holds {
    fn observe(desired: &[DesiredMount]) -> Self {
        let platform = HostPlatform::current();
        let targets: Vec<&str> = desired.iter().map(|d| d.target.as_str()).collect();
        let sources = mount_managers::scan_host(&targets, platform);
        Self {
            guard: mount_guard::host_view(
                &mount_guard::host_ledger_path(),
                mount_guard::unix_now(),
            ),
            foreign: foreign_targets(desired, &sources),
            platform,
            unreadable_table: plugin_toolkit::storage::mount_table()
                .err()
                .map(|e| e.to_string()),
            untrusted_root: crate::mount_exec::default_root_problem(),
            outside_roots: outside_roots(desired, &crate::mount_exec::host_mount_roots()),
            unowned_s3: unowned_s3(desired, &crate::mount_exec::host_s3_owner()),
        }
    }

    fn paused(&self) -> bool {
        self.guard.paused() || self.unreadable_table.is_some() || self.untrusted_root.is_some()
    }

    fn holds(&self, target: &str) -> bool {
        self.paused()
            || self.guard.is_wedged(target)
            || self
                .guard
                .strangers
                .contains_key(&mount_guard::norm_path(target))
            || self.foreign.contains_key(target)
            || self.outside_roots.contains_key(target)
            || self.unowned_s3.contains_key(target)
    }

    fn split(&self, declared: Vec<DesiredMount>) -> (HashSet<String>, Vec<DesiredMount>) {
        let (held, free): (Vec<DesiredMount>, Vec<DesiredMount>) =
            declared.into_iter().partition(|d| self.holds(&d.target));
        (held.into_iter().map(|d| d.target).collect(), free)
    }
}

fn outside_roots(
    desired: &[DesiredMount],
    roots: &Result<Vec<PathBuf>, String>,
) -> BTreeMap<String, String> {
    desired
        .iter()
        .filter_map(|d| {
            let why = match roots {
                Ok(roots) => crate::mount_exec::root_for(&d.target, roots).err()?,
                Err(e) => e.clone(),
            };
            Some((d.target.clone(), why))
        })
        .collect()
}

fn unowned_s3(
    desired: &[DesiredMount],
    owner: &Result<Option<ServiceOwner>, String>,
) -> BTreeMap<String, String> {
    let why = match owner {
        Ok(Some(_)) => return BTreeMap::new(),
        Ok(None) => plugin_toolkit::storage::S3_OWNER_MISSING.to_owned(),
        Err(e) => e.clone(),
    };
    desired
        .iter()
        .filter(|d| d.fstype == "s3")
        .map(|d| (d.target.clone(), why.clone()))
        .collect()
}

fn unowned_s3_remedy(target: &str, why: &str) -> Remedy {
    let file = crate::mount_exec::S3_OWNER_FILE;
    Remedy::new(
        "storage.mount.s3_owner_missing",
        format!("{target} has no s3 service owner"),
    )
    .cause(format!(
        "root only mounts s3 buckets as a dedicated service user and leaves {target} unmounted ({why})."
    ))
    .action(
        ManualSteps::new("no s3 service owner is configured")
            .step(
                "Name the service user",
                format!(
                    "Write uid:gid of a dedicated non-root user to {file}; the file and every directory above it must be owned by root and not group- or world-writable."
                ),
            )
            .command(format!(
                "echo UID:GID | sudo tee {file} && sudo chown 0:0 {file} && sudo chmod 0644 {file}"
            ))
            .verify("orca mounts the bucket and clears this problem on its next pass")
            .warning("orca never applies this plan on its own"),
    )
}

fn unowned_s3_key(target: &str) -> String {
    format!("remediation:converge:s3-owner:{target}")
}

fn outside_roots_remedy(target: &str, why: &str) -> Remedy {
    Remedy::new(
        "storage.mount.outside_roots",
        format!("{target} is outside orca's mount roots"),
    )
    .cause(format!(
        "orca only mounts below its mount roots and leaves {target} unmounted ({why})."
    ))
    .action(
        ManualSteps::new("the mount target is not under an allowed root")
            .step(
                "Move the target under a mount root",
                format!(
                    "Change the desired mount's target to a path under {}.",
                    crate::mount_exec::host_mount_roots()
                        .ok()
                        .and_then(|r| r.first().map(|p| p.display().to_string()))
                        .unwrap_or_default()
                ),
            )
            .step(
                "Or allow its parent as a mount root",
                format!(
                    "Add the parent directory on its own line to {}; the file must be owned by root and not group- or world-writable.",
                    crate::mount_exec::MOUNT_ROOTS_FILE
                ),
            )
            .verify("orca mounts the target and clears this problem on its next pass")
            .warning("orca never applies this plan on its own"),
    )
}

fn foreign_targets(
    desired: &[DesiredMount],
    sources: &mount_managers::ManagerSources,
) -> BTreeMap<String, Vec<OtherManager>> {
    desired
        .iter()
        .filter_map(|d| {
            let managers = mount_managers::other_managers(&d.target, sources);
            (!managers.is_empty()).then(|| (d.target.clone(), managers))
        })
        .collect()
}

#[derive(Debug, Clone)]
struct HoldProblem {
    key: String,
    severity: Severity,
    remedy: Option<Remedy>,
}

const PAUSED_KEY: &str = "remediation:converge:paused";

const MOUNT_TABLE_KEY: &str = "remediation:converge:mount-table";

fn unreadable_table_remedy(why: &str) -> Remedy {
    Remedy::new(
        "storage.mount.table_unreadable",
        "Mount convergence is paused: the mount table is unreadable",
    )
    .cause(format!(
        "orca cannot read this host's mount table ({why}), so it cannot tell what is mounted and \
         makes no mount or unmount attempts until it can."
    ))
    .action(
        ManualSteps::new("no mount table provider answered on this host")
            .step(
                "Install or update the host plugin",
                "The plugin for this platform supplies the mount table; on macOS that is walrus.",
            )
            .verify("orca stops reporting this problem once a provider answers")
            .warning("orca never applies this plan on its own"),
    )
}

const MOUNT_ROOT_KEY: &str = "remediation:converge:mount-root";

fn untrusted_root_remedy(why: &str) -> Remedy {
    let root = crate::mount_exec::DEFAULT_MOUNT_ROOT;
    Remedy::new(
        "storage.mount.root_untrusted",
        "Mount convergence is paused: the mount root is not trusted",
    )
    .cause(format!(
        "{why}. orca makes no mount or unmount attempts until the root is fixed."
    ))
    .action(
        ManualSteps::new("the mount root has the wrong owner or mode")
            .step(
                "Give the root to root",
                format!("Make {root} a directory owned by root with mode 0755."),
            )
            .command(format!("sudo chown 0:0 {root} && sudo chmod 0755 {root}"))
            .verify("orca stops reporting this problem on its next pass")
            .warning("orca never applies this plan on its own"),
    )
}

fn wedged_key(target: &str) -> String {
    format!("remediation:converge:wedged:{target}")
}

fn outside_roots_key(target: &str) -> String {
    format!("remediation:converge:outside-roots:{target}")
}

fn stranger_key(target: &str) -> String {
    format!("remediation:converge:stranger:{target}")
}

fn other_manager_key(target: &str) -> String {
    format!("remediation:converge:other-manager:{target}")
}

fn hold_problems(holds: &Holds, desired_targets: &HashSet<String>) -> Vec<HoldProblem> {
    let mut targets: Vec<&String> = desired_targets.iter().collect();
    targets.sort_unstable();
    let mut out = vec![HoldProblem {
        key: PAUSED_KEY.to_owned(),
        severity: Severity::Critical,
        remedy: holds
            .guard
            .paused()
            .then(|| mount_guard::paused_remedy(&holds.guard, holds.platform)),
    }];
    out.push(HoldProblem {
        key: MOUNT_TABLE_KEY.to_owned(),
        severity: Severity::Critical,
        remedy: holds
            .unreadable_table
            .as_deref()
            .map(unreadable_table_remedy),
    });
    out.push(HoldProblem {
        key: MOUNT_ROOT_KEY.to_owned(),
        severity: Severity::Critical,
        remedy: holds.untrusted_root.as_deref().map(untrusted_root_remedy),
    });
    for t in targets {
        out.push(HoldProblem {
            key: wedged_key(t),
            severity: Severity::Critical,
            remedy: holds
                .guard
                .wedged
                .get(&mount_guard::norm_path(t))
                .map(|stuck| mount_guard::wedged_remedy(t, stuck, holds.platform)),
        });
        out.push(HoldProblem {
            key: outside_roots_key(t),
            severity: Severity::Error,
            remedy: holds
                .outside_roots
                .get(t)
                .map(|why| outside_roots_remedy(t, why)),
        });
        out.push(HoldProblem {
            key: unowned_s3_key(t),
            severity: Severity::Error,
            remedy: holds.unowned_s3.get(t).map(|why| unowned_s3_remedy(t, why)),
        });
        out.push(HoldProblem {
            key: stranger_key(t),
            severity: Severity::Error,
            remedy: holds
                .guard
                .strangers
                .get(&mount_guard::norm_path(t))
                .map(|groups| {
                    mount_guard::stranger_remedy(t, groups, &mount_guard::host_ledger_path())
                }),
        });
        out.push(HoldProblem {
            key: other_manager_key(t),
            severity: Severity::Error,
            remedy: holds
                .foreign
                .get(t)
                .map(|managers| mount_managers::other_manager_remedy(t, managers)),
        });
    }
    out
}

fn raised_keys() -> HashSet<String> {
    notifications::dismissable::list(notifications::dismissable::ListFilter {
        state: Some(State::Active),
        audience: None,
    })
    .map_or_else(
        |e| {
            warn!("[converge] notify: list: {e}");
            HashSet::new()
        },
        |raised| raised.into_iter().map(|n| n.key).collect(),
    )
}

fn cleared<'a>(problems: &'a [HoldProblem], raised: &HashSet<String>) -> Vec<&'a str> {
    problems
        .iter()
        .filter(|p| p.remedy.is_none() && raised.contains(&p.key))
        .map(|p| p.key.as_str())
        .collect()
}

fn report_holds(holds: &Holds, desired_targets: &HashSet<String>) {
    let problems = hold_problems(holds, desired_targets);
    for key in cleared(&problems, &raised_keys()) {
        resolve_notification(key);
    }
    for problem in problems {
        if let Some(remedy) = problem.remedy {
            warn!(
                "[converge] {}: {}",
                remedy.title,
                remedy.cause.as_deref().unwrap_or_default()
            );
            raise_remedy(problem.key, problem.severity, &remedy);
        }
    }
}

fn remedy_body(remedy: &Remedy) -> String {
    let mut body = remedy.cause.clone().unwrap_or_default();
    for action in &remedy.actions {
        body.push_str("\n\n");
        body.push_str(&action.to_string());
    }
    body
}

fn raise_remedy(key: String, severity: Severity, remedy: &Remedy) {
    raise_notification(
        key,
        severity,
        true,
        remedy.title.clone(),
        remedy_body(remedy),
    );
}

async fn tick(counters: &Counters, state_dir: Option<&Path>) -> anyhow::Result<()> {
    let this_host = host_identity::machine_id();
    let declared = desired_for_host(this_host)?;
    let desired_targets: HashSet<String> = declared.iter().map(|d| d.target.clone()).collect();
    let holds = Holds::observe(&declared);
    report_holds(&holds, &desired_targets);
    if holds.paused() {
        return Ok(());
    }
    let (held, desired) = holds.split(declared);
    let secret_files = resolve_secret_files(&desired).await;
    let secret_keep = secret_file_keep(&desired, &secret_files);
    let timeout = Duration::from_secs(PROBE_TIMEOUT_SECS);
    let table = TableView::read();
    let mut ledger = load_ledger(state_dir);
    let active_by_norm = table.active_by_norm();
    warn_stacked_owned(&table.count_by_target, &ledger);
    let mut orphan_unmounts = release_orphans(&mut ledger, &desired_targets, &active_by_norm);
    orphan_unmounts.retain(|t| holds.guard.admits(t).is_ok());

    let (presence, confirmed_stale) = probe_confirmed_presence(counters, &desired, timeout).await?;

    let elections = Elections::run(
        &desired,
        backoff_by_target(counters, &desired, &held)?,
        timeout,
    )
    .await;
    let (failover, drift) =
        failover_and_drift(counters, &desired, &presence, &elections, &table).await?;

    let mut actions = retain_owned_unmounts(
        plan(
            &desired,
            &presence.mounted_any,
            &presence.healthy,
            &failover,
            &drift.remount,
        ),
        &ledger,
    );
    actions.extend(
        orphan_unmounts
            .iter()
            .map(|t| Action::Unmount { target: t.clone() }),
    );
    let planning = MountPlanning {
        by_target: desired.iter().map(|d| (d.target.as_str(), d)).collect(),
        elections: &elections,
        table: &table,
        active_by_norm: &active_by_norm,
        secret_files: &secret_files,
    };
    let work = split_actions(&actions, &planning, &mut ledger).await;
    run_unmounts(&work.unmounts, &orphan_unmounts, &mut ledger).await;
    run_mounts(work.reqs, &secret_keep, counters, &mut ledger).await?;

    sync_secret_files(&secret_files, &secret_keep).await;
    adopt_desired_owned(
        &mut ledger,
        &desired,
        &active_by_norm,
        &table.fstype_by_norm,
    );
    surface_unowned_stale(&confirmed_stale, &ledger, &active_by_norm);
    for key in stale_unowned_resolved(&desired, &ledger, &presence.health_by_target) {
        resolve_notification(&key);
    }
    backend_recovery_sweep(&desired, timeout).await;
    reconcile_guest_mounts_at(this_host, state_dir.map(guest_ledger_file).as_deref()).await;

    save_ledger(state_dir, &ledger);
    persist_mount_state(
        this_host,
        &MountObservations {
            health: &presence.health_by_target,
            active_route: &table.active_by_target,
            active_options: &table.active_options_by_target(),
            drift: &drift.by_target,
            mount_count: &table.count_by_target,
            held: &held,
        },
    );
    Ok(())
}

#[derive::orca_struct(no_schema, eq, verbatim)]
struct GuestLedgerEntry {
    guest: String,
    target: String,
    applier: String,
    source: Option<String>,
}

static GUEST_LEDGER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn guest_ledger_file(state_dir: &Path) -> PathBuf {
    state_dir.join("managed_guest_mounts.json")
}

fn load_guest_ledger_at(path: &Path) -> Vec<GuestLedgerEntry> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    match serde_json::from_slice(&bytes) {
        Ok(l) => l,
        Err(e) => {
            let mut aside = path.as_os_str().to_owned();
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            aside.push(format!(".corrupt.{stamp}"));
            warn!(
                "[converge] guest-mount ledger {} ({} bytes) is corrupt ({e}); moving it to {}",
                path.display(),
                bytes.len(),
                Path::new(&aside).display()
            );
            if let Err(e) = std::fs::rename(path, &aside) {
                warn!("[converge] could not move corrupt guest-mount ledger aside: {e}");
            }
            Vec::new()
        }
    }
}

fn save_guest_ledger_at(path: &Path, ledger: &[GuestLedgerEntry]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let bytes = serde_json::to_vec(ledger).unwrap_or_else(|_| b"[]".to_vec());
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

type GuestAppliers = [Arc<dyn plugin_toolkit::storage::GuestMountApplier>];

async fn reconcile_guest_mounts_at(this_host: &str, ledger_path: Option<&Path>) {
    let appliers = plugin_toolkit::storage::guest_appliers();
    if appliers.is_empty() {
        return;
    }
    let _guard = GUEST_LEDGER_LOCK.lock().await;
    let desired = match desired_guest_mounts_for_host(this_host) {
        Ok(s) => s,
        Err(e) => {
            warn!("[converge] guest desired-state build failed: {e}");
            return;
        }
    };
    let mut ledger = ledger_path.map(load_guest_ledger_at).unwrap_or_default();
    let any_applied = apply_desired_guest_mounts(&desired, &appliers, &mut ledger).await;
    let kept = retire_undesired_guest_mounts(ledger, &desired, &appliers).await;
    if let Some(p) = ledger_path {
        persist_guest_ledger(p, &kept, any_applied);
    }
}

async fn apply_desired_guest_mounts(
    desired: &[plugin_toolkit::storage::GuestMountSpec],
    appliers: &GuestAppliers,
    ledger: &mut Vec<GuestLedgerEntry>,
) -> bool {
    let mut any_applied = false;
    for spec in desired {
        let source = spec.sources.first().filter(|s| s.starts_with('/')).cloned();
        for applier in appliers {
            if let Err(e) = applier.apply(spec).await {
                warn!(
                    "[converge] guest applier '{}' failed to apply {} in {}: {e}",
                    applier.name(),
                    spec.target,
                    spec.guest
                );
                continue;
            }
            debug!(
                "[converge] guest applier '{}' reconciled {} in {}",
                applier.name(),
                spec.target,
                spec.guest
            );
            any_applied = true;
            ledger.retain(|e| {
                !(e.guest == spec.guest && e.target == spec.target && e.applier == applier.name())
            });
            ledger.push(GuestLedgerEntry {
                guest: spec.guest.clone(),
                target: spec.target.clone(),
                applier: applier.name().to_owned(),
                source: source.clone(),
            });
        }
    }
    any_applied
}

async fn retire_undesired_guest_mounts(
    ledger: Vec<GuestLedgerEntry>,
    desired: &[plugin_toolkit::storage::GuestMountSpec],
    appliers: &GuestAppliers,
) -> Vec<GuestLedgerEntry> {
    let here: HashSet<(&str, &str)> = desired
        .iter()
        .map(|s| (s.guest.as_str(), s.target.as_str()))
        .collect();
    let mut kept = Vec::with_capacity(ledger.len());
    for entry in ledger {
        if here.contains(&(entry.guest.as_str(), entry.target.as_str())) {
            kept.push(entry);
            continue;
        }
        let Some(applier) = appliers.iter().find(|a| a.name() == entry.applier) else {
            if warn_unregistered_once(&entry.applier) {
                warn!(
                    "[converge] guest applier '{}' that applied {} in {} is not registered; keeping for retry",
                    entry.applier, entry.target, entry.guest
                );
            }
            kept.push(entry);
            continue;
        };
        match applier
            .remove(&entry.guest, &entry.target, entry.source.as_deref())
            .await
        {
            Ok(()) => info!(
                "[converge] removed guest mount {} from {}",
                entry.target, entry.guest
            ),
            Err(e) => {
                warn!(
                    "[converge] guest applier '{}' failed to remove {} from {}: {e}",
                    applier.name(),
                    entry.target,
                    entry.guest
                );
                kept.push(entry);
            }
        }
    }
    kept
}

fn persist_guest_ledger(path: &Path, kept: &[GuestLedgerEntry], any_applied: bool) {
    let Err(e) = save_guest_ledger_at(path, kept) else {
        return;
    };
    if !any_applied {
        warn!("[converge] could not persist guest-mount ledger: {e}");
        return;
    }
    if let Err(e2) = save_guest_ledger_at(path, kept) {
        error!(
            "[converge] could not persist guest-mount ledger after apply ({e}; retry: {e2}); applied mounts are untracked until the next save"
        );
    }
}

fn warn_unregistered_once(applier: &str) -> bool {
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    SEEN.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(HashSet::new)
        .insert(applier.to_owned())
}

struct MountObservations<'a> {
    health: &'a HashMap<String, MountHealth>,
    active_route: &'a HashMap<String, String>,
    active_options: &'a HashMap<String, String>,
    drift: &'a HashMap<String, bool>,
    mount_count: &'a HashMap<String, usize>,
    held: &'a HashSet<String>,
}

fn persist_mount_state(this_host: &str, seen: &MountObservations<'_>) {
    let MountObservations {
        health: health_by_target,
        active_route: active_by_target,
        active_options: active_options_by_target,
        drift: drift_by_target,
        mount_count: mount_count_by_target,
        held,
    } = seen;
    let rows = match mounts::endpoint_db::list() {
        Ok(rows) => rows,
        Err(e) => {
            warn!("[converge] could not read mounts to persist health: {e}");
            return;
        }
    };
    for mut row in rows {
        if row.host != this_host || held.contains(&row.target) {
            continue;
        }
        let health = health_by_target
            .get(&row.target)
            .copied()
            .unwrap_or(MountHealth::Missing);
        let active_route = active_by_target.get(&row.target).cloned();
        let active_options = active_options_by_target.get(&row.target).cloned();
        let drift =
            mounts::OptionsDrift::of(drift_by_target.get(&row.target).copied().unwrap_or(false));
        let multi_mounted = mount_count_by_target
            .get(&row.target)
            .is_some_and(|&n| n > 1);
        if row.health == health
            && row.active_route == active_route
            && row.active_options == active_options
            && row.drift == drift
            && row.multi_mounted == multi_mounted
        {
            continue;
        }
        if multi_mounted && !row.multi_mounted {
            warn!(
                "[converge] target {} is mounted more than once ({} stacked) — \
                 unwind with storage.mount.update action=unmount",
                row.target,
                mount_count_by_target.get(&row.target).copied().unwrap_or(0)
            );
        }
        row.health = health;
        row.active_route = active_route;
        row.active_options = active_options;
        row.drift = drift;
        row.multi_mounted = multi_mounted;
        if let Err(e) = mounts::endpoint_db::update(&row) {
            warn!(
                "[converge] could not persist health for {}: {e}",
                row.target
            );
        }
    }
}

fn remediation_policy() -> RemediationPolicy {
    match db::open_default() {
        Ok(conn) => remediation::policy(&conn).unwrap_or_default(),
        Err(e) => {
            warn!("[converge] could not read remediation policy ({e}); defaulting to notify");
            RemediationPolicy::default()
        }
    }
}

fn raise_notification(
    key: String,
    severity: Severity,
    actionable: bool,
    title: String,
    body: String,
) {
    let input = RaiseInput {
        key,
        source: NOTIFY_SOURCE.to_owned(),
        source_ref: None,
        severity,
        actionable,
        fix: None,
        title,
        body: Some(body),
        user_id: None,
    };
    if let Err(e) = notifications::dismissable::raise(&input) {
        warn!("[converge] notify: raise: {e}");
    }
}

fn resolve_notification(key: &str) {
    match notifications::dismissable::get(key) {
        Ok(Some(n)) if n.state == State::Active => {
            if let Err(e) = notifications::dismissable::dismiss(key) {
                warn!("[converge] notify: dismiss: {e}");
            }
        }
        Ok(_) => {}
        Err(e) => warn!("[converge] notify: get: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(target: &str) -> DesiredMount {
        d_with(target, RemountPolicy::default())
    }
    fn d_with(target: &str, remount_policy: RemountPolicy) -> DesiredMount {
        let sources = vec!["10.0.0.1:/e".to_owned(), "10.0.0.2:/e".to_owned()];
        let routes: Vec<Route> = sources
            .iter()
            .map(|s| {
                let (host, path) = s.split_once(':').unwrap();
                Route {
                    path: Some(path.to_owned()),
                    ..Route::new("lan_v4", "nfs", host, Some(2049))
                }
            })
            .collect();
        DesiredMount {
            target: target.to_owned(),
            backend: "nfs".to_owned(),
            fstype: "nfs4".to_owned(),
            sources,
            routes,
            remount_policy,
            replication: None,
            options: "vers=4.2,soft".to_owned(),
            credential: None,
        }
    }
    fn d_repl(target: &str, remount_policy: RemountPolicy) -> DesiredMount {
        DesiredMount {
            replication: Some("rep-0000".to_owned()),
            ..d_with(target, remount_policy)
        }
    }
    fn led(targets: &[&str]) -> Ledger {
        targets
            .iter()
            .map(|t| {
                (
                    mount_guard::norm_path(t),
                    format!("nas:/{}", mount_guard::norm_path(t).trim_start_matches('/')),
                )
            })
            .collect()
    }
    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(ToString::to_string).collect()
    }
    fn no_failover() -> HashMap<String, FailoverSignal> {
        HashMap::new()
    }
    fn no_drift() -> HashSet<String> {
        HashSet::new()
    }
    fn elected(source: &str, index: usize) -> Election {
        Election::Elected {
            source: source.to_owned(),
            index,
        }
    }

    #[test]
    fn bare_dir_absent_from_table_classifies_missing_despite_stat_ok() {
        assert_eq!(classify(true, MountHealth::Ok), Presence::Missing);
    }

    #[test]
    fn classify_uses_health_when_present_in_table() {
        assert_eq!(classify(false, MountHealth::Ok), Presence::Healthy);
        assert_eq!(classify(false, MountHealth::Missing), Presence::Missing);
        assert_eq!(classify(false, MountHealth::Stale), Presence::Stale);
        assert_eq!(classify(false, MountHealth::Timeout), Presence::Stale);
        assert_eq!(classify(false, MountHealth::Error), Presence::Stale);
        assert_eq!(classify(true, MountHealth::Stale), Presence::Missing);
    }

    #[test]
    fn missing_desired_is_mounted() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&[]),
            &set(&[]),
            &no_failover(),
            &no_drift(),
        );
        assert_eq!(
            out,
            vec![Action::Mount {
                target: "/mnt/data".into()
            }]
        );
    }

    #[test]
    fn healthy_desired_is_left_alone() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &no_failover(),
            &no_drift(),
        );
        assert!(out.is_empty());
    }

    #[test]
    fn stale_desired_is_unmounted_then_remounted_in_order() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&[]),
            &no_failover(),
            &no_drift(),
        );
        assert_eq!(
            out,
            vec![
                Action::Unmount {
                    target: "/mnt/data".into()
                },
                Action::Mount {
                    target: "/mnt/data".into()
                },
            ]
        );
    }

    #[test]
    fn undesired_mount_is_released() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data", "/mnt/old"]),
            &set(&["/mnt/data"]),
            &no_failover(),
            &no_drift(),
        );
        assert_eq!(
            out,
            vec![Action::Unmount {
                target: "/mnt/old".into()
            }]
        );
    }

    fn signal(elected: Election, active: &str, busy: bool) -> HashMap<String, FailoverSignal> {
        signal_repl(elected, active, busy, None)
    }
    fn signal_repl(
        elected: Election,
        active: &str,
        busy: bool,
        replication_healthy: Option<bool>,
    ) -> HashMap<String, FailoverSignal> {
        let mut m = HashMap::new();
        m.insert(
            "/mnt/data".to_owned(),
            FailoverSignal {
                elected,
                active: Some(active.to_owned()),
                busy,
                replication_healthy,
            },
        );
        m
    }

    #[test]
    fn healthy_failback_to_primary_swaps() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", false),
            &no_drift(),
        );
        assert_eq!(
            out,
            vec![
                Action::Unmount {
                    target: "/mnt/data".into()
                },
                Action::Mount {
                    target: "/mnt/data".into()
                },
            ]
        );
    }

    #[test]
    fn healthy_degrade_to_secondary_swaps() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.2:/e", 1), "10.0.0.1:/e", false),
            &no_drift(),
        );
        assert_eq!(out.len(), 2, "degrade remounts: {out:?}");
    }

    #[test]
    fn replication_healthy_permits_swap() {
        let out = plan(
            &[d_repl("/mnt/data", RemountPolicy::default())],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal_repl(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", false, Some(true)),
            &no_drift(),
        );
        assert_eq!(
            out.len(),
            2,
            "healthy replication permits the swap: {out:?}"
        );
    }

    #[test]
    fn replication_unknown_holds_swap() {
        let out = plan(
            &[d_repl("/mnt/data", RemountPolicy::default())],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal_repl(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", false, None),
            &no_drift(),
        );
        assert!(
            out.is_empty(),
            "unknown replication holds the swap: {out:?}"
        );
    }

    #[test]
    fn replication_unhealthy_holds_swap() {
        let out = plan(
            &[d_repl("/mnt/data", RemountPolicy::default())],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal_repl(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", false, Some(false)),
            &no_drift(),
        );
        assert!(
            out.is_empty(),
            "unhealthy replication holds the swap: {out:?}"
        );
    }

    #[test]
    fn no_replication_ref_ignores_health_and_swaps() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal_repl(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", false, Some(false)),
            &no_drift(),
        );
        assert_eq!(
            out.len(),
            2,
            "no ref → gate bypassed, swap proceeds: {out:?}"
        );
    }

    #[test]
    fn failback_held_when_return_to_primary_false() {
        let pol = RemountPolicy {
            failover: plugin_toolkit::storage::Failover {
                return_to_primary: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let out = plan(
            &[d_with("/mnt/data", pol)],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", false),
            &no_drift(),
        );
        assert!(out.is_empty(), "must stay degraded: {out:?}");
    }

    #[test]
    fn failover_disabled_never_swaps() {
        let pol = RemountPolicy {
            failover: plugin_toolkit::storage::Failover {
                enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let out = plan(
            &[d_with("/mnt/data", pol)],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.2:/e", 1), "10.0.0.1:/e", false),
            &no_drift(),
        );
        assert!(out.is_empty(), "pinned mount never swaps: {out:?}");
    }

    #[test]
    fn safe_aggression_busy_mount_is_not_disrupted() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", true),
            &no_drift(),
        );
        assert!(out.is_empty(), "Safe never disrupts a busy mount: {out:?}");
    }

    #[test]
    fn force_aggression_swaps_even_when_busy() {
        let pol = RemountPolicy {
            aggression: RemountAggression::Force,
            ..Default::default()
        };
        let out = plan(
            &[d_with("/mnt/data", pol)],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", true),
            &no_drift(),
        );
        assert_eq!(out.len(), 2, "Force swaps a busy mount: {out:?}");
    }

    #[test]
    fn keep_stale_counter_key_preserves_failover_streak() {
        let desired = vec![d("/mnt/data")];
        assert!(keep_stale_counter_key("failover:/mnt/data", &desired));
        assert!(keep_stale_counter_key("failover:/mnt/gone", &desired));
        assert!(keep_stale_counter_key("/mnt/data", &desired));
        assert!(!keep_stale_counter_key("/mnt/gone", &desired));
    }

    #[test]
    fn failover_confirm_streak_accrues_across_ticks_despite_stale_prune() {
        use std::collections::HashMap;
        let desired = vec![d("/mnt/data")];
        let key = "failover:/mnt/data".to_owned();
        let confirm_ticks = 2u32;
        let mut counters: HashMap<String, u32> = HashMap::new();
        let mut confirmed_on_tick = None;
        for tick in 1..=3 {
            counters.retain(|t, _| keep_stale_counter_key(t, &desired));
            let n = counters.entry(key.clone()).or_insert(0);
            *n += 1;
            if *n >= confirm_ticks && confirmed_on_tick.is_none() {
                confirmed_on_tick = Some(tick);
            }
        }
        assert_eq!(
            confirmed_on_tick,
            Some(2),
            "failover streak must confirm on the 2nd consecutive swap-worthy tick"
        );
    }

    #[test]
    fn mounted_on_held_source_is_swapped_to_enabled_election() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.1:/e", 0), "held:/e", false),
            &no_drift(),
        );
        assert_eq!(
            out.len(),
            2,
            "un-hold remounts onto an enabled source: {out:?}"
        );
    }

    #[test]
    fn healthy_on_elected_source_is_unchanged() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.1:/e", 0), "10.0.0.1:/e", false),
            &no_drift(),
        );
        assert!(out.is_empty(), "already on the elected source: {out:?}");
    }

    #[test]
    fn mount_req_uses_elected_source_and_rendered_options() {
        let req = mount_req(&d("/mnt/data"), "10.0.0.2:/e", None);
        assert_eq!(req.source, "10.0.0.2:/e");
        assert_eq!(req.target, "/mnt/data");
        assert_eq!(req.fstype, "nfs4");
        assert_eq!(req.options, "vers=4.2,soft");
        assert!(req.secret_file.is_none());
    }

    #[test]
    fn source_of_route_renders_nfs_and_smb_shapes() {
        let nfs = Route {
            path: Some("/export/pool".into()),
            ..Route::new("lan_v4", "nfs", "10.0.0.1", Some(2049))
        };
        assert_eq!(source_of_route("nfs4", &nfs), "10.0.0.1:/export/pool");
        let smb = Route {
            path: Some("/media".into()),
            ..Route::new("lan_v4", "cifs", "server", Some(445))
        };
        assert_eq!(source_of_route("cifs", &smb), "//server/media");
        let bare = Route::new("lan_v4", "nfs", "10.0.0.9", Some(2049));
        assert_eq!(source_of_route("nfs4", &bare), "10.0.0.9");
    }

    #[test]
    fn structured_route_round_trips_through_source_of_route() {
        let r = plugin_toolkit::route::parse_route("lan_v4=nfs://10.0.0.10:2049/mnt/user/data")
            .unwrap();
        assert_eq!(source_of_route("nfs4", &r), "10.0.0.10:/mnt/user/data");
    }

    #[test]
    fn mount_execution_proceeds_on_empty_target() {
        let desired = vec!["10.0.0.1:/e".to_owned(), "10.0.0.2:/e".to_owned()];
        assert_eq!(
            mount_execution("10.0.0.1:/e", &desired, None),
            MountExec::Proceed
        );
    }

    #[test]
    fn mount_execution_adopts_when_desired_source_already_mounted() {
        let desired = vec!["10.0.0.1:/e".to_owned(), "10.0.0.2:/e".to_owned()];
        assert_eq!(
            mount_execution("10.0.0.1:/e", &desired, Some("10.0.0.1:/e")),
            MountExec::Adopt
        );
        assert_eq!(
            mount_execution("10.0.0.1:/e", &desired, Some("10.0.0.2:/e")),
            MountExec::Adopt
        );
    }

    #[test]
    fn stale_unowned_desired_source_is_adopted_then_remounted() {
        let desired = d("/mnt/data");
        let mut ledger = Ledger::new();
        let stale_plan = || {
            plan(
                std::slice::from_ref(&desired),
                &set(&["/mnt/data"]),
                &HashSet::new(),
                &no_failover(),
                &no_drift(),
            )
        };
        let actions = retain_owned_unmounts(stale_plan(), &ledger);
        assert_eq!(
            actions,
            vec![Action::Mount {
                target: "/mnt/data".into()
            }]
        );
        let active = "10.0.0.1:/e/";
        assert_eq!(
            mount_execution("10.0.0.2:/e", &desired.sources, Some(active)),
            MountExec::Adopt
        );
        assert!(adopt_owns(active, "nfs4", &desired.sources));
        ledger.insert(mount_guard::norm_path("/mnt/data/"), active.to_owned());
        assert_eq!(
            retain_owned_unmounts(stale_plan(), &ledger),
            vec![
                Action::Unmount {
                    target: "/mnt/data".into()
                },
                Action::Mount {
                    target: "/mnt/data".into()
                }
            ]
        );
    }

    #[test]
    fn healthy_unowned_desired_mount_is_owned_then_removed_once() {
        let desired = vec![d("/mnt/data")];
        let mut ledger = Ledger::new();
        let active: HashMap<String, &str> = [("/mnt/data".to_owned(), "10.0.0.1:/e")].into();
        let fstype: HashMap<String, String> = [("/mnt/data".to_owned(), "nfs4".to_owned())].into();
        assert!(
            plan(
                &desired,
                &set(&["/mnt/data"]),
                &set(&["/mnt/data"]),
                &no_failover(),
                &no_drift(),
            )
            .is_empty()
        );
        adopt_desired_owned(&mut ledger, &desired, &active, &fstype);
        assert_eq!(
            ledger.get("/mnt/data").map(String::as_str),
            Some("10.0.0.1:/e")
        );
        let orphans = orphan_targets(&ledger, &HashSet::new());
        assert_eq!(orphans, vec!["/mnt/data".to_owned()]);
        assert_eq!(
            orphan_action(&ledger["/mnt/data"], Some("10.0.0.1:/e")),
            OrphanAction::Unmount
        );
        ledger.remove("/mnt/data");
        adopt_desired_owned(&mut ledger, &[], &active, &fstype);
        assert!(orphan_targets(&ledger, &HashSet::new()).is_empty());
    }

    #[test]
    fn bind_at_desired_target_stays_unowned_through_ownership_pass() {
        let desired = d("/mnt/data");
        let mut ledger = Ledger::new();
        let active: HashMap<String, &str> = [("/mnt/data".to_owned(), "10.0.0.1:/e")].into();
        let fstype: HashMap<String, String> = [("/mnt/data".to_owned(), "none".to_owned())].into();
        adopt_desired_owned(&mut ledger, &[desired], &active, &fstype);
        assert!(ledger.is_empty());
    }

    #[test]
    fn stale_unowned_notification_resolves_when_owned_or_healthy() {
        let desired = vec![d("/mnt/a"), d("/mnt/b"), d("/mnt/c")];
        let ledger = led(&["/mnt/a"]);
        let health: HashMap<String, MountHealth> = [
            ("/mnt/b".to_owned(), MountHealth::Ok),
            ("/mnt/c".to_owned(), MountHealth::Stale),
        ]
        .into();
        assert_eq!(
            stale_unowned_resolved(&desired, &ledger, &health),
            vec![stale_unowned_key("/mnt/a"), stale_unowned_key("/mnt/b")]
        );
    }

    #[test]
    fn bind_at_desired_target_is_never_owned() {
        let desired = vec!["10.0.0.1:/e".to_owned()];
        assert!(!adopt_owns("10.0.0.1:/e", "none", &desired));
        assert!(!adopt_owns("/dev/sda1", "ext4", &desired));
        assert!(!adopt_owns("10.0.0.9:/e", "nfs", &desired));
        assert!(adopt_owns("//NAS/e", "cifs", &["//nas/e".to_owned()]));
    }

    #[test]
    fn post_mount_ledger_update_matches_across_target_spelling() {
        let req = |target: &str, source: &str| MountReq {
            source: source.into(),
            target: target.into(),
            fstype: "nfs4".into(),
            options: String::new(),
            secret_file: None,
        };
        let reqs = vec![req("/mnt/a/", "nas:/a"), req("/mnt/b", "nas:/b")];
        let mut ledger = Ledger::new();
        record_mounted_sources(
            &mut ledger,
            &mounted_sources(&reqs),
            &[
                "/mnt/a".to_owned(),
                "/mnt/b/".to_owned(),
                "/mnt/x".to_owned(),
            ],
        );
        assert_eq!(
            ledger,
            Ledger::from([
                ("/mnt/a".to_owned(), "nas:/a".to_owned()),
                ("/mnt/b".to_owned(), "nas:/b".to_owned()),
            ])
        );
    }

    #[test]
    fn same_source_bracketed_ipv6_ignores_case() {
        assert!(same_source("[FE80::1]:/x", "[fe80::1]:/x"));
        assert!(same_source("[FE80::1]:/x/", "[fe80::1]:/x"));
        assert!(!same_source("[fe80::1]:/x", "[fe80::2]:/x"));
    }

    #[test]
    fn mount_execution_refuses_to_stack_on_foreign_source() {
        let desired = vec!["mossa:/e".to_owned()];
        assert_eq!(
            mount_execution("mossa:/e", &desired, Some("gryth:/e")),
            MountExec::Foreign("gryth:/e".to_owned())
        );
    }

    #[test]
    fn orphan_targets_are_ledger_minus_desired() {
        let ledger = led(&["/mnt/data", "/mnt/old", "/mnt/gone"]);
        let desired = set(&["/mnt/data"]);
        let mut orphans = orphan_targets(&ledger, &desired);
        orphans.sort();
        assert_eq!(orphans, vec!["/mnt/gone".to_owned(), "/mnt/old".to_owned()]);
    }

    #[test]
    fn targets_trim_trailing_slashes_but_keep_root() {
        assert_eq!(mount_guard::norm_path("/mnt/data/"), "/mnt/data");
        assert_eq!(mount_guard::norm_path("/mnt/data//"), "/mnt/data");
        assert_eq!(mount_guard::norm_path("/mnt/data"), "/mnt/data");
        assert_eq!(mount_guard::norm_path("/"), "/");
    }

    #[test]
    fn orphan_targets_match_desired_across_trailing_slash() {
        assert!(orphan_targets(&led(&["/mnt/data"]), &set(&["/mnt/data/"])).is_empty());
    }

    #[test]
    fn load_ledger_at_normalizes_keys() {
        let path =
            std::env::temp_dir().join(format!("orca-ledger-norm-{}.json", std::process::id()));
        std::fs::write(&path, br#"{"/mnt/x/":"nas:/x"}"#).expect("write ledger");
        assert_eq!(
            load_ledger_at(&path),
            Ledger::from([("/mnt/x".to_owned(), "nas:/x".to_owned())])
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn orphan_still_on_recorded_source_is_unmounted() {
        assert_eq!(
            orphan_action("//nas/data", Some("//NAS/data/")),
            OrphanAction::Unmount
        );
    }

    #[test]
    fn orphan_no_longer_mounted_is_forgotten() {
        assert_eq!(orphan_action("//nas/data", None), OrphanAction::Forget);
    }

    #[test]
    fn orphan_occupied_by_another_source_is_never_unmounted() {
        assert_eq!(
            orphan_action("nas:/data", Some("/dev/sdb1")),
            OrphanAction::ForgetForeign("/dev/sdb1".to_owned())
        );
    }

    #[test]
    fn foreign_mount_not_in_ledger_is_never_unmounted() {
        let ledger = Ledger::new();
        assert!(orphan_targets(&ledger, &HashSet::new()).is_empty());
        let actions = retain_owned_unmounts(
            plan(
                &[],
                &set(&["/mnt/data", "/mnt/backups"]),
                &HashSet::new(),
                &no_failover(),
                &no_drift(),
            ),
            &ledger,
        );
        assert!(actions.is_empty());
    }

    #[test]
    fn stale_foreign_mount_at_desired_target_keeps_mount_drops_unmount() {
        let actions = retain_owned_unmounts(
            plan(
                &[d("/mnt/data")],
                &set(&["/mnt/data"]),
                &HashSet::new(),
                &no_failover(),
                &no_drift(),
            ),
            &Ledger::new(),
        );
        assert_eq!(
            actions,
            vec![Action::Mount {
                target: "/mnt/data".into()
            }]
        );
    }

    #[test]
    fn owned_mount_no_longer_desired_is_unmounted_once() {
        let ledger = led(&["/mnt/old/"]);
        let orphans = orphan_targets(&ledger, &HashSet::new());
        assert_eq!(orphans, vec!["/mnt/old".to_owned()]);
        assert_eq!(
            orphan_action(&ledger["/mnt/old"], Some("nas:/mnt/old")),
            OrphanAction::Unmount
        );
        let actions = retain_owned_unmounts(
            plan(
                &[],
                &set(&["/mnt/old"]),
                &HashSet::new(),
                &no_failover(),
                &no_drift(),
            ),
            &ledger,
        );
        assert_eq!(
            actions,
            vec![Action::Unmount {
                target: "/mnt/old".into()
            }]
        );
    }

    #[test]
    fn orphan_targets_empty_when_all_desired() {
        let ledger = led(&["/mnt/data", "/mnt/media"]);
        let desired = set(&["/mnt/data", "/mnt/media"]);
        assert!(orphan_targets(&ledger, &desired).is_empty());
    }

    fn live(opts: &str) -> Vec<String> {
        opts.split(',').map(str::to_owned).collect()
    }

    #[test]
    fn options_drifted_hard_live_vs_soft_desired_is_drift() {
        let live = live(
            "rw,relatime,vers=4.2,rsize=1048576,wsize=1048576,namlen=255,acregmin=30,\
             acregmax=30,acdirmax=30,hard,proto=tcp,nconnect=4,timeo=150,retrans=3,sec=sys,\
             clientaddr=192.0.2.6,local_lock=none,addr=10.0.0.10",
        );
        let desired = "vers=4.2,soft,softreval,timeo=150,retrans=3,nconnect=4,actimeo=30";
        assert!(options_drifted(desired, &live), "hard live vs soft desired");
    }

    #[test]
    fn options_drifted_soft_live_matching_desired_is_no_drift() {
        let live = live(
            "rw,relatime,vers=4.2,rsize=1048576,wsize=1048576,namlen=255,acregmin=30,\
             acregmax=30,acdirmax=30,soft,softreval,proto=tcp,nconnect=4,timeo=150,retrans=3,\
             sec=sys,clientaddr=192.0.2.6,local_lock=none,addr=10.0.0.10",
        );
        let desired = "vers=4.2,soft,softreval,timeo=150,retrans=3,nconnect=4,actimeo=30";
        assert!(
            !options_drifted(desired, &live),
            "soft live already matches desired — no drift"
        );
    }

    #[test]
    fn options_drifted_on_keyed_tunable_changes() {
        let base =
            "vers=4.2,soft,softreval,proto=tcp,nconnect=4,timeo=150,retrans=3,addr=10.0.0.10";
        let desired = "vers=4.2,soft,softreval,timeo=150,retrans=3,nconnect=4";
        assert!(
            !options_drifted(desired, &live(base)),
            "identical keyed set"
        );
        assert!(
            options_drifted(desired, &live(&base.replace("timeo=150", "timeo=600"))),
            "timeo change is drift"
        );
        assert!(
            options_drifted(desired, &live(&base.replace("nconnect=4", "nconnect=1"))),
            "nconnect change is drift"
        );
        assert!(
            options_drifted(desired, &live(&base.replace("vers=4.2", "vers=4.1"))),
            "vers change is drift"
        );
    }

    #[test]
    fn options_drifted_ignores_softreval_when_neither_pins_it() {
        let live = live("rw,vers=4.2,soft,proto=tcp,timeo=150,retrans=3,nconnect=4,addr=10.0.0.10");
        let desired = "vers=4.2,soft,timeo=150,retrans=3,nconnect=4";
        assert!(!options_drifted(desired, &live));
    }

    #[test]
    fn option_drift_target_is_unmounted_then_remounted() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &no_failover(),
            &set(&["/mnt/data"]),
        );
        assert_eq!(
            out,
            vec![
                Action::Unmount {
                    target: "/mnt/data".into()
                },
                Action::Mount {
                    target: "/mnt/data".into()
                },
            ]
        );
    }

    #[test]
    fn same_source_tolerates_trailing_slash_and_host_case() {
        assert!(same_source("mossa:/mnt/user/data", "mossa:/mnt/user/data/"));
        assert!(same_source("MOSSA:/mnt/user/data", "mossa:/mnt/user/data"));
        assert!(same_source("//server/media", "//SERVER/media/"));
        assert!(!same_source(
            "10.0.0.10:/mnt/user/data",
            "mossa:/mnt/user/data"
        ));
        assert!(!same_source("mossa:/mnt/user/Data", "mossa:/mnt/user/data"));
        assert!(!same_source("mossa:/mnt/user/a", "mossa:/mnt/user/b"));
    }

    #[test]
    fn drift_idle_on_elected_source_remounts_despite_trailing_slash() {
        assert_eq!(
            drift_action(
                Some("mossa:/mnt/user/data"),
                Some("mossa:/mnt/user/data/"),
                RemountAggression::Safe,
                false,
            ),
            DriftDecision::Remount,
        );
        assert_eq!(
            drift_action(
                Some("mossa:/mnt/user/data"),
                Some("mossa:/mnt/user/data"),
                RemountAggression::Force,
                false,
            ),
            DriftDecision::Remount,
        );
    }

    #[test]
    fn drift_busy_under_safe_defers_not_remounts() {
        assert_eq!(
            drift_action(
                Some("mossa:/e"),
                Some("mossa:/e"),
                RemountAggression::Safe,
                true,
            ),
            DriftDecision::DeferBusySafe,
        );
        assert_eq!(
            drift_action(
                Some("mossa:/e"),
                Some("mossa:/e"),
                RemountAggression::Force,
                true,
            ),
            DriftDecision::Remount,
        );
    }

    #[test]
    fn drift_off_elected_or_no_election_does_not_remount() {
        assert_eq!(
            drift_action(
                Some("mossa:/e"),
                Some("gryth:/e"),
                RemountAggression::Force,
                false,
            ),
            DriftDecision::NotOnElected,
        );
        assert_eq!(
            drift_action(None, Some("mossa:/e"), RemountAggression::Force, false),
            DriftDecision::NoElection,
        );
        assert_eq!(
            drift_action(Some("mossa:/e"), None, RemountAggression::Force, false),
            DriftDecision::NotOnElected,
        );
    }

    #[test]
    fn ledger_round_trips_through_disk() {
        let path =
            std::env::temp_dir().join(format!("orca-ledger-test-{}.json", std::process::id()));
        std::fs::remove_file(&path).ok();
        assert!(
            load_ledger_at(&path).is_empty(),
            "absent ledger must be empty"
        );

        let want = led(&["/mnt/a", "/mnt/b"]);
        save_ledger_at(&path, &want).expect("save ledger");
        assert_eq!(load_ledger_at(&path), want);

        let want2 = led(&["/mnt/a"]);
        save_ledger_at(&path, &want2).expect("save ledger 2");
        assert_eq!(load_ledger_at(&path), want2);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn host_of_source_parses_nfs_and_smb_shapes() {
        assert_eq!(
            host_of_source("mossa:/mnt/user/data").as_deref(),
            Some("mossa")
        );
        assert_eq!(host_of_source("10.0.0.10:/e").as_deref(), Some("10.0.0.10"));
        assert_eq!(host_of_source("//server/media").as_deref(), Some("server"));
        assert_eq!(
            host_of_source("//user@server/media").as_deref(),
            Some("server")
        );
        assert_eq!(host_of_source("//server").as_deref(), Some("server"));
    }

    #[test]
    fn host_of_source_rejects_shapes_without_a_host() {
        assert_eq!(host_of_source("noscheme"), None);
        assert_eq!(host_of_source("///share"), None);
        assert_eq!(host_of_source(":/export"), None);
        assert_eq!(host_of_source(""), None);
    }

    #[test]
    fn norm_source_normalizes_each_shape() {
        assert_eq!(norm_source("MOSSA:/mnt/User/"), "mossa:/mnt/User");
        assert_eq!(norm_source("//SERVER/Media/"), "//server/Media");
        assert_eq!(norm_source("//SERVER"), "//server");
        assert_eq!(norm_source("HOST/"), "host");
    }

    #[test]
    fn elected_source_maps_election_to_optional_string() {
        assert_eq!(
            elected_source(&elected("10.0.0.1:/e", 0)).as_deref(),
            Some("10.0.0.1:/e")
        );
        assert_eq!(elected_source(&Election::Empty), None);
    }

    #[test]
    fn mount_req_carries_secret_file_when_present() {
        let sf = crate::mount_exec::SecretFile {
            path: "/run/orca/secret".to_owned(),
            contents: "user=alice".to_owned(),
        };
        let req = mount_req(&d("/mnt/data"), "10.0.0.1:/e", Some(sf));
        let got = req.secret_file.expect("secret file present");
        assert_eq!(got.path, "/run/orca/secret");
        assert_eq!(got.contents, "user=alice");
    }

    #[test]
    fn options_drifted_soft_desired_vs_hard_live_symmetric() {
        let live = live("rw,vers=4.2,soft,proto=tcp,timeo=150,addr=10.0.0.10");
        assert!(options_drifted("vers=4.2,hard,timeo=150", &live));
    }

    #[test]
    fn options_drifted_no_hardness_pin_is_no_drift() {
        let live = live("rw,vers=4.2,hard,proto=tcp,timeo=150,addr=10.0.0.10");
        assert!(!options_drifted("vers=4.2,timeo=150", &live));
    }

    #[test]
    fn options_drifted_softreval_desired_missing_live_is_drift() {
        let live = live("rw,vers=4.2,soft,proto=tcp,timeo=150,addr=10.0.0.10");
        assert!(options_drifted("vers=4.2,soft,softreval,timeo=150", &live));
    }

    #[test]
    fn options_drifted_keyed_absent_from_live_is_drift() {
        let live = live("rw,vers=4.2,soft,proto=tcp,timeo=150,addr=10.0.0.10");
        assert!(options_drifted("vers=4.2,soft,nconnect=4", &live));
    }

    #[test]
    fn options_drifted_empty_desired_never_drifts() {
        let live = live("rw,vers=4.2,hard,proto=tcp,timeo=600,addr=10.0.0.10");
        assert!(!options_drifted("", &live));
        assert!(!options_drifted(" , , ", &live));
    }

    #[test]
    fn plan_handles_mixed_desired_set_in_order() {
        let out = plan(
            &[d("/mnt/a"), d("/mnt/b"), d("/mnt/c")],
            &set(&["/mnt/b", "/mnt/c", "/mnt/stray"]),
            &set(&["/mnt/b"]),
            &no_failover(),
            &no_drift(),
        );
        assert_eq!(
            out,
            vec![
                Action::Mount {
                    target: "/mnt/a".into()
                },
                Action::Unmount {
                    target: "/mnt/c".into()
                },
                Action::Mount {
                    target: "/mnt/c".into()
                },
                Action::Unmount {
                    target: "/mnt/stray".into()
                },
            ]
        );
    }

    #[test]
    fn plan_empty_desired_releases_all_mounted() {
        let out = plan(
            &[],
            &set(&["/mnt/gone"]),
            &set(&[]),
            &no_failover(),
            &no_drift(),
        );
        assert_eq!(
            out,
            vec![Action::Unmount {
                target: "/mnt/gone".into()
            }]
        );
    }

    #[test]
    fn load_ledger_at_garbage_bytes_reads_as_empty() {
        let path =
            std::env::temp_dir().join(format!("orca-ledger-garbage-{}.json", std::process::id()));
        std::fs::write(&path, b"not json at all").expect("write garbage");
        assert!(
            load_ledger_at(&path).is_empty(),
            "unparseable ledger must degrade to empty, not panic"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn save_ledger_at_creates_missing_parent_dir() {
        let dir = std::env::temp_dir().join(format!("orca-ledger-nested-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let path = dir.join("sub").join("managed_mounts.json");
        let want = led(&["/mnt/x"]);
        save_ledger_at(&path, &want).expect("save creates parent dirs");
        assert_eq!(load_ledger_at(&path), want);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn should_swap_holds_on_unchanged_and_empty_election() {
        let dm = d("/mnt/data");
        let unchanged = FailoverSignal {
            elected: elected("10.0.0.1:/e", 0),
            active: Some("10.0.0.1:/e".to_owned()),
            busy: false,
            replication_healthy: None,
        };
        assert!(!should_swap(&dm, &unchanged));
        let empty = FailoverSignal {
            elected: Election::Empty,
            active: Some("10.0.0.1:/e".to_owned()),
            busy: false,
            replication_healthy: None,
        };
        assert!(!should_swap(&dm, &empty));
    }

    #[test]
    fn should_swap_mount_transition_with_no_active_holds() {
        let dm = d("/mnt/data");
        let sig = FailoverSignal {
            elected: elected("10.0.0.1:/e", 0),
            active: None,
            busy: false,
            replication_healthy: None,
        };
        assert!(!should_swap(&dm, &sig));
    }

    #[test]
    fn should_swap_mount_transition_off_held_source_swaps() {
        let dm = d("/mnt/data");
        let sig = FailoverSignal {
            elected: elected("10.0.0.1:/e", 0),
            active: Some("held:/e".to_owned()),
            busy: false,
            replication_healthy: None,
        };
        assert!(should_swap(&dm, &sig));
    }

    #[test]
    fn should_swap_replication_healthy_but_safe_busy_still_holds() {
        let dm = d_repl("/mnt/data", RemountPolicy::default());
        let sig = FailoverSignal {
            elected: elected("10.0.0.1:/e", 0),
            active: Some("10.0.0.2:/e".to_owned()),
            busy: true,
            replication_healthy: Some(true),
        };
        assert!(!should_swap(&dm, &sig));
    }

    #[test]
    fn should_swap_replication_healthy_and_idle_swaps() {
        let dm = d_repl("/mnt/data", RemountPolicy::default());
        let sig = FailoverSignal {
            elected: elected("10.0.0.1:/e", 0),
            active: Some("10.0.0.2:/e".to_owned()),
            busy: false,
            replication_healthy: Some(true),
        };
        assert!(should_swap(&dm, &sig));
    }

    #[test]
    fn should_swap_disabled_short_circuits_before_transition() {
        let pol = RemountPolicy {
            failover: plugin_toolkit::storage::Failover {
                enabled: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let dm = d_with("/mnt/data", pol);
        let sig = FailoverSignal {
            elected: elected("10.0.0.1:/e", 0),
            active: Some("10.0.0.2:/e".to_owned()),
            busy: false,
            replication_healthy: Some(true),
        };
        assert!(!should_swap(&dm, &sig));
    }

    #[test]
    fn source_of_route_smb_without_path_is_bare_value() {
        let bare = Route::new("lan_v4", "cifs", "server", Some(445));
        assert_eq!(source_of_route("cifs", &bare), "server");
    }

    #[test]
    fn source_of_route_non_nfs_backend_uses_smb_shape() {
        let r = Route {
            path: Some("/vol".into()),
            ..Route::new("lan_v4", "cifs", "host", Some(445))
        };
        assert_eq!(source_of_route("smb3", &r), "//host/vol");
        assert_eq!(source_of_route("nfs", &r), "host:/vol");
    }

    #[test]
    fn mount_execution_adopts_when_active_equals_elected_outside_desired() {
        let desired = vec!["10.0.0.9:/e".to_owned()];
        assert_eq!(
            mount_execution("10.0.0.1:/e", &desired, Some("10.0.0.1:/e")),
            MountExec::Adopt
        );
    }

    #[test]
    fn mount_execution_empty_desired_with_occupant_is_foreign() {
        assert_eq!(
            mount_execution("10.0.0.1:/e", &[], Some("gryth:/e")),
            MountExec::Foreign("gryth:/e".to_owned())
        );
    }

    #[test]
    fn host_of_source_smb_trailing_at_yields_empty_none() {
        assert_eq!(host_of_source("//server@/x"), None);
    }

    #[test]
    fn host_of_source_nfs_trims_whitespace_host() {
        assert_eq!(
            host_of_source("  mossa  :/export").as_deref(),
            Some("mossa")
        );
        assert_eq!(host_of_source("   :/export"), None);
    }

    #[test]
    fn norm_source_smb_authority_only_trailing_slash() {
        assert_eq!(norm_source("//SERVER/"), "//server/");
    }

    #[test]
    fn same_source_bare_tokens_case_and_slash_insensitive() {
        assert!(same_source("HOST/", "host"));
        assert!(!same_source("host-a", "host-b"));
    }

    #[test]
    fn options_drifted_desired_soft_but_live_has_no_hardness_no_drift() {
        let live = live("rw,vers=4.2,proto=tcp,timeo=150,addr=10.0.0.10");
        assert!(!options_drifted("vers=4.2,soft", &live));
    }

    #[test]
    fn options_drifted_live_soft_desired_hard_but_no_common_keys() {
        let live = live("rw,soft,proto=tcp");
        assert!(options_drifted("hard", &live));
    }

    #[test]
    fn options_drifted_matching_hardness_and_keyed_no_drift() {
        let live = live("rw,soft,vers=4.2,timeo=150,retrans=3,nconnect=4,addr=1.1.1.1");
        assert!(!options_drifted(
            "soft,vers=4.2,timeo=150,retrans=3,nconnect=4",
            &live
        ));
    }

    #[test]
    fn plan_stale_takes_precedence_over_failover_signal() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&[]),
            &signal(elected("10.0.0.1:/e", 0), "10.0.0.2:/e", false),
            &no_drift(),
        );
        assert_eq!(
            out,
            vec![
                Action::Unmount {
                    target: "/mnt/data".into()
                },
                Action::Mount {
                    target: "/mnt/data".into()
                },
            ]
        );
    }

    #[test]
    fn plan_drift_set_ignored_for_missing_target() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&[]),
            &set(&[]),
            &no_failover(),
            &set(&["/mnt/data"]),
        );
        assert_eq!(
            out,
            vec![Action::Mount {
                target: "/mnt/data".into()
            }]
        );
    }

    #[test]
    fn plan_failover_swap_falls_through_to_drift_when_not_swapping() {
        let out = plan(
            &[d("/mnt/data")],
            &set(&["/mnt/data"]),
            &set(&["/mnt/data"]),
            &signal(elected("10.0.0.1:/e", 0), "10.0.0.1:/e", false),
            &set(&["/mnt/data"]),
        );
        assert_eq!(out.len(), 2, "drift remount after non-swap: {out:?}");
    }

    #[test]
    fn plan_multiple_orphans_all_released() {
        let mut out = plan(
            &[],
            &set(&["/mnt/a", "/mnt/b"]),
            &set(&["/mnt/a", "/mnt/b"]),
            &no_failover(),
            &no_drift(),
        );
        out.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
        assert_eq!(
            out,
            vec![
                Action::Unmount {
                    target: "/mnt/a".into()
                },
                Action::Unmount {
                    target: "/mnt/b".into()
                },
            ]
        );
    }

    #[test]
    fn orphan_targets_empty_ledger_is_empty() {
        let desired = set(&["/mnt/data"]);
        assert!(orphan_targets(&Ledger::new(), &desired).is_empty());
    }

    #[test]
    fn save_ledger_at_writes_target_to_source_object() {
        let path =
            std::env::temp_dir().join(format!("orca-ledger-shape-{}.json", std::process::id()));
        std::fs::remove_file(&path).ok();
        save_ledger_at(&path, &led(&["/mnt/only"])).expect("save ledger");
        let raw = std::fs::read_to_string(&path).expect("read ledger");
        assert_eq!(raw, "{\"/mnt/only\":\"nas:/mnt/only\"}");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn legacy_array_ledger_reads_as_empty_so_adopted_mounts_are_not_owned() {
        let path =
            std::env::temp_dir().join(format!("orca-ledger-read-{}.json", std::process::id()));
        std::fs::write(&path, b"[\"/mnt/x\",\"/mnt/y\"]").expect("write ledger");
        assert!(load_ledger_at(&path).is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn save_ledger_at_empty_is_empty_object() {
        let path =
            std::env::temp_dir().join(format!("orca-ledger-empty-{}.json", std::process::id()));
        std::fs::remove_file(&path).ok();
        save_ledger_at(&path, &Ledger::new()).expect("save empty ledger");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        assert!(load_ledger_at(&path).is_empty());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn action_equality_distinguishes_mount_and_unmount() {
        assert_ne!(
            Action::Mount {
                target: "/mnt/a".into()
            },
            Action::Unmount {
                target: "/mnt/a".into()
            }
        );
        assert_eq!(
            Action::Mount {
                target: "/mnt/a".into()
            },
            Action::Mount {
                target: "/mnt/a".into()
            }
        );
    }

    fn with_db<F: FnOnce()>(name: &str, f: F) {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_fragment_db(&dir.path().join(name), f).expect("open temp db");
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ShareSeed {
        Live,
        RouteDisabled,
        ShareDisabled,
    }

    fn insert_share(id: &str, seed: ShareSeed) {
        let enabled = seed != ShareSeed::ShareDisabled;
        let route_enabled = seed != ShareSeed::RouteDisabled;
        let route = Route {
            path: Some("/export".to_owned()),
            enabled: route_enabled,
            ..Route::new("lan_v4", "nfs", "10.0.0.1", Some(2049))
        };
        let row = shares::EndpointRow {
            enabled,
            ..crate::test_storage::nfs_share_row(id, &format!("share-{id}"), vec![route])
        };
        shares::endpoint_db::insert(&row).expect("insert share");
    }

    fn insert_mount(id: &str, share_id: &str, host: &str, target: &str, enabled: bool) {
        let row = mounts::EndpointRow {
            guest: None,
            id: id.to_owned(),
            name: format!("m-{id}"),
            share_id: share_id.to_owned(),
            host: host.to_owned(),
            target: target.to_owned(),
            remount_policy: None,
            health: MountHealth::Ok,
            active_route: None,
            active_options: None,
            drift: mounts::OptionsDrift::InSync,
            multi_mounted: false,
            enabled,
        };
        mounts::endpoint_db::insert(&row).expect("insert mount");
    }

    #[test]
    fn desired_for_host_maps_enabled_placement_to_desired_mount() {
        with_db("desired_ok.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            let out = desired_for_host("h1").expect("desired ok");
            assert_eq!(out.len(), 1);
            let dm = &out[0];
            assert_eq!(dm.target, "/mnt/data");
            assert_eq!(dm.fstype, "nfs4");
            assert_eq!(dm.backend, "nfs");
            assert_eq!(dm.sources, vec!["10.0.0.1:/export".to_owned()]);
            assert_eq!(dm.options, "vers=4.2");
        });
    }

    #[test]
    fn desired_for_host_filters_other_host_and_disabled() {
        with_db("desired_filter.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "other", "/mnt/a", true);
            insert_mount("m-2", "sh-1", "h1", "/mnt/b", false);
            let out = desired_for_host("h1").expect("desired ok");
            assert!(out.is_empty(), "no enabled placement for h1");
        });
    }

    fn insert_guest_mount(id: &str, share_id: &str, host: &str, target: &str, guest: &str) {
        let row = mounts::EndpointRow {
            guest: Some(guest.to_owned()),
            id: id.to_owned(),
            name: format!("m-{id}"),
            share_id: share_id.to_owned(),
            host: host.to_owned(),
            target: target.to_owned(),
            remount_policy: None,
            health: MountHealth::Ok,
            active_route: None,
            active_options: None,
            drift: mounts::OptionsDrift::InSync,
            multi_mounted: false,
            enabled: true,
        };
        mounts::endpoint_db::insert(&row).expect("insert guest mount");
    }

    #[test]
    fn guest_placements_route_to_guest_desired_not_host_mounts() {
        with_db("desired_guest_split.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-host", "sh-1", "h1", "/mnt/data", true);
            insert_guest_mount("m-guest", "sh-1", "h1", "/mnt/data", "110");

            let host = desired_for_host("h1").expect("desired host");
            assert_eq!(host.len(), 1, "only the host mount");
            assert_eq!(host[0].target, "/mnt/data");

            let guest = desired_guest_mounts_for_host("h1").expect("desired guest");
            assert_eq!(guest.len(), 1, "only the guest mount");
            assert_eq!(guest[0].guest, "110");
            assert_eq!(guest[0].target, "/mnt/data");
            assert_eq!(guest[0].backend, "nfs");
            assert_eq!(guest[0].fstype, "nfs4");
            assert_eq!(guest[0].sources, vec!["10.0.0.1:/export".to_owned()]);

            insert_guest_mount("m-other", "sh-1", "other", "/mnt/data", "200");
            let guest2 = desired_guest_mounts_for_host("h1").expect("desired guest 2");
            assert_eq!(guest2.len(), 1, "other host's guest mount excluded");
        });
    }

    #[test]
    fn desired_for_host_skips_missing_share_ref() {
        with_db("desired_missing_share.db", || {
            insert_mount("m-1", "ghost", "h1", "/mnt/data", true);
            let out = desired_for_host("h1").expect("desired ok");
            assert!(out.is_empty(), "dangling share ref is skipped");
        });
    }

    #[test]
    fn desired_for_host_skips_when_all_routes_held() {
        with_db("desired_held.db", || {
            insert_share("sh-1", ShareSeed::RouteDisabled);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            let out = desired_for_host("h1").expect("desired ok");
            assert!(out.is_empty(), "all-held routes yield no desired sources");
        });
    }

    #[test]
    fn desired_for_host_skips_disabled_share() {
        with_db("desired_disabled_share.db", || {
            insert_share("sh-1", ShareSeed::ShareDisabled);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            let out = desired_for_host("h1").expect("desired ok");
            assert!(out.is_empty(), "disabled share is excluded from the map");
        });
    }

    #[test]
    fn remediation_policy_defaults_to_notify_on_fresh_db() {
        with_db("remediation.db", || {
            assert_eq!(remediation_policy(), RemediationPolicy::Notify);
        });
    }

    fn map1<V>(target: &str, v: V) -> HashMap<String, V> {
        let mut m = HashMap::new();
        m.insert(target.to_owned(), v);
        m
    }

    #[test]
    fn persist_mount_state_writes_observed_signals_to_matching_host_row() {
        with_db("persist_write.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            persist_mount_state(
                "h1",
                &MountObservations {
                    health: &map1("/mnt/data", MountHealth::Stale),
                    active_route: &map1("/mnt/data", "10.0.0.1:/e".to_owned()),
                    active_options: &map1("/mnt/data", "soft,vers=4.2".to_owned()),
                    drift: &map1("/mnt/data", true),
                    mount_count: &map1("/mnt/data", 2usize),
                    held: &HashSet::new(),
                },
            );
            let row = mounts::endpoint_db::get_by_id("m-1").unwrap().unwrap();
            assert_eq!(row.health, MountHealth::Stale);
            assert_eq!(row.active_route.as_deref(), Some("10.0.0.1:/e"));
            assert_eq!(row.active_options.as_deref(), Some("soft,vers=4.2"));
            assert!(row.drift.is_drifted());
            assert!(row.multi_mounted, "count > 1 sets multi_mounted");
        });
    }

    #[test]
    fn persist_mount_state_defaults_missing_target_to_health_missing() {
        with_db("persist_default.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            persist_mount_state(
                "h1",
                &MountObservations {
                    health: &HashMap::new(),
                    active_route: &HashMap::new(),
                    active_options: &HashMap::new(),
                    drift: &HashMap::new(),
                    mount_count: &HashMap::new(),
                    held: &HashSet::new(),
                },
            );
            let row = mounts::endpoint_db::get_by_id("m-1").unwrap().unwrap();
            assert_eq!(row.health, MountHealth::Missing);
            assert!(row.active_route.is_none());
            assert!(!row.drift.is_drifted());
            assert!(!row.multi_mounted);
        });
    }

    #[test]
    fn persist_mount_state_leaves_held_rows_untouched() {
        with_db("persist_held.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            persist_mount_state(
                "h1",
                &MountObservations {
                    health: &HashMap::new(),
                    active_route: &HashMap::new(),
                    active_options: &HashMap::new(),
                    drift: &HashMap::new(),
                    mount_count: &HashMap::new(),
                    held: &set(&["/mnt/data"]),
                },
            );
            let row = mounts::endpoint_db::get_by_id("m-1").unwrap().unwrap();
            assert_eq!(
                row.health,
                MountHealth::Ok,
                "a held target is never marked missing"
            );
        });
    }

    #[test]
    fn persist_mount_state_skips_rows_for_other_hosts() {
        with_db("persist_other_host.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            persist_mount_state(
                "other-host",
                &MountObservations {
                    health: &map1("/mnt/data", MountHealth::Stale),
                    active_route: &map1("/mnt/data", "10.0.0.1:/e".to_owned()),
                    active_options: &map1("/mnt/data", "soft".to_owned()),
                    drift: &map1("/mnt/data", true),
                    mount_count: &map1("/mnt/data", 2usize),
                    held: &HashSet::new(),
                },
            );
            let row = mounts::endpoint_db::get_by_id("m-1").unwrap().unwrap();
            assert_eq!(row.health, MountHealth::Ok);
            assert!(row.active_route.is_none());
            assert!(!row.drift.is_drifted());
        });
    }

    #[test]
    fn raise_notification_persists_a_row_readable_by_key() {
        with_db("raise_notify.db", || {
            raise_notification(
                "remediation:converge:test-key".to_owned(),
                Severity::Info,
                false,
                "Test title".to_owned(),
                "Test body".to_owned(),
            );
            let got = notifications::dismissable::get("remediation:converge:test-key")
                .unwrap()
                .expect("notification raised");
            assert_eq!(got.title, "Test title");
            assert_eq!(got.body.as_deref(), Some("Test body"));
            assert_eq!(got.source, NOTIFY_SOURCE);
        });
    }

    #[test]
    fn raise_notification_same_key_is_idempotent_single_row() {
        with_db("raise_notify_idem.db", || {
            for _ in 0..3 {
                raise_notification(
                    "remediation:converge:dup".to_owned(),
                    Severity::Warn,
                    true,
                    "Dup".to_owned(),
                    "again".to_owned(),
                );
            }
            let all =
                notifications::dismissable::list(notifications::dismissable::ListFilter::default())
                    .unwrap();
            let matching = all
                .iter()
                .filter(|n| n.key == "remediation:converge:dup")
                .count();
            assert_eq!(matching, 1, "re-raising one key upserts a single row");
        });
    }

    #[tokio::test]
    async fn resolve_secret_file_none_when_no_credential() {
        assert!(resolve_secret_file(&d("/mnt/data")).await.is_none());
    }

    #[tokio::test]
    async fn resolve_secret_file_none_when_credential_empty_string() {
        let dm = DesiredMount {
            credential: Some(String::new()),
            ..d("/mnt/data")
        };
        assert!(resolve_secret_file(&dm).await.is_none());
    }

    #[tokio::test]
    async fn resolve_secret_file_none_when_backend_unregistered_fails_closed() {
        let dm = DesiredMount {
            backend: "definitely-not-a-registered-backend".to_owned(),
            credential: Some("cred-ref".to_owned()),
            ..d("/mnt/data")
        };
        assert!(resolve_secret_file(&dm).await.is_none());
    }

    struct SecretFileBackend {
        name: String,
        render_secret: Option<(String, String)>,
    }

    #[derive::orca_async]
    impl plugin_toolkit::storage::StorageBackend for SecretFileBackend {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> plugin_toolkit::storage::StorageKind {
            plugin_toolkit::storage::StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<plugin_toolkit::storage::StorageCapability> {
            vec![plugin_toolkit::storage::StorageCapability::Mount]
        }
        fn endpoint(&self) -> String {
            format!("fake://{}", self.name)
        }
        async fn validate_spec(
            &self,
            spec: &plugin_toolkit::storage::MountSpec,
        ) -> Result<plugin_toolkit::storage::NormalizedSpec, plugin_toolkit::storage::StorageError>
        {
            let Some((path, contents)) = &self.render_secret else {
                return Err(plugin_toolkit::storage::StorageError::Other(
                    "secret render failed".into(),
                ));
            };
            Ok(plugin_toolkit::storage::NormalizedSpec {
                backend: spec.backend.clone(),
                target: spec.target.clone(),
                fstype: spec.fstype.clone(),
                source: spec.source.clone(),
                failover_sources: spec.failover_sources.clone(),
                options: plugin_toolkit::storage::OptionSet::Raw {
                    options: spec.options.clone(),
                },
                credential: spec.credential.clone(),
                secret_file: Some(plugin_toolkit::storage::SecretFile {
                    path: path.clone(),
                    contents: contents.clone(),
                }),
                remount_policy: spec.remount_policy,
                enabled: spec.enabled,
            })
        }
    }

    struct RecordingGuestApplier {
        name: String,
        applied: Arc<Mutex<Vec<(String, String)>>>,
    }

    type RemoveLog = Arc<Mutex<Vec<(String, String, Option<String>)>>>;

    struct RemovingGuestApplier {
        name: String,
        removed: RemoveLog,
        fail_remove: Arc<std::sync::atomic::AtomicBool>,
    }

    #[derive::orca_async]
    impl plugin_toolkit::storage::GuestMountApplier for RemovingGuestApplier {
        fn name(&self) -> &str {
            &self.name
        }
        async fn apply(
            &self,
            _spec: &plugin_toolkit::storage::GuestMountSpec,
        ) -> Result<(), plugin_toolkit::storage::StorageError> {
            Ok(())
        }
        async fn remove(
            &self,
            guest: &str,
            target: &str,
            source: Option<&str>,
        ) -> Result<(), plugin_toolkit::storage::StorageError> {
            self.removed.lock().expect("removed log poisoned").push((
                guest.to_owned(),
                target.to_owned(),
                source.map(str::to_owned),
            ));
            if self.fail_remove.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(plugin_toolkit::storage::StorageError::Other(
                    "guest offline".into(),
                ));
            }
            Ok(())
        }
    }

    struct GuestRemoveHarness {
        name: String,
        removed: RemoveLog,
        fail_remove: Arc<std::sync::atomic::AtomicBool>,
        _applier: crate::test_storage::RegisteredGuestApplier,
        _dir: tempfile::TempDir,
        ledger: PathBuf,
    }

    async fn guest_remove_harness(name: &str) -> GuestRemoveHarness {
        let removed: RemoveLog = Arc::default();
        let fail_remove = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let applier =
            crate::test_storage::RegisteredGuestApplier::new(Arc::new(RemovingGuestApplier {
                name: name.to_owned(),
                removed: Arc::clone(&removed),
                fail_remove: Arc::clone(&fail_remove),
            }));
        let dir = tempfile::tempdir().expect("tempdir");
        db::set_thread_db_path(Some(&dir.path().join("guest_remove.db").to_string_lossy()));
        let conn = db::open_default().expect("open temp db");
        db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
        drop(conn);
        insert_share("sh-1", ShareSeed::Live);
        insert_guest_mount("m-guest", "sh-1", "h1", "/mnt/backups", "110");
        let ledger = dir.path().join("managed_guest_mounts.json");
        reconcile_guest_mounts_at("h1", Some(&ledger)).await;
        assert_eq!(load_guest_ledger_at(&ledger).len(), 1);
        assert!(removed.lock().unwrap().is_empty());
        GuestRemoveHarness {
            name: name.to_owned(),
            removed,
            fail_remove,
            _applier: applier,
            _dir: dir,
            ledger,
        }
    }

    impl Drop for GuestRemoveHarness {
        fn drop(&mut self) {
            db::set_thread_db_path(None);
        }
    }

    fn removed_backups() -> (String, String, Option<String>) {
        ("110".to_owned(), "/mnt/backups".to_owned(), None)
    }

    fn guest_row() -> mounts::EndpointRow {
        mounts::endpoint_db::list()
            .unwrap()
            .into_iter()
            .find(|m| m.id == "m-guest")
            .unwrap()
    }

    fn insert_bind_share(id: &str, path: &str) {
        let row = shares::EndpointRow {
            id: id.to_owned(),
            name: format!("share-{id}"),
            backend: "bind".into(),
            fstype: "none".into(),
            options: String::new(),
            credential: None,
            replication: None,
            sync_targets: "[]".to_owned(),
            fleet_export: false,
            routes: plugin_toolkit::route::Routes::from(vec![Route::new(
                "local", "bind", path, None,
            )]),
            enabled: true,
        };
        shares::endpoint_db::insert(&row).expect("insert bind share");
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn disabled_share_removes_guest_placement() {
        let h = guest_remove_harness("guest-remove-share-off").await;
        let mut share = shares::endpoint_db::list()
            .unwrap()
            .into_iter()
            .find(|s| s.id == "sh-1")
            .unwrap();
        share.enabled = false;
        shares::endpoint_db::update(&share).unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(*h.removed.lock().unwrap(), vec![removed_backups()]);
        assert!(load_guest_ledger_at(&h.ledger).is_empty());
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn remove_only_reaches_the_owning_applier() {
        let h = guest_remove_harness("guest-remove-owner").await;
        let other_log: RemoveLog = Arc::default();
        let _bystander =
            crate::test_storage::RegisteredGuestApplier::new(Arc::new(RemovingGuestApplier {
                name: "guest-remove-bystander".to_owned(),
                removed: Arc::clone(&other_log),
                fail_remove: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            }));
        mounts::endpoint_db::remove("m-guest").unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(*h.removed.lock().unwrap(), vec![removed_backups()]);
        assert!(other_log.lock().unwrap().is_empty());
        assert!(load_guest_ledger_at(&h.ledger).is_empty());
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn unregistered_owner_keeps_entry() {
        let h = guest_remove_harness("guest-remove-gone-owner").await;
        let ledger = load_guest_ledger_at(&h.ledger);
        let mut orphaned = ledger[0].clone();
        orphaned.applier = "uninstalled-plugin".into();
        save_guest_ledger_at(&h.ledger, &[orphaned.clone()]).unwrap();
        mounts::endpoint_db::remove("m-guest").unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert!(h.removed.lock().unwrap().is_empty());
        assert_eq!(load_guest_ledger_at(&h.ledger), vec![orphaned]);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn no_appliers_registered_leaves_ledger_intact() {
        let h = guest_remove_harness("guest-remove-none").await;
        plugin_toolkit::storage::deregister_guest_applier(&h.name);
        mounts::endpoint_db::remove("m-guest").unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(load_guest_ledger_at(&h.ledger).len(), 1);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn moved_placement_is_removed_here() {
        let h = guest_remove_harness("guest-remove-moved").await;
        let mut row = guest_row();
        row.host = "h2".into();
        mounts::endpoint_db::update(&row).unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(*h.removed.lock().unwrap(), vec![removed_backups()]);
        assert!(load_guest_ledger_at(&h.ledger).is_empty());
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn readd_with_new_bind_source_updates_entry() {
        let h = guest_remove_harness("guest-remove-resource").await;
        insert_bind_share("sh-a", "/srv/a");
        insert_bind_share("sh-b", "/srv/b");
        let mut row = guest_row();
        row.share_id = "sh-a".into();
        mounts::endpoint_db::update(&row).unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        let l = load_guest_ledger_at(&h.ledger);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].source.as_deref(), Some("/srv/a"));
        row.share_id = "sh-b".into();
        mounts::endpoint_db::update(&row).unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        let l = load_guest_ledger_at(&h.ledger);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].source.as_deref(), Some("/srv/b"));
        assert_eq!(l[0].applier, h.name);
    }

    #[test]
    fn corrupt_guest_ledger_is_moved_aside() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("managed_guest_mounts.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert!(load_guest_ledger_at(&path).is_empty());
        assert!(!path.exists());
        std::fs::write(&path, b"{also bad").unwrap();
        assert!(load_guest_ledger_at(&path).is_empty());
        let mut aside: Vec<Vec<u8>> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("managed_guest_mounts.json.corrupt.")
            })
            .map(|p| std::fs::read(p).unwrap())
            .collect();
        aside.sort();
        assert_eq!(aside, vec![b"{also bad".to_vec(), b"{not json".to_vec()]);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn disabled_guest_placement_is_removed_with_source() {
        let h = guest_remove_harness("guest-remove-disabled").await;
        let mut row = guest_row();
        row.enabled = false;
        mounts::endpoint_db::update(&row).unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(*h.removed.lock().unwrap(), vec![removed_backups()]);
        assert!(load_guest_ledger_at(&h.ledger).is_empty());
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(h.removed.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn deleted_guest_placement_is_removed() {
        let h = guest_remove_harness("guest-remove-deleted").await;
        mounts::endpoint_db::remove("m-guest").unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(*h.removed.lock().unwrap(), vec![removed_backups()]);
        assert!(load_guest_ledger_at(&h.ledger).is_empty());
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn failed_guest_remove_is_retried_until_ok() {
        let h = guest_remove_harness("guest-remove-retry").await;
        h.fail_remove
            .store(true, std::sync::atomic::Ordering::SeqCst);
        mounts::endpoint_db::remove("m-guest").unwrap();
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(load_guest_ledger_at(&h.ledger).len(), 1, "kept for retry");
        h.fail_remove
            .store(false, std::sync::atomic::Ordering::SeqCst);
        reconcile_guest_mounts_at("h1", Some(&h.ledger)).await;
        assert_eq!(h.removed.lock().unwrap().len(), 2);
        assert!(load_guest_ledger_at(&h.ledger).is_empty());
    }

    #[derive::orca_async]
    impl plugin_toolkit::storage::GuestMountApplier for RecordingGuestApplier {
        fn name(&self) -> &str {
            &self.name
        }
        async fn apply(
            &self,
            spec: &plugin_toolkit::storage::GuestMountSpec,
        ) -> Result<(), plugin_toolkit::storage::StorageError> {
            self.applied
                .lock()
                .expect("applied log poisoned")
                .push((spec.guest.clone(), spec.target.clone()));
            Ok(())
        }
        async fn remove(
            &self,
            _guest: &str,
            _target: &str,
            _source: Option<&str>,
        ) -> Result<(), plugin_toolkit::storage::StorageError> {
            Ok(())
        }
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn reconcile_guest_mounts_routes_guest_placement_to_applier() {
        let applied = Arc::new(Mutex::new(Vec::new()));
        let name = "proxmox-guest-fake";
        let _applier =
            crate::test_storage::RegisteredGuestApplier::new(Arc::new(RecordingGuestApplier {
                name: name.to_owned(),
                applied: Arc::clone(&applied),
            }));
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("reconcile_guest.db");
        db::set_thread_db_path(Some(&path.to_string_lossy()));
        {
            let conn = db::open_default().expect("open temp db");
            db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
            drop(conn);
            insert_share("sh-1", ShareSeed::Live);
            insert_guest_mount("m-guest", "sh-1", "h1", "/mnt/backups", "110");
            insert_mount("m-host", "sh-1", "h1", "/mnt/data", true);
        }
        reconcile_guest_mounts_at("h1", None).await;
        db::set_thread_db_path(None);

        let log = applied.lock().expect("applied log poisoned").clone();
        assert_eq!(log, vec![("110".to_owned(), "/mnt/backups".to_owned())]);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn resolve_secret_file_threads_rendered_secret_from_backend() {
        let name = "smb-secret-fake";
        let _reg = crate::test_storage::Registered::new(Arc::new(SecretFileBackend {
            name: name.to_owned(),
            render_secret: Some((
                "/run/orca/secret-files/mnt-data".to_owned(),
                "username=alice\npassword=hunter2".to_owned(),
            )),
        }));
        let dm = DesiredMount {
            backend: name.to_owned(),
            credential: Some("secret.cred-ref".to_owned()),
            ..d("/mnt/data")
        };
        let got = resolve_secret_file(&dm).await;
        let sf = got.expect("registered backend renders the secret-file");
        assert_eq!(sf.path, "/run/orca/secret-files/mnt-data");
        assert_eq!(sf.contents, "username=alice\npassword=hunter2");
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn resolve_secret_file_none_when_backend_validate_errs_fails_closed() {
        let name = "smb-erroring-fake";
        let _reg = crate::test_storage::Registered::new(Arc::new(SecretFileBackend {
            name: name.to_owned(),
            render_secret: None,
        }));
        let dm = DesiredMount {
            backend: name.to_owned(),
            credential: Some("secret.cred-ref".to_owned()),
            ..d("/mnt/data")
        };
        let got = resolve_secret_file(&dm).await;
        assert!(
            got.is_none(),
            "a validate_spec error must fail closed to None"
        );
    }

    fn sf(path: &str, contents: &str) -> crate::mount_exec::SecretFile {
        crate::mount_exec::SecretFile {
            path: path.into(),
            contents: contents.into(),
        }
    }

    #[test]
    fn inline_credential_secret_file_is_written_on_first_converge() {
        let a = sf(
            "/run/orca/secret-files/mnt-data",
            "username=u\npassword=p\n",
        );
        let writes =
            secret_file_sync(&[&a], std::slice::from_ref(&a.path), &HashMap::new()).expect("write");
        assert_eq!(writes, vec![a]);
    }

    #[test]
    fn rotated_secret_is_rewritten_and_unchanged_is_skipped() {
        let old = sf("/run/orca/secret-files/mnt-data", "password=old\n");
        let written: HashMap<String, String> = [(
            old.path.clone(),
            utils::hash::sha256_hex(old.contents.as_bytes()),
        )]
        .into();
        assert!(secret_file_sync(&[&old], std::slice::from_ref(&old.path), &written).is_none());
        let new = sf("/run/orca/secret-files/mnt-data", "password=new\n");
        assert_eq!(
            secret_file_sync(&[&new], std::slice::from_ref(&new.path), &written),
            Some(vec![new])
        );
    }

    #[test]
    fn file_form_credential_writes_nothing_but_reaps_a_dropped_file() {
        assert!(secret_file_sync(&[], &[], &HashMap::new()).is_none());
        let written: HashMap<String, String> =
            [("/run/orca/secret-files/mnt-data".to_owned(), "h".to_owned())].into();
        assert_eq!(secret_file_sync(&[], &[], &written), Some(vec![]));
    }

    #[test]
    fn unresolved_credentialed_mount_keeps_its_secret_file() {
        let dm = DesiredMount {
            credential: Some("secret.cred-ref".to_owned()),
            ..d("/mnt/data")
        };
        let keep = secret_file_keep(&[dm, d("/mnt/public")], &HashMap::new());
        let path = plugin_toolkit::storage::secret_file_path("/mnt/data");
        assert_eq!(keep, vec![path.clone()]);
        let written: HashMap<String, String> = [(path, "h".to_owned())].into();
        assert!(secret_file_sync(&[], &keep, &written).is_none());
    }

    #[test]
    fn secret_files_op_round_trips() {
        let op = PrivilegedOp::SecretFiles {
            files: vec![sf("/run/orca/secret-files/x", "c")],
            keep_secret_files: vec!["/run/orca/secret-files/x".into()],
        };
        let back: PrivilegedOp =
            serde_json::from_str(&serde_json::to_string(&op).unwrap()).unwrap();
        assert_eq!(back, op);
    }

    #[test]
    fn failed_first_source_is_passed_over_for_the_next() {
        let dm = DesiredMount {
            sources: vec!["a:/x".into(), "b:/x".into()],
            ..d("/mnt/data")
        };
        let mut c = HashMap::new();
        record_mount_outcomes(&mut c, &[("/mnt/data".into(), "a:/x".into())], &[], 0);
        let skip = backed_off_sources(&c, &dm);
        let order: Vec<_> = candidate_order(&dm.sources, &skip)
            .into_iter()
            .map(|(i, s)| (i, s.as_str()))
            .collect();
        assert_eq!(order, vec![(1, "b:/x"), (0, "a:/x")]);
        let live = |s: &str| s == "a:/x" || s == "b:/x";
        let elected = order.iter().find(|(_, s)| live(s)).copied();
        assert_eq!(elected, Some((1, "b:/x")));
    }

    #[test]
    fn failed_source_is_retried_after_backoff_or_success() {
        let dm = DesiredMount {
            sources: vec!["a:/x".into(), "b:/x".into()],
            ..d("/mnt/data")
        };
        let mut c = HashMap::new();
        record_mount_outcomes(&mut c, &[("/mnt/data".into(), "a:/x".into())], &[], 0);
        for _ in 0..MOUNTFAIL_BACKOFF_TICKS - 1 {
            tick_mountfail_backoff(&mut c, std::slice::from_ref(&dm), &HashSet::new());
            assert!(!backed_off_sources(&c, &dm).is_empty());
        }
        tick_mountfail_backoff(&mut c, std::slice::from_ref(&dm), &HashSet::new());
        assert!(backed_off_sources(&c, &dm).is_empty());
        assert_eq!(candidate_order(&dm.sources, &HashSet::new())[0].1, "a:/x");

        record_mount_outcomes(&mut c, &[("/mnt/data".into(), "a:/x".into())], &[], 0);
        record_mount_outcomes(
            &mut c,
            &[("/mnt/data".into(), "a:/x".into())],
            &["/mnt/data".into()],
            0,
        );
        assert!(backed_off_sources(&c, &dm).is_empty());
        assert!(keep_stale_counter_key("mountfail:/mnt/data|a:/x", &[]));
    }

    fn stuck(pid: u32) -> Vec<mount_guard::StuckChild> {
        vec![mount_guard::StuckChild {
            pid,
            state: Some('D'),
        }]
    }

    fn holds_with(wedged: &[&str], foreign: &[&str]) -> Holds {
        Holds {
            guard: GuardView {
                wedged: wedged.iter().map(|t| ((*t).to_owned(), stuck(9))).collect(),
                ..GuardView::default()
            },
            foreign: foreign
                .iter()
                .map(|t| {
                    (
                        (*t).to_owned(),
                        vec![OtherManager::Fstab {
                            file: "/etc/fstab".to_owned(),
                        }],
                    )
                })
                .collect(),
            platform: HostPlatform::Linux,
            unreadable_table: None,
            untrusted_root: None,
            outside_roots: BTreeMap::new(),
            unowned_s3: BTreeMap::new(),
        }
    }

    #[test]
    fn targets_outside_the_mount_roots_are_held_with_a_remedy() {
        let roots = vec![PathBuf::from("/mnt/orca")];
        let outside = outside_roots(&[d("/mnt/orca/media"), d("/mnt/legacy")], &Ok(roots));
        assert_eq!(outside.keys().collect::<Vec<_>>(), ["/mnt/legacy"]);
        let all = outside_roots(&[d("/mnt/orca/media")], &Err("bad file".to_owned()));
        assert_eq!(all["/mnt/orca/media"], "bad file");
        let mut holds = holds_with(&[], &[]);
        holds.outside_roots = outside;
        assert!(holds.holds("/mnt/legacy") && !holds.holds("/mnt/orca/media"));
        let targets: HashSet<String> = ["/mnt/legacy".to_owned()].into();
        let problems = hold_problems(&holds, &targets);
        assert!(raised(&problems).contains(&(
            outside_roots_key("/mnt/legacy").as_str(),
            "storage.mount.outside_roots"
        )));
        let body = remedy_body(
            problems
                .iter()
                .find(|p| p.key == outside_roots_key("/mnt/legacy"))
                .and_then(|p| p.remedy.as_ref())
                .unwrap(),
        );
        assert!(body.contains(crate::mount_exec::MOUNT_ROOTS_FILE), "{body}");
    }

    #[test]
    fn an_untrusted_mount_root_pauses_every_target_with_a_remedy() {
        let mut holds = holds_with(&[], &[]);
        holds.untrusted_root = Some("refused mount root /mnt/orca".to_owned());
        assert!(holds.paused() && holds.holds("/mnt/orca/a"));
        let targets: HashSet<String> = ["/mnt/orca/a".to_owned()].into();
        let problems = hold_problems(&holds, &targets);
        assert!(raised(&problems).contains(&(MOUNT_ROOT_KEY, "storage.mount.root_untrusted")));
        holds.untrusted_root = None;
        assert!(
            hold_problems(&holds, &targets)
                .iter()
                .any(|p| p.key == MOUNT_ROOT_KEY && p.remedy.is_none())
        );
    }

    #[test]
    fn s3_mounts_without_a_service_owner_are_held_with_a_remedy() {
        let mut bucket = d("/mnt/orca/bucket");
        bucket.fstype = "s3".to_owned();
        let desired = [bucket, d("/mnt/orca/share")];
        let owner = ServiceOwner { uid: 1, gid: 1 };
        assert!(unowned_s3(&desired, &Ok(Some(owner))).is_empty());
        let unowned = unowned_s3(&desired, &Ok(None));
        assert_eq!(unowned.keys().collect::<Vec<_>>(), ["/mnt/orca/bucket"]);
        let mut holds = holds_with(&[], &[]);
        holds.unowned_s3 = unowned;
        assert!(holds.holds("/mnt/orca/bucket") && !holds.holds("/mnt/orca/share"));
        let targets: HashSet<String> = ["/mnt/orca/bucket".to_owned()].into();
        let problems = hold_problems(&holds, &targets);
        assert!(raised(&problems).contains(&(
            unowned_s3_key("/mnt/orca/bucket").as_str(),
            "storage.mount.s3_owner_missing"
        )));
    }

    #[test]
    fn a_stranger_attempt_holds_its_target_with_a_remedy() {
        let mut holds = holds_with(&[], &[]);
        holds
            .guard
            .strangers
            .insert("/mnt/orca/a".to_owned(), vec![42]);
        assert!(holds.holds("/mnt/orca/a/"));
        let targets: HashSet<String> = ["/mnt/orca/a".to_owned()].into();
        assert!(raised(&hold_problems(&holds, &targets)).contains(&(
            stranger_key("/mnt/orca/a").as_str(),
            "storage.mount.stranger"
        )));
    }

    #[test]
    fn an_unreadable_mount_table_holds_every_target_with_a_remedy() {
        let targets: HashSet<String> = ["/Volumes/data"].map(str::to_owned).into();
        let mut holds = holds_with(&[], &[]);
        assert!(!holds.paused());
        holds.unreadable_table = Some(plugin_toolkit::storage::NO_MOUNT_TABLE_PROVIDER.to_owned());
        assert!(holds.paused() && holds.holds("/Volumes/data"));
        let problems = hold_problems(&holds, &targets);
        assert!(raised(&problems).contains(&(MOUNT_TABLE_KEY, "storage.mount.table_unreadable")));
        let remedy = problems
            .iter()
            .find(|p| p.key == MOUNT_TABLE_KEY)
            .and_then(|p| p.remedy.as_ref())
            .unwrap();
        assert!(remedy_body(remedy).contains("walrus"));
        holds.unreadable_table = None;
        assert!(
            hold_problems(&holds, &targets)
                .iter()
                .any(|p| p.key == MOUNT_TABLE_KEY && p.remedy.is_none())
        );
    }

    fn raised(problems: &[HoldProblem]) -> Vec<(&str, &str)> {
        problems
            .iter()
            .filter_map(|p| p.remedy.as_ref().map(|r| (p.key.as_str(), r.id.as_str())))
            .collect()
    }

    #[test]
    fn wedged_and_foreign_targets_raise_problems_and_are_held() {
        let targets: HashSet<String> = ["/mnt/backups", "/mnt/data", "/mnt/media"]
            .map(str::to_owned)
            .into();
        let holds = holds_with(&["/mnt/backups"], &["/mnt/data"]);
        let problems = hold_problems(&holds, &targets);
        assert_eq!(
            raised(&problems),
            [
                (
                    "remediation:converge:wedged:/mnt/backups",
                    "storage.mount.wedged"
                ),
                (
                    "remediation:converge:other-manager:/mnt/data",
                    "storage.mount.other_manager"
                ),
            ]
        );
        assert!(
            problems
                .iter()
                .any(|p| p.key == PAUSED_KEY && p.remedy.is_none())
        );
        assert!(holds.holds("/mnt/backups"));
        assert!(holds.holds("/mnt/data"));
        assert!(!holds.holds("/mnt/media"));
        let body = remedy_body(problems.iter().find_map(|p| p.remedy.as_ref()).unwrap());
        assert!(body.contains("Manual steps required"), "{body}");
        assert!(
            body.contains("umount --no-canonicalize -i -l -- /mnt/backups"),
            "{body}"
        );
    }

    #[test]
    fn ceiling_raises_the_paused_problem_and_holds_everything() {
        let targets: HashSet<String> = ["/mnt/media".to_owned()].into();
        let holds = holds_with(&["/mnt/a", "/mnt/b", "/mnt/c"], &[]);
        let problems = hold_problems(&holds, &targets);
        assert_eq!(
            raised(&problems),
            [(PAUSED_KEY, "storage.mount.converge_paused")]
        );
        assert!(holds.holds("/mnt/media"));
    }

    #[test]
    fn fstab_managed_target_is_refused() {
        let sources = mount_managers::ManagerSources {
            fstab: "//10.0.0.10/backups /mnt/backups cifs defaults 0 0\n".to_owned(),
            ..mount_managers::ManagerSources::default()
        };
        let foreign = foreign_targets(&[d("/mnt/backups"), d("/mnt/data")], &sources);
        assert_eq!(foreign.keys().collect::<Vec<_>>(), ["/mnt/backups"]);
    }

    #[test]
    fn mount_backoff_grows_exponentially_with_capped_jitter() {
        let dm = DesiredMount {
            sources: vec!["a:/x".into()],
            ..d("/mnt/data")
        };
        let mut c = HashMap::new();
        let mut holds = Vec::new();
        for _ in 0..8 {
            record_mount_outcomes(&mut c, &[("/mnt/data".into(), "a:/x".into())], &[], 0);
            holds.push(c[&mountfail_key("/mnt/data", "a:/x")]);
        }
        assert_eq!(holds, [5, 10, 20, 40, 60, 60, 60, 60]);
        assert_eq!(backoff_ticks(1, 1), 6);
        assert!((0..1000).all(|j| (60..=75).contains(&backoff_ticks(9, j))));
        for _ in 0..59 {
            tick_mountfail_backoff(&mut c, std::slice::from_ref(&dm), &HashSet::new());
        }
        assert!(!backed_off_sources(&c, &dm).is_empty());
        tick_mountfail_backoff(&mut c, std::slice::from_ref(&dm), &HashSet::new());
        assert!(backed_off_sources(&c, &dm).is_empty());
        record_mount_outcomes(&mut c, &[("/mnt/data".into(), "a:/x".into())], &[], 0);
        assert_eq!(c[&mountfail_key("/mnt/data", "a:/x")], 60);
        record_mount_outcomes(
            &mut c,
            &[("/mnt/data".into(), "a:/x".into())],
            &["/mnt/data".into()],
            0,
        );
        assert!(c.is_empty());
    }

    #[test]
    fn target_holds_while_every_source_backs_off() {
        let dm = DesiredMount {
            sources: vec!["a:/x".into(), "b:/x".into()],
            ..d("/mnt/data")
        };
        let mut c = HashMap::new();
        record_mount_outcomes(&mut c, &[("/mnt/data".into(), "a:/x".into())], &[], 0);
        let elections = |c: &HashMap<String, u32>| Elections {
            by_target: HashMap::new(),
            backed_off: HashMap::from([("/mnt/data".to_owned(), backed_off_sources(c, &dm))]),
            timeout: Duration::from_secs(1),
        };
        assert!(!elections(&c).all_backed_off(&dm));
        record_mount_outcomes(&mut c, &[("/mnt/data".into(), "b:/x".into())], &[], 0);
        assert!(elections(&c).all_backed_off(&dm));
    }

    #[test]
    fn held_target_keeps_its_backoff_without_ticking_it_down() {
        let dm = DesiredMount {
            sources: vec!["a:/x".into()],
            ..d("/mnt/data")
        };
        let mut c = HashMap::new();
        record_mount_outcomes(&mut c, &[("/mnt/data".into(), "a:/x".into())], &[], 0);
        let before = c.clone();
        for _ in 0..MOUNTFAIL_BACKOFF_TICKS * 2 {
            tick_mountfail_backoff(&mut c, &[], &set(&["/mnt/data"]));
        }
        assert_eq!(c, before);
        tick_mountfail_backoff(&mut c, std::slice::from_ref(&dm), &HashSet::new());
        assert_eq!(
            c[&mountfail_key("/mnt/data", "a:/x")],
            MOUNTFAIL_BACKOFF_TICKS - 1
        );
    }

    #[test]
    fn deferred_mounts_earn_no_backoff() {
        let attempted = vec![
            ("/mnt/a".to_owned(), "a:/x".to_owned()),
            ("/mnt/b".to_owned(), "b:/x".to_owned()),
        ];
        assert_eq!(
            earned_attempts(attempted, &["/mnt/b".to_owned()]),
            [("/mnt/a".to_owned(), "a:/x".to_owned())]
        );
    }

    #[test]
    fn backend_sweep_skips_targets_the_guard_holds() {
        let desired = [d("/mnt/backups"), d("/mnt/media")];
        let guard = holds_with(&["/mnt/backups"], &[]).guard;
        let swept: Vec<&str> = sweepable(&desired, &guard)
            .iter()
            .map(|d| d.target.as_str())
            .collect();
        assert_eq!(swept, ["/mnt/media"]);
        let paused = holds_with(&["/mnt/a", "/mnt/b", "/mnt/c"], &[]).guard;
        assert!(sweepable(&desired, &paused).is_empty());
    }

    #[test]
    fn only_raised_hold_notifications_are_resolved() {
        let targets = set(&["/mnt/backups", "/mnt/media"]);
        let problems = hold_problems(&holds_with(&["/mnt/backups"], &[]), &targets);
        let raised = set(&[
            "remediation:converge:wedged:/mnt/backups",
            "remediation:converge:other-manager:/mnt/media",
        ]);
        assert_eq!(
            cleared(&problems, &raised),
            ["remediation:converge:other-manager:/mnt/media"]
        );
        assert!(cleared(&problems, &HashSet::new()).is_empty());
    }

    #[test]
    fn mountfail_backoff_is_dropped_for_a_removed_target() {
        let mut c = HashMap::new();
        record_mount_outcomes(&mut c, &[("/mnt/gone".into(), "a:/x".into())], &[], 0);
        tick_mountfail_backoff(&mut c, &[], &HashSet::new());
        assert!(c.is_empty());
    }

    #[tokio::test]
    async fn replication_health_by_target_empty_when_no_ref_declared() {
        let out = replication_health_by_target(&[d("/mnt/a"), d("/mnt/b")]).await;
        assert!(out.is_empty());
    }

    fn block_on<F: Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("current-thread runtime")
            .block_on(fut)
    }

    #[test]
    fn replication_health_dangling_ref_resolves_to_none() {
        with_db("repl_dangling.db", || {
            let desired = [d_repl("/mnt/data", RemountPolicy::default())];
            let out = block_on(replication_health_by_target(&desired));
            assert_eq!(
                out.get("/mnt/data"),
                Some(&None),
                "dangling ref present in map as unknown"
            );
        });
    }

    #[test]
    fn replication_health_present_relationship_unknown_without_provider() {
        with_db("repl_present.db", || {
            let rel = replication::EndpointRow {
                id: "rep-0000".to_owned(),
                name: "media-replica".to_owned(),
                provider: "syncthing".to_owned(),
                folder: "folder-1".to_owned(),
                mode: None,
                source: None,
                members: None,
                routes: plugin_toolkit::route::Routes::from(vec![Route::new(
                    "lan_v4",
                    "nfs",
                    "10.0.0.1",
                    Some(2049),
                )]),
                enabled: true,
            };
            replication::endpoint_db::insert(&rel).expect("insert relationship");

            let desired = [
                d_repl("/mnt/data", RemountPolicy::default()),
                d_repl("/mnt/media", RemountPolicy::default()),
            ];
            let out = block_on(replication_health_by_target(&desired));
            assert_eq!(out.get("/mnt/data"), Some(&None));
            assert_eq!(out.get("/mnt/media"), Some(&None));
        });
    }

    #[tokio::test]
    async fn elect_empty_sources_is_empty_election() {
        let out = elect(
            &[],
            &HashSet::new(),
            "nfs4",
            SourceProbe::Tcp,
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(out, Election::Empty);
    }

    #[tokio::test]
    async fn probe_live_nfs_source_without_host_is_down() {
        assert!(
            !probe_live(
                "noscheme",
                "nfs4",
                SourceProbe::Nfs,
                Duration::from_millis(1)
            )
            .await
        );
    }

    #[tokio::test]
    async fn probe_live_auto_resolves_to_nfs_for_nfs_fstype() {
        assert!(
            !probe_live(
                "noscheme",
                "nfs4",
                SourceProbe::Auto,
                Duration::from_millis(1)
            )
            .await
        );
    }

    #[tokio::test]
    async fn elect_all_nfs_hostless_sources_yields_empty() {
        let sources = vec!["noscheme".to_owned(), "alsonoscheme".to_owned()];
        let out = elect(
            &sources,
            &HashSet::new(),
            "nfs4",
            SourceProbe::Nfs,
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(out, Election::Empty);
    }

    #[test]
    fn mount_req_maps_target_fstype_options_and_no_secret() {
        let req = mount_req(&d("/mnt/x"), "10.0.0.1:/e", None);
        assert_eq!(req.source, "10.0.0.1:/e");
        assert_eq!(req.target, "/mnt/x");
        assert_eq!(req.fstype, "nfs4");
        assert_eq!(req.options, "vers=4.2,soft");
        assert!(req.secret_file.is_none());
    }

    #[test]
    fn remediation_policy_reads_stored_auto_fix_value() {
        with_db("remediation_stored.db", || {
            let conn = db::open_default().unwrap();
            db::settings::set(&conn, remediation::POLICY_KEY, "auto_fix").unwrap();
            drop(conn);
            assert_eq!(remediation_policy(), RemediationPolicy::AutoFix);
        });
    }

    #[test]
    fn desired_for_host_passes_through_replication_credential_and_splits_held_routes() {
        with_db("desired_passthrough.db", || {
            let enabled_route = Route {
                path: Some("/export".to_owned()),
                enabled: true,
                ..Route::new("lan_v4", "nfs", "10.0.0.1", Some(2049))
            };
            let held_route = Route {
                path: Some("/export".to_owned()),
                enabled: false,
                ..Route::new("lan_v4", "nfs", "10.0.0.2", Some(2049))
            };
            let share = shares::EndpointRow {
                id: "sh-1".to_owned(),
                name: "media".to_owned(),
                backend: "nfs".into(),
                fstype: "nfs4".into(),
                options: "vers=4.2,soft".into(),
                credential: Some("secret.cred-ref".to_owned()),
                replication: Some("rep-abc".to_owned()),
                sync_targets: "[]".to_owned(),
                fleet_export: false,
                routes: plugin_toolkit::route::Routes::from(vec![enabled_route, held_route]),
                enabled: true,
            };
            shares::endpoint_db::insert(&share).expect("insert share");
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);

            let out = desired_for_host("h1").expect("desired ok");
            assert_eq!(out.len(), 1);
            let dm = &out[0];
            assert_eq!(dm.sources, vec!["10.0.0.1:/export".to_owned()]);
            assert_eq!(dm.routes.len(), 2);
            assert_eq!(dm.replication.as_deref(), Some("rep-abc"));
            assert_eq!(dm.credential.as_deref(), Some("secret.cred-ref"));
            assert_eq!(dm.options, "vers=4.2,soft");
            assert_eq!(dm.remount_policy, RemountPolicy::default());
        });
    }

    #[test]
    fn desired_for_host_carries_per_mount_remount_policy() {
        with_db("desired_policy.db", || {
            insert_share("sh-1", ShareSeed::Live);
            let pol = RemountPolicy {
                aggression: RemountAggression::Force,
                ..Default::default()
            };
            let row = mounts::EndpointRow {
                guest: None,
                id: "m-1".to_owned(),
                name: "m-1".to_owned(),
                share_id: "sh-1".to_owned(),
                host: "h1".to_owned(),
                target: "/mnt/data".to_owned(),
                remount_policy: Some(pol),
                health: MountHealth::Ok,
                active_route: None,
                active_options: None,
                drift: mounts::OptionsDrift::InSync,
                multi_mounted: false,
                enabled: true,
            };
            mounts::endpoint_db::insert(&row).expect("insert mount");

            let out = desired_for_host("h1").expect("desired ok");
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].remount_policy, pol);
            assert_eq!(out[0].remount_policy.aggression, RemountAggression::Force);
        });
    }

    #[test]
    fn desired_for_host_returns_multiple_placements_for_same_host() {
        with_db("desired_multi.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "h1", "/mnt/a", true);
            insert_mount("m-2", "sh-1", "h1", "/mnt/b", true);
            let mut out = desired_for_host("h1").expect("desired ok");
            out.sort_by(|a, b| a.target.cmp(&b.target));
            let targets: Vec<&str> = out.iter().map(|d| d.target.as_str()).collect();
            assert_eq!(targets, vec!["/mnt/a", "/mnt/b"]);
        });
    }

    #[test]
    fn persist_mount_state_no_change_leaves_row_untouched() {
        with_db("persist_nochange.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "h1", "/mnt/data", true);
            persist_mount_state(
                "h1",
                &MountObservations {
                    health: &map1("/mnt/data", MountHealth::Ok),
                    active_route: &HashMap::new(),
                    active_options: &HashMap::new(),
                    drift: &HashMap::new(),
                    mount_count: &HashMap::new(),
                    held: &HashSet::new(),
                },
            );
            let row = mounts::endpoint_db::get_by_id("m-1").unwrap().unwrap();
            assert_eq!(row.health, MountHealth::Ok);
            assert!(row.active_route.is_none());
            assert!(!row.drift.is_drifted());
            assert!(!row.multi_mounted);
        });
    }

    #[test]
    fn ledger_file_resolves_managed_mounts_under_orca_home() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = utils::home::HomeEnv {
            orca_home: Some(dir.path().to_path_buf()),
            home: None,
            cargo_test: true,
        };
        let state = converge_state_dir(&home).expect("state dir from $ORCA_HOME");
        assert_eq!(ledger_file(&state), dir.path().join("managed_mounts.json"));
        assert!(converge_state_dir(&utils::home::HomeEnv::default()).is_none());
    }

    #[test]
    fn save_ledger_then_load_ledger_round_trips_via_orca_home() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Some(dir.path());
        assert!(
            load_ledger(home).is_empty(),
            "absent ledger under a fresh $ORCA_HOME is empty"
        );
        let want = led(&["/mnt/one", "/mnt/two"]);
        save_ledger(home, &want);
        assert_eq!(load_ledger(home), want);
        assert!(dir.path().join("managed_mounts.json").exists());
    }

    #[tokio::test]
    async fn probe_live_tcp_arm_hostless_source_is_down() {
        assert!(
            !probe_live(
                "noscheme",
                "ext4",
                SourceProbe::Tcp,
                Duration::from_millis(1)
            )
            .await
        );
    }

    #[tokio::test]
    async fn elect_tcp_hostless_sources_yield_empty() {
        let sources = vec!["noscheme".to_owned(), "stillnone".to_owned()];
        let out = elect(
            &sources,
            &HashSet::new(),
            "ext4",
            SourceProbe::Tcp,
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(out, Election::Empty);
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_no_desired_placements_is_ok_noop_and_persists_empty_ledger() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Some(dir.path());
        host_identity::init(dir.path()).ok();
        with_db("tick_noop.db", || {
            insert_share("sh-1", ShareSeed::Live);
            insert_mount("m-1", "sh-1", "some-other-host", "/mnt/elsewhere", true);
            let counters = Mutex::new(HashMap::new());
            let res = block_on(tick(&counters, home));
            assert!(res.is_ok(), "no-op tick returns Ok: {res:?}");
            assert!(
                load_ledger(home).is_empty(),
                "no-op tick persists an empty managed-mount ledger"
            );
            let row = mounts::endpoint_db::get_by_id("m-1").unwrap().unwrap();
            assert_eq!(row.health, MountHealth::Ok);
            assert!(row.active_route.is_none());
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn tick_under_acting_policy_runs_backend_sweep_still_noop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Some(dir.path());
        host_identity::init(dir.path()).ok();
        with_db("tick_autofix.db", || {
            let conn = db::open_default().unwrap();
            db::settings::set(&conn, remediation::POLICY_KEY, "auto_fix").unwrap();
            drop(conn);
            assert_eq!(remediation_policy(), RemediationPolicy::AutoFix);

            let counters = Mutex::new(HashMap::new());
            let res = block_on(tick(&counters, home));
            assert!(res.is_ok(), "acting-policy tick returns Ok: {res:?}");
            assert!(load_ledger(home).is_empty());
        });
    }
}
