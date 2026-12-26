use std::path::{Path, PathBuf};
use std::time::Duration;

use derive::{orca_async, orca_error};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::process::Command;

#[orca_error]
pub enum RecoverError {
    #[orca(display = "{tool} failed (exit {code:?}): {stderr}")]
    ToolFailed {
        tool: &'static str,
        code: Option<i32>,
        stderr: String,
    },
    #[orca(display = "io: {0}", from)]
    Io(std::io::Error),
    #[orca(display = "{0} unsupported by this runtime")]
    Unsupported(&'static str),
}

pub(crate) fn classify_stat_failure(stderr: &str) -> String {
    const STALE_SIGNATURES: &[&str] = &[
        "stale file handle",
        "bad file descriptor",
        "host is down",
        "not connected",
        "input/output error",
        "resource temporarily unavailable",
    ];
    let trimmed = stderr.trim();
    let lower = trimmed.to_ascii_lowercase();
    if STALE_SIGNATURES.iter().any(|sig| lower.contains(sig)) {
        "stale".to_owned()
    } else {
        format!("error: {trimmed}")
    }
}

async fn stat_in_consumer(stat: Command, timeout: Duration) -> Result<ConsumerProbe, RecoverError> {
    match crate::time::timeout(timeout, stat.output()).await {
        None => Ok(ConsumerProbe::Stale),
        Some(Err(e)) => Err(RecoverError::Io(e)),
        Some(Ok(out)) if out.status.success => Ok(ConsumerProbe::Ok),
        Some(Ok(out)) => {
            if classify_stat_failure(&String::from_utf8_lossy(&out.stderr)) == "stale" {
                Ok(ConsumerProbe::Stale)
            } else {
                Err(RecoverError::Io(std::io::Error::other(
                    String::from_utf8_lossy(&out.stderr).trim().to_owned(),
                )))
            }
        }
    }
}

#[must_use]
pub fn path_under_watch(path: &str, watch: &[String]) -> bool {
    if watch.is_empty() {
        return true;
    }
    watch.iter().any(|w| match path.strip_prefix(w.as_str()) {
        Some("") => true,
        Some(rest) => rest.starts_with('/'),
        None => false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumerBind {
    pub container_id: String,
    pub container_name: String,
    pub host_source: String,
    pub container_target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumerProbe {
    Ok,
    Stale,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Structured outcome of a consumer sweep: consumers are categorized so the caller can log and continue. Carries serde + schema derives so a backend can either fold it into the wire `RecoverOutcome`'s `Vec<String>` fields (smb) or nest it directly in its own serialized result type (nfs's `RecoverResult`). (`#[orca_struct]` cannot be used here — it expands to self-referential `plugin_toolkit::` paths that don't resolve inside the toolkit crate — so the derives are spelled out as the sibling `storage` types do.)"
)]
pub struct ConsumerRecoverResult {
    #[schemars(description = "Containers whose bind ROOT probed healthy — nothing to do.")]
    pub healthy: Vec<String>,
    #[schemars(
        description = "Containers that were ESTALE and were restarted back to health, plus `started:<name>` entries for stopped guests auto-started by the gate."
    )]
    pub recovered: Vec<String>,
    #[schemars(
        description = "Containers ESTALE but NOT restarted because the covering host mount was itself stale (host-wide outage guard) — a restart would storm, not help."
    )]
    pub skipped_host_stale: Vec<String>,
    #[schemars(
        description = "Containers restarted but still ESTALE afterwards, or whose restart failed."
    )]
    pub still_stale: Vec<String>,
    #[schemars(description = "Non-fatal per-consumer errors (enumerate/probe/restart failures).")]
    pub errors: Vec<String>,
    #[schemars(description = "`true` when no watched bind was found at all (fast path / no-op).")]
    pub no_consumers_found: bool,
}

#[orca_async]
pub trait ContainerRuntime: Send + Sync {
    async fn binds_under(&self, watch: &[String]) -> Result<Vec<ConsumerBind>, RecoverError>;

    async fn probe_path(
        &self,
        id: &str,
        path: &str,
        timeout: Duration,
    ) -> Result<ConsumerProbe, RecoverError>;

    async fn restart(&self, id: &str) -> Result<(), RecoverError>;

    async fn start_gated(
        &self,
        _watch: &[String],
        _host_healthy: &(dyn Fn(&str) -> bool + Sync),
    ) -> Vec<String> {
        Vec::new()
    }

    fn name(&self) -> &'static str {
        ""
    }

    async fn state(&self, _id: &str) -> Result<Option<ConsumerState>, RecoverError> {
        Ok(None)
    }

    async fn start(&self, _id: &str) -> Result<(), RecoverError> {
        Err(RecoverError::Unsupported("start"))
    }
}

async fn have_binary(bin: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {bin}"))
        .output()
        .await
        .is_ok_and(|o| o.status.success)
}

pub async fn detect_runtimes() -> Vec<Box<dyn ContainerRuntime>> {
    let mut runtimes: Vec<Box<dyn ContainerRuntime>> = Vec::new();
    if have_binary("docker").await {
        runtimes.push(Box::new(DockerCli));
    }
    if have_binary("pct").await {
        runtimes.push(Box::new(PctCli));
    }
    runtimes
}

pub async fn recover_stale_consumers<F>(
    runtime: &dyn ContainerRuntime,
    watch: &[String],
    health_timeout: Duration,
    host_healthy: F,
) -> ConsumerRecoverResult
where
    F: Fn(&str) -> bool,
{
    sweep_runtime(
        runtime,
        watch,
        health_timeout,
        host_healthy,
        &mut Vec::new(),
    )
    .await
}

async fn sweep_runtime<F>(
    runtime: &dyn ContainerRuntime,
    watch: &[String],
    health_timeout: Duration,
    host_healthy: F,
    stopped: &mut Vec<StoppedConsumer>,
) -> ConsumerRecoverResult
where
    F: Fn(&str) -> bool,
{
    let mut result = ConsumerRecoverResult::default();

    let binds = match runtime.binds_under(watch).await {
        Ok(b) => b,
        Err(e) => {
            result.errors.push(format!("enumerate consumer binds: {e}"));
            return result;
        }
    };
    if binds.is_empty() {
        result.no_consumers_found = true;
        return result;
    }

    for bind in &binds {
        match runtime
            .probe_path(&bind.container_id, &bind.container_target, health_timeout)
            .await
        {
            Ok(ConsumerProbe::Ok) => result.healthy.push(bind.container_name.clone()),
            Ok(ConsumerProbe::Stale) => {
                if !host_healthy(&bind.host_source) {
                    result.skipped_host_stale.push(bind.container_name.clone());
                    continue;
                }
                let restarted = runtime.restart(&bind.container_id).await;
                if let Ok(Some(ConsumerState::Stopped { finished_at, .. })) =
                    runtime.state(&bind.container_id).await
                {
                    stopped.push(StoppedConsumer {
                        runtime: runtime.name().to_owned(),
                        container_id: bind.container_id.clone(),
                        container_name: bind.container_name.clone(),
                        host_source: bind.host_source.clone(),
                        finished_at,
                        healthy_sweeps: 0,
                        start_failures: 0,
                    });
                }
                match restarted {
                    Ok(()) => match runtime
                        .probe_path(&bind.container_id, &bind.container_target, health_timeout)
                        .await
                    {
                        Ok(ConsumerProbe::Ok) => result.recovered.push(bind.container_name.clone()),
                        Ok(ConsumerProbe::Stale) => {
                            result.still_stale.push(bind.container_name.clone());
                        }
                        Err(e) => {
                            result.still_stale.push(bind.container_name.clone());
                            result
                                .errors
                                .push(format!("re-probe {}: {e}", bind.container_name));
                        }
                    },
                    Err(e) => {
                        result.still_stale.push(bind.container_name.clone());
                        result
                            .errors
                            .push(format!("restart {}: {e}", bind.container_name));
                    }
                }
            }
            Err(e) => result
                .errors
                .push(format!("probe {}: {e}", bind.container_name)),
        }
    }

    result
}

pub async fn recover_consumers_for_owner<F>(
    owner: &str,
    runtimes: &[Box<dyn ContainerRuntime>],
    watch: &[String],
    health_timeout: Duration,
    host_healthy: F,
) -> ConsumerRecoverResult
where
    F: Fn(&str) -> Option<bool> + Sync,
{
    let home = utils::home::orca_home();
    recover_consumers_for_owner_at(
        ConsumerScope {
            owner,
            runtimes,
            watch,
        },
        health_timeout,
        host_healthy,
        home.as_deref(),
    )
    .await
}

fn valid_owner(owner: &str) -> bool {
    (1..=32).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

struct ConsumerScope<'a> {
    owner: &'a str,
    runtimes: &'a [Box<dyn ContainerRuntime>],
    watch: &'a [String],
}

async fn recover_consumers_for_owner_at<F>(
    scope: ConsumerScope<'_>,
    health_timeout: Duration,
    host_healthy: F,
    home: Option<&Path>,
) -> ConsumerRecoverResult
where
    F: Fn(&str) -> Option<bool> + Sync,
{
    let ConsumerScope {
        owner,
        runtimes,
        watch,
    } = scope;
    let mut merged = ConsumerRecoverResult {
        no_consumers_found: true,
        ..Default::default()
    };
    if !valid_owner(owner) {
        merged.errors.push(format!(
            "invalid owner {owner:?}: must match [a-z0-9_-]{{1,32}}"
        ));
        return merged;
    }
    let ledger_path = home.map(|h| stopped_ledger_file(h, owner));
    if ledger_path.is_none() {
        merged
            .errors
            .push("no orca home resolved: stopped consumers are not tracked or restored".into());
    }
    let _lock = match ledger_path.as_deref().map(lock_ledger).transpose() {
        Ok(Some(None)) => {
            merged.errors.push(format!(
                "mount recovery sweep already in progress for {owner}"
            ));
            return merged;
        }
        Ok(l) => l,
        Err(e) => {
            merged
                .errors
                .push(format!("lock stopped-consumer ledger: {e}"));
            return merged;
        }
    };
    let mut ledger = ledger_path
        .as_deref()
        .map(|p| load_stopped_at(p, &mut merged.errors))
        .unwrap_or_default();
    let before = ledger.clone();
    let healthy_bool = |s: &str| host_healthy(s) == Some(true);
    for rt in runtimes {
        restore_stopped(rt.as_ref(), &mut ledger, &host_healthy, &mut merged).await;
        let mut stopped = Vec::new();
        let c = sweep_runtime(
            rt.as_ref(),
            watch,
            health_timeout,
            healthy_bool,
            &mut stopped,
        )
        .await;
        record_stopped(&mut ledger, stopped);
        merged.absorb(c);
        merged.absorb_started(rt.start_gated(watch, &healthy_bool).await);
    }
    if let Some(path) = ledger_path.as_deref()
        && ledger != before
        && let Err(e) = save_stopped_at(path, &ledger)
    {
        merged
            .errors
            .push(format!("persist stopped-consumer ledger: {e}"));
    }
    merged
}

fn record_stopped(ledger: &mut Vec<StoppedConsumer>, stopped: Vec<StoppedConsumer>) {
    for s in stopped {
        ledger.retain(|e| !(e.runtime == s.runtime && e.container_id == s.container_id));
        ledger.push(s);
    }
}

impl ConsumerRecoverResult {
    fn absorb(&mut self, sweep: Self) {
        if !sweep.no_consumers_found {
            self.no_consumers_found = false;
        }
        self.healthy.extend(sweep.healthy);
        self.recovered.extend(sweep.recovered);
        self.skipped_host_stale.extend(sweep.skipped_host_stale);
        self.still_stale.extend(sweep.still_stale);
        self.errors.extend(sweep.errors);
    }

    fn absorb_started(&mut self, started: Vec<String>) {
        if !started.is_empty() {
            self.no_consumers_found = false;
            self.recovered
                .extend(started.into_iter().map(|n| format!("started:{n}")));
        }
    }
}

pub const RESTORE_CONFIRM_SWEEPS: u32 = 3;

pub const MAX_START_FAILURES: u32 = 5;

pub const NO_RESTORE_LABEL: &str = "orca.mount_recover.no-restore";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoppedConsumer {
    pub runtime: String,
    pub container_id: String,
    pub container_name: String,
    pub host_source: String,
    pub finished_at: String,
    pub healthy_sweeps: u32,
    #[serde(default)]
    pub start_failures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsumerState {
    Gone,
    Running,
    Stopped {
        finished_at: String,
        no_restore: bool,
    },
    Unrestorable {
        status: String,
    },
}

fn stopped_ledger_file(home: &Path, owner: &str) -> PathBuf {
    home.join("state")
        .join(format!("mount_recover_stopped.{owner}.json"))
}

struct LedgerLock {
    file: std::fs::File,
    held: std::sync::atomic::AtomicBool,
}

struct LedgerGuard {
    lock: &'static LedgerLock,
}

impl LedgerGuard {
    #[cfg(test)]
    const fn file(&self) -> &std::fs::File {
        &self.lock.file
    }
}

impl Drop for LedgerGuard {
    fn drop(&mut self) {
        self.lock.file.unlock().ok();
        self.lock
            .held
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

fn ledger_lock_handle(path: &Path) -> std::io::Result<&'static LedgerLock> {
    static HANDLES: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, &'static LedgerLock>>,
    > = std::sync::LazyLock::new(Default::default);
    let mut handles = HANDLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(h) = handles.get(path) {
        return Ok(h);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("json.lock"))?;
    let h: &'static LedgerLock = Box::leak(Box::new(LedgerLock {
        file,
        held: std::sync::atomic::AtomicBool::new(false),
    }));
    handles.insert(path.to_path_buf(), h);
    drop(handles);
    Ok(h)
}

fn lock_ledger(path: &Path) -> std::io::Result<Option<LedgerGuard>> {
    use std::sync::atomic::Ordering;
    let h = ledger_lock_handle(path)?;
    if h.held
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return Ok(None);
    }
    match h.file.try_lock() {
        Ok(()) => Ok(Some(LedgerGuard { lock: h })),
        Err(e) => {
            h.held.store(false, Ordering::Release);
            match e {
                std::fs::TryLockError::WouldBlock => Ok(None),
                std::fs::TryLockError::Error(e) => Err(e),
            }
        }
    }
}

fn load_stopped_at(path: &Path, errors: &mut Vec<String>) -> Vec<StoppedConsumer> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            errors.push(format!(
                "read stopped-consumer ledger {}: {e}",
                path.display()
            ));
            return Vec::new();
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(l) => l,
        Err(e) => {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            let mut aside = path.as_os_str().to_owned();
            aside.push(format!(".corrupt.{nanos}"));
            let moved = std::fs::rename(path, &aside).map_or_else(
                |re| format!("could not move aside: {re}"),
                |()| format!("moved to {}", Path::new(&aside).display()),
            );
            errors.push(format!(
                "corrupt stopped-consumer ledger {}: {e}; {moved}",
                path.display()
            ));
            Vec::new()
        }
    }
}

fn save_stopped_at(path: &Path, ledger: &[StoppedConsumer]) -> anyhow::Result<()> {
    utils::atomic::write_mkdir(path, &serde_json::to_vec_pretty(ledger)?)?;
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

async fn restore_stopped(
    rt: &dyn ContainerRuntime,
    ledger: &mut Vec<StoppedConsumer>,
    host_healthy: &(dyn Fn(&str) -> Option<bool> + Sync),
    result: &mut ConsumerRecoverResult,
) {
    let mut keep = Vec::with_capacity(ledger.len());
    for mut e in std::mem::take(ledger) {
        if e.runtime != rt.name() {
            keep.push(e);
            continue;
        }
        match rt.state(&e.container_id).await {
            Ok(Some(ConsumerState::Stopped {
                finished_at,
                no_restore,
            })) if finished_at == e.finished_at => {
                if no_restore {
                    result.errors.push(format!(
                        "{}: {NO_RESTORE_LABEL}=true, not restoring",
                        e.container_name
                    ));
                    continue;
                }
            }
            Ok(Some(ConsumerState::Unrestorable { status })) => {
                result.errors.push(format!(
                    "{} is {status}, not restorable; dropped",
                    e.container_name
                ));
                continue;
            }
            Ok(Some(_)) => continue,
            Ok(None) => {
                keep.push(e);
                continue;
            }
            Err(err) => {
                result
                    .errors
                    .push(format!("state {}: {err}", e.container_name));
                keep.push(e);
                continue;
            }
        }
        match host_healthy(&e.host_source) {
            None => {
                keep.push(e);
                continue;
            }
            Some(false) => {
                e.healthy_sweeps = 0;
                keep.push(e);
                continue;
            }
            Some(true) => {}
        }
        e.healthy_sweeps += 1;
        if e.healthy_sweeps < RESTORE_CONFIRM_SWEEPS {
            keep.push(e);
            continue;
        }
        match rt.start(&e.container_id).await {
            Ok(()) => result
                .recovered
                .push(format!("restored:{}", e.container_name)),
            Err(err) => {
                e.start_failures += 1;
                if e.start_failures >= MAX_START_FAILURES {
                    result.errors.push(format!(
                        "giving up on {} after {MAX_START_FAILURES} failed starts: {err}",
                        e.container_name
                    ));
                } else {
                    result
                        .errors
                        .push(format!("start {}: {err}", e.container_name));
                    keep.push(e);
                }
            }
        }
    }
    *ledger = keep;
}

#[derive(Debug, Clone, Copy)]
pub struct DockerCli;

const DOCKER_BIND_FORMAT: &str = "{{range .Mounts}}{{if eq .Type \"bind\"}}{{$.Id}}\t{{$.Name}}\t{{.Source}}\t{{.Destination}}\n{{end}}{{end}}";

#[orca_async]
impl ContainerRuntime for DockerCli {
    async fn binds_under(&self, watch: &[String]) -> Result<Vec<ConsumerBind>, RecoverError> {
        let stdout = Command::host("docker")?
            .arg("ps")
            .arg("--no-trunc")
            .arg("--format")
            .arg("{{.ID}}")
            .run_checked()
            .await
            .map_err(|e| RecoverError::ToolFailed {
                tool: "docker ps",
                code: e.code,
                stderr: e.stderr,
            })?;
        let ids: Vec<String> = String::from_utf8_lossy(&stdout)
            .lines()
            .map(|l| l.trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut inspect = Command::host("docker")?
            .arg("inspect")
            .arg("--format")
            .arg(DOCKER_BIND_FORMAT);
        for id in &ids {
            inspect = inspect.arg(id);
        }
        let stdout = inspect
            .run_checked()
            .await
            .map_err(|e| RecoverError::ToolFailed {
                tool: "docker inspect",
                code: e.code,
                stderr: e.stderr,
            })?;
        Ok(parse_docker_binds(&String::from_utf8_lossy(&stdout), watch))
    }

    async fn probe_path(
        &self,
        id: &str,
        path: &str,
        timeout: Duration,
    ) -> Result<ConsumerProbe, RecoverError> {
        stat_in_consumer(
            Command::host("docker")?
                .arg("exec")
                .arg(id)
                .arg("stat")
                .arg("--")
                .arg(path),
            timeout,
        )
        .await
    }

    async fn restart(&self, id: &str) -> Result<(), RecoverError> {
        Command::host("docker")?
            .arg("restart")
            .arg(id)
            .run_checked()
            .await
            .map(|_stdout| ())
            .map_err(|e| RecoverError::ToolFailed {
                tool: "docker restart",
                code: e.code,
                stderr: e.stderr,
            })
    }

    fn name(&self) -> &'static str {
        "docker"
    }

    async fn state(&self, id: &str) -> Result<Option<ConsumerState>, RecoverError> {
        let out = Command::host("docker")?
            .arg("inspect")
            .arg("--format")
            .arg(DOCKER_STATE_FORMAT)
            .arg(id)
            .output()
            .await?;
        if !out.status.success {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("No such") {
                return Ok(Some(ConsumerState::Gone));
            }
            return Err(RecoverError::ToolFailed {
                tool: "docker inspect",
                code: out.status.code,
                stderr: stderr.into_owned(),
            });
        }
        Ok(parse_docker_state(&String::from_utf8_lossy(&out.stdout)))
    }

    async fn start(&self, id: &str) -> Result<(), RecoverError> {
        Command::host("docker")?
            .arg("start")
            .arg(id)
            .run_checked()
            .await
            .map(|_stdout| ())
            .map_err(|e| RecoverError::ToolFailed {
                tool: "docker start",
                code: e.code,
                stderr: e.stderr,
            })
    }
}

const DOCKER_STATE_FORMAT: &str = "{{.State.Status}}\t{{.State.FinishedAt}}\t{{index .Config.Labels \"orca.mount_recover.no-restore\"}}";

fn parse_docker_state(raw: &str) -> Option<ConsumerState> {
    let mut f = raw.trim_end_matches(['\r', '\n']).split('\t');
    let status = f.next().filter(|s| !s.is_empty())?;
    let finished_at = f.next().filter(|s| !s.is_empty())?;
    let no_restore = f.next().is_some_and(|l| l.trim() == "true");
    Some(match status {
        "exited" => ConsumerState::Stopped {
            finished_at: finished_at.to_owned(),
            no_restore,
        },
        "running" | "paused" | "restarting" | "removing" => ConsumerState::Running,
        other => ConsumerState::Unrestorable {
            status: other.to_owned(),
        },
    })
}

fn parse_docker_binds(raw: &str, watch: &[String]) -> Vec<ConsumerBind> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let (Some(id), Some(name), Some(source), Some(dest)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !path_under_watch(source, watch) {
            continue;
        }
        out.push(ConsumerBind {
            container_id: id.to_owned(),
            container_name: name.trim_start_matches('/').to_owned(),
            host_source: source.to_owned(),
            container_target: dest.to_owned(),
        });
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PctGuest {
    pub vmid: String,
    pub status: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy)]
pub struct PctCli;

async fn pct_list() -> Result<Vec<PctGuest>, RecoverError> {
    let stdout = Command::host("pct")?
        .arg("list")
        .run_checked()
        .await
        .map_err(|e| RecoverError::ToolFailed {
            tool: "pct list",
            code: e.code,
            stderr: e.stderr,
        })?;
    Ok(parse_pct_list(&String::from_utf8_lossy(&stdout)))
}

async fn pct_config(vmid: &str) -> Result<String, RecoverError> {
    let stdout = Command::host("pct")?
        .arg("config")
        .arg(vmid)
        .run_checked()
        .await
        .map_err(|e| RecoverError::ToolFailed {
            tool: "pct config",
            code: e.code,
            stderr: e.stderr,
        })?;
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

async fn pct_start(vmid: &str) -> Result<(), RecoverError> {
    Command::host("pct")?
        .arg("start")
        .arg(vmid)
        .run_checked()
        .await
        .map(|_stdout| ())
        .map_err(|e| RecoverError::ToolFailed {
            tool: "pct start",
            code: e.code,
            stderr: e.stderr,
        })
}

#[orca_async]
impl ContainerRuntime for PctCli {
    async fn binds_under(&self, watch: &[String]) -> Result<Vec<ConsumerBind>, RecoverError> {
        let mut out = Vec::new();
        for g in pct_list().await?.iter().filter(|g| g.status == "running") {
            let cfg = pct_config(&g.vmid).await?;
            out.extend(parse_pct_config_binds(&g.vmid, &g.name, &cfg, watch));
        }
        Ok(out)
    }

    async fn probe_path(
        &self,
        id: &str,
        path: &str,
        timeout: Duration,
    ) -> Result<ConsumerProbe, RecoverError> {
        stat_in_consumer(
            Command::host("pct")?
                .arg("exec")
                .arg(id)
                .arg("--")
                .arg("stat")
                .arg("--")
                .arg(path),
            timeout,
        )
        .await
    }

    async fn restart(&self, id: &str) -> Result<(), RecoverError> {
        Command::host("pct")?
            .arg("reboot")
            .arg(id)
            .run_checked()
            .await
            .map(|_stdout| ())
            .map_err(|e| RecoverError::ToolFailed {
                tool: "pct reboot",
                code: e.code,
                stderr: e.stderr,
            })
    }

    async fn start_gated(
        &self,
        watch: &[String],
        host_healthy: &(dyn Fn(&str) -> bool + Sync),
    ) -> Vec<String> {
        let Ok(guests) = pct_list().await else {
            return Vec::new();
        };
        let mut started = Vec::new();
        for g in guests.iter().filter(|g| g.status == "stopped") {
            let Ok(cfg) = pct_config(&g.vmid).await else {
                continue;
            };
            let binds = parse_pct_config_binds(&g.vmid, &g.name, &cfg, watch);
            if binds.iter().any(|b| host_healthy(&b.host_source))
                && pct_start(&g.vmid).await.is_ok()
            {
                started.push(g.name.clone());
            }
        }
        started
    }
}

fn parse_pct_list(raw: &str) -> Vec<PctGuest> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("VMID") {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (Some(vmid), Some(status), Some(name)) = (fields.first(), fields.get(1), fields.last())
        else {
            continue;
        };
        if !vmid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        out.push(PctGuest {
            vmid: vmid.to_string(),
            status: status.to_string(),
            name: name.to_string(),
        });
    }
    out
}

fn parse_pct_config_binds(
    vmid: &str,
    name: &str,
    config_raw: &str,
    watch: &[String],
) -> Vec<ConsumerBind> {
    let mut out = Vec::new();
    for line in config_raw.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if !key
            .strip_prefix("mp")
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let mut parts = value.trim().split(',');
        let Some(source) = parts.next().map(str::trim) else {
            continue;
        };
        if !source.starts_with('/') {
            continue;
        }
        let Some(target) = parts
            .find_map(|p| p.trim().strip_prefix("mp="))
            .map(str::trim)
        else {
            continue;
        };
        if !path_under_watch(source, watch) {
            continue;
        }
        out.push(ConsumerBind {
            container_id: vmid.to_owned(),
            container_name: name.to_owned(),
            host_source: source.to_owned(),
            container_target: target.to_owned(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_under_watch_prefix_boundary() {
        let watch = vec!["/mnt/data".to_owned()];
        assert!(path_under_watch("/mnt/data", &watch));
        assert!(path_under_watch("/mnt/data/media", &watch));
        assert!(!path_under_watch("/mnt/database", &watch));
        assert!(!path_under_watch("/mnt/other", &watch));
        assert!(path_under_watch("/anything", &[]));
    }

    #[test]
    fn classify_stat_failure_detects_estale() {
        assert_eq!(classify_stat_failure("Stale file handle"), "stale");
        assert_eq!(
            classify_stat_failure("stat: ... Stale file HANDLE"),
            "stale"
        );
        assert_eq!(
            classify_stat_failure("No such file or directory"),
            "error: No such file or directory"
        );
    }

    #[test]
    fn classify_stat_failure_detects_cifs_flap_signatures() {
        for stderr in [
            "stat: cannot statx '/data': Bad file descriptor",
            "stat: cannot statx '/data': Host is down",
            "stat: cannot statx '/data': Input/output error",
            "stat: cannot statx '/data': Transport endpoint is not connected",
            "stat: cannot statx '/data': Not connected",
            "stat: cannot statx '/data': Resource temporarily unavailable",
        ] {
            assert_eq!(classify_stat_failure(stderr), "stale", "for: {stderr}");
        }
        assert_eq!(classify_stat_failure("BAD FILE DESCRIPTOR"), "stale");
        assert!(classify_stat_failure("Permission denied").starts_with("error:"));
    }

    #[test]
    fn parse_docker_binds_filters_by_watch() {
        let raw = "abc\t/media-server\t/mnt/data/media\t/data\n\
                   def\t/other\t/opt/appdata\t/config\n\
                   ghi\t/backups-job\t/mnt/backups/x\t/b\n";
        let watch = vec!["/mnt/data".to_owned(), "/mnt/backups".to_owned()];
        let binds = parse_docker_binds(raw, &watch);
        assert_eq!(binds.len(), 2);
        assert_eq!(binds[0].container_name, "media-server");
        assert_eq!(binds[0].host_source, "/mnt/data/media");
        assert_eq!(binds[0].container_target, "/data");
        assert_eq!(binds[1].container_name, "backups-job");
    }

    #[test]
    fn parse_pct_list_handles_optional_lock_column() {
        let raw = "VMID       Status     Lock         Name\n\
                   110        running                 node-17\n\
                   113        stopped                 jellyfin\n\
                   200        running    backup       db\n\
                   notanid    running                 skip\n";
        let guests = parse_pct_list(raw);
        assert_eq!(guests.len(), 3);
        assert_eq!(guests[0].vmid, "110");
        assert_eq!(guests[0].status, "running");
        assert_eq!(guests[0].name, "node-17");
        assert_eq!(guests[2].vmid, "200");
        assert_eq!(guests[2].name, "db");
    }

    #[test]
    fn parse_pct_config_binds_takes_host_binds_only() {
        let cfg = "arch: amd64\n\
                   mp0: /mnt/data,mp=/mnt/data,ro=1\n\
                   mp1: local-lvm:vm-113-disk-1,mp=/scratch\n\
                   mp2: /mnt/backups/jellyfin,mp=/mnt/backups\n\
                   rootfs: local-lvm:vm-113-disk-0,size=8G\n";
        let watch = vec!["/mnt/data".to_owned(), "/mnt/backups".to_owned()];
        let binds = parse_pct_config_binds("113", "jellyfin", cfg, &watch);
        assert_eq!(binds.len(), 2);
        assert_eq!(binds[0].host_source, "/mnt/data");
        assert_eq!(binds[0].container_target, "/mnt/data");
        assert_eq!(binds[1].host_source, "/mnt/backups/jellyfin");
        assert_eq!(binds[1].container_target, "/mnt/backups");
    }

    struct FakeRuntime {
        binds: Vec<ConsumerBind>,
        probes: Mutex<HashMap<String, Vec<ConsumerProbe>>>,
        restarted: Mutex<Vec<String>>,
    }

    #[orca_async]
    impl ContainerRuntime for FakeRuntime {
        async fn binds_under(&self, _watch: &[String]) -> Result<Vec<ConsumerBind>, RecoverError> {
            Ok(self.binds.clone())
        }
        async fn probe_path(
            &self,
            _id: &str,
            path: &str,
            _timeout: Duration,
        ) -> Result<ConsumerProbe, RecoverError> {
            let mut p = self.probes.lock().unwrap();
            let probe = p.get_mut(path).expect("probe seq for path").remove(0);
            drop(p);
            Ok(probe)
        }
        async fn restart(&self, id: &str) -> Result<(), RecoverError> {
            self.restarted.lock().unwrap().push(id.to_owned());
            Ok(())
        }
    }

    fn bind(id: &str, target: &str) -> ConsumerBind {
        ConsumerBind {
            container_id: id.to_owned(),
            container_name: id.to_owned(),
            host_source: "/mnt/data".to_owned(),
            container_target: target.to_owned(),
        }
    }

    #[tokio::test]
    async fn stale_consumer_restarted_when_host_healthy() -> anyhow::Result<()> {
        let mut probes = HashMap::new();
        probes.insert(
            "/data".to_owned(),
            vec![ConsumerProbe::Stale, ConsumerProbe::Ok],
        );
        let rt = FakeRuntime {
            binds: vec![bind("c1", "/data")],
            probes: Mutex::new(probes),
            restarted: Mutex::new(Vec::new()),
        };
        let res = recover_stale_consumers(
            &rt,
            &["/mnt/data".to_owned()],
            Duration::from_secs(1),
            |_| true,
        )
        .await;
        assert_eq!(res.recovered, vec!["c1"]);
        assert!(res.still_stale.is_empty());
        assert_eq!(rt.restarted.lock().unwrap().as_slice(), ["c1"]);
        Ok(())
    }

    #[tokio::test]
    async fn stale_consumer_skipped_when_host_stale() -> anyhow::Result<()> {
        let mut probes = HashMap::new();
        probes.insert("/data".to_owned(), vec![ConsumerProbe::Stale]);
        let rt = FakeRuntime {
            binds: vec![bind("c1", "/data")],
            probes: Mutex::new(probes),
            restarted: Mutex::new(Vec::new()),
        };
        let res = recover_stale_consumers(
            &rt,
            &["/mnt/data".to_owned()],
            Duration::from_secs(1),
            |_| false,
        )
        .await;
        assert_eq!(res.skipped_host_stale, vec!["c1"]);
        assert!(rt.restarted.lock().unwrap().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn healthy_consumer_not_restarted() -> anyhow::Result<()> {
        let mut probes = HashMap::new();
        probes.insert("/data".to_owned(), vec![ConsumerProbe::Ok]);
        let rt = FakeRuntime {
            binds: vec![bind("c1", "/data")],
            probes: Mutex::new(probes),
            restarted: Mutex::new(Vec::new()),
        };
        let res = recover_stale_consumers(
            &rt,
            &["/mnt/data".to_owned()],
            Duration::from_secs(1),
            |_| true,
        )
        .await;
        assert_eq!(res.healthy, vec!["c1"]);
        assert!(rt.restarted.lock().unwrap().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn no_binds_reports_no_consumers() {
        let rt = FakeRuntime {
            binds: vec![],
            probes: Mutex::new(HashMap::new()),
            restarted: Mutex::new(Vec::new()),
        };
        let res = recover_stale_consumers(
            &rt,
            &["/mnt/data".to_owned()],
            Duration::from_secs(1),
            |_| true,
        )
        .await;
        assert!(res.no_consumers_found);
    }

    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct StatefulRuntime {
        binds: Vec<ConsumerBind>,
        fail_start: Mutex<Vec<String>>,
        start_errors: bool,
        state_answer: Option<Result<Option<ConsumerState>, ()>>,
        states: Mutex<HashMap<String, ConsumerState>>,
        started: Arc<Mutex<Vec<String>>>,
    }

    #[orca_async]
    impl ContainerRuntime for StatefulRuntime {
        async fn binds_under(&self, _watch: &[String]) -> Result<Vec<ConsumerBind>, RecoverError> {
            let states = self.states.lock().unwrap();
            Ok(self
                .binds
                .iter()
                .filter(|b| states.get(&b.container_id) == Some(&ConsumerState::Running))
                .cloned()
                .collect())
        }
        async fn probe_path(
            &self,
            _id: &str,
            _path: &str,
            _timeout: Duration,
        ) -> Result<ConsumerProbe, RecoverError> {
            Ok(ConsumerProbe::Stale)
        }
        async fn restart(&self, id: &str) -> Result<(), RecoverError> {
            let mut fail = self.fail_start.lock().unwrap();
            if let Some(i) = fail.iter().position(|f| f == id) {
                fail.remove(i);
                drop(fail);
                self.set(id, stopped("t1"));
                return Err(RecoverError::Io(std::io::Error::other(
                    "bind source missing",
                )));
            }
            Ok(())
        }
        fn name(&self) -> &'static str {
            "fake"
        }
        async fn state(&self, id: &str) -> Result<Option<ConsumerState>, RecoverError> {
            match &self.state_answer {
                Some(Ok(a)) => return Ok(a.clone()),
                Some(Err(())) => return Err(RecoverError::Unsupported("state")),
                None => {}
            }
            Ok(Some(
                self.states
                    .lock()
                    .unwrap()
                    .get(id)
                    .cloned()
                    .unwrap_or(ConsumerState::Gone),
            ))
        }
        async fn start(&self, id: &str) -> Result<(), RecoverError> {
            self.started.lock().unwrap().push(id.to_owned());
            if self.start_errors {
                return Err(RecoverError::Io(std::io::Error::other("no such source")));
            }
            self.set(id, ConsumerState::Running);
            Ok(())
        }
    }

    impl StatefulRuntime {
        fn set(&self, id: &str, st: ConsumerState) {
            self.states.lock().unwrap().insert(id.to_owned(), st);
        }
    }

    fn stopped(at: &str) -> ConsumerState {
        ConsumerState::Stopped {
            finished_at: at.to_owned(),
            no_restore: false,
        }
    }

    type Started = Arc<Mutex<Vec<String>>>;

    fn boxed(rt: StatefulRuntime) -> (Vec<Box<dyn ContainerRuntime>>, Started) {
        let started = Arc::clone(&rt.started);
        (vec![Box::new(rt)], started)
    }

    fn two_consumers_one_breaks() -> (Vec<Box<dyn ContainerRuntime>>, Started) {
        let rt = StatefulRuntime {
            binds: vec![bind("c1", "/data"), bind("c2", "/data")],
            fail_start: Mutex::new(vec!["c1".to_owned()]),
            ..Default::default()
        };
        rt.set("c1", ConsumerState::Running);
        rt.set("c2", ConsumerState::Running);
        boxed(rt)
    }

    const OWNER: &str = "test";

    async fn sweep(
        rts: &[Box<dyn ContainerRuntime>],
        healthy: bool,
        home: &Path,
    ) -> ConsumerRecoverResult {
        sweep_as(OWNER, rts, Some(healthy), home).await
    }

    async fn sweep_as(
        owner: &str,
        rts: &[Box<dyn ContainerRuntime>],
        healthy: Option<bool>,
        home: &Path,
    ) -> ConsumerRecoverResult {
        recover_consumers_for_owner_at(
            ConsumerScope {
                owner,
                runtimes: rts,
                watch: &["/mnt/data".to_owned()],
            },
            Duration::from_secs(1),
            |_| healthy,
            Some(home),
        )
        .await
    }

    fn load(home: &Path, owner: &str) -> Vec<StoppedConsumer> {
        let mut errors = Vec::new();
        let l = load_stopped_at(&stopped_ledger_file(home, owner), &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        l
    }

    #[tokio::test]
    async fn restart_that_leaves_consumer_stopped_is_recorded() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let (rts, _) = two_consumers_one_breaks();
        sweep(&rts, true, path).await;
        let ledger = load(path, OWNER);
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0].container_id, "c1");
        assert_eq!(ledger[0].finished_at, "t1");
        Ok(())
    }

    #[tokio::test]
    async fn recovery_restarts_exactly_recorded_after_confirmed_health() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let (rts, started) = two_consumers_one_breaks();
        sweep(&rts, true, path).await;
        for _ in 1..RESTORE_CONFIRM_SWEEPS {
            sweep(&rts, true, path).await;
            assert!(
                started.lock().unwrap().is_empty(),
                "not before confirm streak"
            );
        }
        let res = sweep(&rts, true, path).await;
        assert_eq!(started.lock().unwrap().as_slice(), ["c1"]);
        assert!(res.recovered.contains(&"restored:c1".to_owned()));
        assert!(load(path, OWNER).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn flapping_mount_never_restarts() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let (rts, started) = two_consumers_one_breaks();
        sweep(&rts, true, path).await;
        for i in 0..(RESTORE_CONFIRM_SWEEPS * 4) {
            sweep(&rts, i % 2 == 0, path).await;
        }
        assert!(started.lock().unwrap().is_empty());
        assert_eq!(load(path, OWNER).len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn operator_started_restopped_or_removed_consumers_are_dropped() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let rt = StatefulRuntime::default();
        let mk = |id: &str| StoppedConsumer {
            runtime: "fake".into(),
            container_id: id.into(),
            container_name: id.into(),
            host_source: "/mnt/data".into(),
            finished_at: "t1".into(),
            healthy_sweeps: RESTORE_CONFIRM_SWEEPS,
            start_failures: 0,
        };
        rt.set("running", ConsumerState::Running);
        rt.set("restopped", stopped("t2"));
        save_stopped_at(
            &stopped_ledger_file(path, OWNER),
            &[mk("running"), mk("restopped"), mk("removed")],
        )?;
        let (rts, started) = boxed(rt);
        sweep(&rts, true, path).await;
        assert!(started.lock().unwrap().is_empty());
        assert!(load(path, OWNER).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn record_survives_restart_via_disk() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let (first, _) = two_consumers_one_breaks();
        sweep(&first, true, path).await;
        sweep(&first, true, path).await;
        assert_eq!(load(path, OWNER)[0].healthy_sweeps, 1);
        drop(first);

        let rt = StatefulRuntime::default();
        rt.set("c1", stopped("t1"));
        let (rts, started) = boxed(rt);
        for _ in 1..RESTORE_CONFIRM_SWEEPS {
            sweep(&rts, true, path).await;
        }
        assert_eq!(started.lock().unwrap().as_slice(), ["c1"]);
        Ok(())
    }

    fn recorded(id: &str) -> StoppedConsumer {
        StoppedConsumer {
            runtime: "fake".into(),
            container_id: id.into(),
            container_name: id.into(),
            host_source: "/mnt/data".into(),
            finished_at: "t1".into(),
            healthy_sweeps: RESTORE_CONFIRM_SWEEPS,
            start_failures: 0,
        }
    }

    fn seed(home: &Path, owner: &str, entries: &[StoppedConsumer]) {
        save_stopped_at(&stopped_ledger_file(home, owner), entries).unwrap();
    }

    #[tokio::test]
    async fn two_owners_sharing_a_home_do_not_interfere() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        seed(home, "nfs", &[recorded("c1")]);
        seed(home, "smb", &[recorded("c2")]);
        let rt = StatefulRuntime::default();
        rt.set("c1", stopped("t1"));
        rt.set("c2", stopped("t1"));
        let (rts, started) = boxed(rt);

        sweep_as("smb", &rts, None, home).await;
        sweep_as("nfs", &rts, Some(true), home).await;
        assert_eq!(started.lock().unwrap().as_slice(), ["c1"]);
        assert!(load(home, "nfs").is_empty());
        assert_eq!(load(home, "smb"), vec![recorded("c2")]);
        Ok(())
    }

    #[tokio::test]
    async fn not_mine_keeps_healthy_streak() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut e = recorded("c1");
        e.healthy_sweeps = 1;
        seed(dir.path(), OWNER, &[e.clone()]);
        let rt = StatefulRuntime::default();
        rt.set("c1", stopped("t1"));
        let (rts, started) = boxed(rt);
        sweep_as(OWNER, &rts, None, dir.path()).await;
        assert!(started.lock().unwrap().is_empty());
        assert_eq!(load(dir.path(), OWNER), vec![e]);
        Ok(())
    }

    #[tokio::test]
    async fn state_unknown_or_error_keeps_record() -> anyhow::Result<()> {
        for answer in [Ok(None), Err(())] {
            let dir = tempfile::tempdir()?;
            seed(dir.path(), OWNER, &[recorded("c1")]);
            let is_err = answer.is_err();
            let rt = StatefulRuntime {
                state_answer: Some(answer),
                ..Default::default()
            };
            let (rts, started) = boxed(rt);
            let res = sweep(&rts, true, dir.path()).await;
            assert!(started.lock().unwrap().is_empty());
            assert_eq!(load(dir.path(), OWNER), vec![recorded("c1")]);
            assert_eq!(res.errors.iter().any(|e| e.starts_with("state c1")), is_err);
        }
        Ok(())
    }

    #[tokio::test]
    async fn failing_start_is_retried_then_given_up() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        seed(dir.path(), OWNER, &[recorded("c1")]);
        let rt = StatefulRuntime {
            start_errors: true,
            ..Default::default()
        };
        rt.set("c1", stopped("t1"));
        let (rts, started) = boxed(rt);
        for n in 1..MAX_START_FAILURES {
            sweep(&rts, true, dir.path()).await;
            assert_eq!(load(dir.path(), OWNER)[0].start_failures, n);
        }
        let res = sweep(&rts, true, dir.path()).await;
        assert!(load(dir.path(), OWNER).is_empty());
        assert_eq!(
            res.errors
                .iter()
                .filter(|e| e.starts_with("giving up"))
                .count(),
            1
        );
        let res = sweep(&rts, true, dir.path()).await;
        assert!(res.errors.is_empty());
        assert_eq!(
            u32::try_from(started.lock().unwrap().len()).unwrap(),
            MAX_START_FAILURES
        );
        Ok(())
    }

    #[tokio::test]
    async fn opt_out_label_and_unrestorable_are_dropped_unstarted() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        seed(dir.path(), OWNER, &[recorded("optout"), recorded("dead")]);
        let rt = StatefulRuntime::default();
        rt.set(
            "optout",
            ConsumerState::Stopped {
                finished_at: "t1".into(),
                no_restore: true,
            },
        );
        rt.set(
            "dead",
            ConsumerState::Unrestorable {
                status: "dead".into(),
            },
        );
        let (rts, started) = boxed(rt);
        let res = sweep(&rts, true, dir.path()).await;
        assert!(started.lock().unwrap().is_empty());
        assert!(load(dir.path(), OWNER).is_empty());
        assert_eq!(res.errors.len(), 2, "{:?}", res.errors);
        Ok(())
    }

    #[tokio::test]
    async fn corrupt_ledger_is_reported_and_moved_aside() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = stopped_ledger_file(dir.path(), OWNER);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(&path, b"{not json")?;
        let (rts, _) = boxed(StatefulRuntime::default());
        let res = sweep(&rts, true, dir.path()).await;
        assert!(res.errors.iter().any(|e| e.starts_with("corrupt")));
        assert!(!path.exists());
        let aside = std::fs::read_dir(path.parent().unwrap())?
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt."));
        assert!(aside);
        Ok(())
    }

    #[tokio::test]
    async fn no_home_is_reported() {
        let (rts, _) = boxed(StatefulRuntime::default());
        let res = recover_consumers_for_owner_at(
            ConsumerScope {
                owner: OWNER,
                runtimes: &rts,
                watch: &["/mnt/data".to_owned()],
            },
            Duration::from_secs(1),
            |_| Some(true),
            None,
        )
        .await;
        assert!(res.errors.iter().any(|e| e.contains("no orca home")));
    }

    #[tokio::test]
    async fn invalid_owner_is_rejected() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (rts, _) = boxed(StatefulRuntime::default());
        for bad in ["", "NFS", "a/b", &"x".repeat(33)] {
            let res = sweep_as(bad, &rts, Some(true), dir.path()).await;
            assert!(
                res.errors.iter().any(|e| e.contains("invalid owner")),
                "{bad}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn held_lock_skips_sweep() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let held = lock_ledger(&stopped_ledger_file(dir.path(), OWNER))?.unwrap();
        let (rts, _) = boxed(StatefulRuntime::default());
        let res = sweep(&rts, true, dir.path()).await;
        assert!(res.errors.iter().any(|e| e.contains(&format!(
            "mount recovery sweep already in progress for {OWNER}"
        ))));
        drop(held);
        Ok(())
    }

    #[test]
    fn ledger_lock_excludes_concurrent_holders_in_process() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = stopped_ledger_file(dir.path(), OWNER);
        let barrier = std::sync::Barrier::new(8);
        let acquired = std::sync::atomic::AtomicUsize::new(0);
        let contend = || {
            barrier.wait();
            let guard = lock_ledger(&path).unwrap();
            if guard.is_some() {
                acquired.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            barrier.wait();
            drop(guard);
        };
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(contend);
            }
        });
        assert_eq!(acquired.into_inner(), 1);
        assert!(lock_ledger(&path)?.is_some());
        Ok(())
    }

    #[test]
    fn ledger_lock_releases_despite_an_inherited_fd() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = stopped_ledger_file(dir.path(), OWNER);
        let held = lock_ledger(&path)?.unwrap();
        let inherited = held.file().try_clone()?;
        drop(held);
        let other = std::fs::File::open(path.with_extension("json.lock"))?;
        other.try_lock()?;
        drop(inherited);
        Ok(())
    }

    #[tokio::test]
    async fn default_start_is_unsupported() {
        let rt = FakeRuntime {
            binds: vec![],
            probes: Mutex::new(HashMap::new()),
            restarted: Mutex::new(Vec::new()),
        };
        assert!(matches!(
            rt.start("x").await,
            Err(RecoverError::Unsupported("start"))
        ));
    }

    #[test]
    fn parse_docker_state_shapes() {
        assert_eq!(
            parse_docker_state("running\t0001-01-01T00:00:00Z\t\n"),
            Some(ConsumerState::Running)
        );
        assert_eq!(
            parse_docker_state("exited\t2026-10-12T01:02:03Z\t\n"),
            Some(stopped("2026-10-12T01:02:03Z"))
        );
        assert_eq!(
            parse_docker_state("exited\tt1\ttrue\n"),
            Some(ConsumerState::Stopped {
                finished_at: "t1".into(),
                no_restore: true,
            })
        );
        assert_eq!(
            parse_docker_state("dead\tt1\t\n"),
            Some(ConsumerState::Unrestorable {
                status: "dead".into()
            })
        );
        assert_eq!(parse_docker_state(""), None);
        assert_eq!(parse_docker_state("exited\n"), None);
    }

    #[tokio::test]
    async fn runtime_mutations_never_spawn_under_test() {
        for err in [
            PctCli.restart("113").await.unwrap_err(),
            pct_start("113").await.unwrap_err(),
            DockerCli.restart("c").await.unwrap_err(),
            DockerCli.start("c").await.unwrap_err(),
        ] {
            assert!(
                matches!(&err, RecoverError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
                "{err}"
            );
        }
    }
}
