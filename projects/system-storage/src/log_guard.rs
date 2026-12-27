use std::collections::BTreeMap;

use contract::plan::{ExecutionPlan, PlannedChange};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use container_runtime::{
    ContainerLogFile, ContainerState, EngineLogPolicySetArg, ListFilter, RuntimeAdapter,
    RuntimeKind,
};

use crate::autofs::PrivilegedOp;
use crate::disk_guard::DiskGuardConfig;

pub const AUDIT_TOOL: &str = "disk.logs.audit";
pub const REPAIR_TOOL: &str = "disk.logs.repair";
pub const RUNNER_TASK_PREFIX: &str = "GITEA-ACTIONS-TASK-";

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const HOUR_SECS: u64 = 3600;
const DELETED_OPEN_MIN_BYTES: u64 = GIB;
const VERBOSE_LEVELS: &[&str] = &["debug", "trace", "verbose", "all"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A container log file a runtime adapter named, for the root survey to size."
)]
pub struct ContainerLogRef {
    pub runtime: RuntimeKind,
    pub file: ContainerLogFile,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppLogPath {
    pub app: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct LogSurveyRequest {
    pub container_logs: Vec<ContainerLogRef>,
    pub app_paths: Vec<AppLogPath>,
    pub act_caches: Vec<String>,
    pub act_cache_max_age_secs: u64,
    pub unrotated_min_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EngineSurvey {
    pub runtime: RuntimeKind,
    pub bounded: bool,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContainerLog {
    pub runtime: RuntimeKind,
    pub id: String,
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub bounded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JournalSurvey {
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_use: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SizedPath {
    pub label: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeletedOpen {
    pub pid: u32,
    pub process: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub path: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StaleCache {
    pub dir: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
#[schemars(description = "What the root-side survey saw on this host.")]
pub struct LogSurvey {
    pub engines: Vec<EngineSurvey>,
    pub containers: Vec<ContainerLog>,
    pub journal: Option<JournalSurvey>,
    pub unrotated: Vec<SizedPath>,
    pub app_logs: Vec<SizedPath>,
    pub deleted_open: Vec<DeletedOpen>,
    pub act_caches: Vec<StaleCache>,
    pub running_tasks: Vec<String>,
    pub recreatable: Vec<RuntimeKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "kebab-case")]
#[schemars(description = "One repair a plan pinned; executing re-checks it first.")]
pub enum LogAction {
    #[serde(rename_all = "camelCase")]
    SetEngineLogDefaults {
        runtime: RuntimeKind,
        max_size_mb: u64,
        max_files: u64,
    },
    #[serde(rename_all = "camelCase")]
    RestartEngine {
        runtime: RuntimeKind,
        max_size_mb: u64,
        max_files: u64,
    },
    #[serde(rename_all = "camelCase")]
    TruncateContainerLog {
        id: String,
        path: String,
        bytes: u64,
    },
    #[serde(rename_all = "camelCase")]
    RecreateContainer {
        runtime: RuntimeKind,
        id: String,
        name: String,
    },
    #[serde(rename_all = "camelCase")]
    CapJournal { max_use_mb: u64 },
    #[serde(rename_all = "camelCase")]
    VacuumJournal { max_use_mb: u64 },
    #[serde(rename_all = "camelCase")]
    RotateLogs {
        paths: Vec<String>,
        max_size_mb: u64,
        max_files: u64,
    },
    #[serde(rename_all = "camelCase")]
    PruneActCache { dir: String, max_age_hours: u64 },
    #[serde(rename_all = "camelCase")]
    RestartIdleRunner { unit: String },
    #[serde(rename_all = "camelCase")]
    LowerAppLogLevel {
        provider: String,
        app: String,
        level: String,
    },
}

impl LogAction {
    const fn phase(&self) -> u8 {
        match self {
            Self::SetEngineLogDefaults { .. } | Self::CapJournal { .. } => 0,
            Self::RestartEngine { .. } => 1,
            Self::TruncateContainerLog { .. }
            | Self::VacuumJournal { .. }
            | Self::RotateLogs { .. }
            | Self::PruneActCache { .. }
            | Self::LowerAppLogLevel { .. } => 2,
            Self::RecreateContainer { .. } => 3,
            Self::RestartIdleRunner { .. } => 4,
        }
    }

    const fn through_seam(&self) -> bool {
        matches!(
            self,
            Self::SetEngineLogDefaults { .. }
                | Self::RestartEngine { .. }
                | Self::RecreateContainer { .. }
                | Self::LowerAppLogLevel { .. }
        )
    }

    #[must_use]
    pub const fn is_disruptive(&self) -> bool {
        matches!(
            self,
            Self::RestartEngine { .. } | Self::RecreateContainer { .. }
        )
    }

    fn change(&self) -> PlannedChange {
        let (target, action, detail) = match self {
            Self::SetEngineLogDefaults {
                runtime,
                max_size_mb,
                max_files,
            } => (
                runtime.as_str().to_owned(),
                "set engine log defaults",
                format!("cap new container logs at {max_size_mb} MB x {max_files} files"),
            ),
            Self::RestartEngine { runtime, .. } => (
                runtime.as_str().to_owned(),
                "restart the engine",
                "stops and restarts every container on this host so the new defaults load"
                    .to_owned(),
            ),
            Self::TruncateContainerLog { path, bytes, .. } => (
                path.clone(),
                "truncate in place",
                format!("frees {}; the container keeps running", gb(*bytes)),
            ),
            Self::RecreateContainer { name, .. } => (
                name.clone(),
                "recreate the container",
                "it picks up the bounded log options".to_owned(),
            ),
            Self::CapJournal { max_use_mb } => (
                "journald".to_owned(),
                "cap the journal",
                format!("SystemMaxUse={max_use_mb}M"),
            ),
            Self::VacuumJournal { max_use_mb } => (
                "journald".to_owned(),
                "vacuum the journal",
                format!("down to {max_use_mb} MB"),
            ),
            Self::RotateLogs {
                paths,
                max_size_mb,
                max_files,
            } => (
                paths.join(", "),
                "add logrotate coverage",
                format!("rotate at {max_size_mb} MB, keep {max_files}"),
            ),
            Self::PruneActCache { dir, max_age_hours } => (
                dir.clone(),
                "prune the act cache",
                format!("removes entries older than {max_age_hours}h"),
            ),
            Self::RestartIdleRunner { unit } => (
                unit.clone(),
                "restart the runner when idle",
                format!(
                    "releases deleted files it holds open; skipped while a {RUNNER_TASK_PREFIX}* job runs"
                ),
            ),
            Self::LowerAppLogLevel {
                provider,
                app,
                level,
            } => (
                app.clone(),
                "lower the log level",
                format!("to {level} through {provider}"),
            ),
        };
        PlannedChange::new(target, action).with_detail(detail)
    }
}

fn parse_action(s: &str) -> Result<LogAction, String> {
    serde_json::from_str(s).map_err(|e| format!("invalid action JSON: {e}"))
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum LogFindingKind {
    EngineLogDefaultsMissing,
    ContainerLogLarge,
    ContainerLogUnbounded,
    JournalUncapped,
    JournalLarge,
    LogUnrotated,
    AppLogLarge,
    AppLogVerbose,
    DeletedOpenFiles,
    ActCacheStale,
}

impl LogFindingKind {
    const fn token(self) -> &'static str {
        match self {
            Self::EngineLogDefaultsMissing => "engine-log-defaults-missing",
            Self::ContainerLogLarge => "container-log-large",
            Self::ContainerLogUnbounded => "container-log-unbounded",
            Self::JournalUncapped => "journal-uncapped",
            Self::JournalLarge => "journal-large",
            Self::LogUnrotated => "log-unrotated",
            Self::AppLogLarge => "app-log-large",
            Self::AppLogVerbose => "app-log-verbose",
            Self::DeletedOpenFiles => "deleted-open-files",
            Self::ActCacheStale => "act-cache-stale",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One log or disk-growth problem, its cause and the repairs that fix it.")]
pub struct LogFinding {
    pub kind: LogFindingKind,
    pub subject: String,
    pub bytes: u64,
    pub title: String,
    pub cause: String,
    pub actions: Vec<LogAction>,
}

impl LogFinding {
    #[must_use]
    pub fn key(&self) -> String {
        format!("disk.logs.{}:{}", self.kind.token(), self.subject)
    }

    #[must_use]
    pub fn remedy(&self) -> contract::Remedy {
        let remedy = contract::Remedy::new(format!("disk.logs.{}", self.kind.token()), &self.title)
            .cause(self.cause.clone());
        let remedy = if self.actions.is_empty() {
            remedy
        } else {
            remedy.action(contract::Remediation::Automatic {
                tool: REPAIR_TOOL.into(),
                args: serde_json::json!({ "actions": self.actions }).into(),
            })
        };
        remedy.action(
            contract::ManualSteps::new(
                "every repair is planned first and applied only on approval",
            )
            .step(
                format!("Review {}", self.subject),
                "Run the dry run, check each pinned repair, then apply the plan.",
            )
            .command("orca disk logs repair --dry-run")
            .verify("orca disk logs audit"),
        )
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogAudit {
    pub host: String,
    pub findings: Vec<LogFinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum LogRepairOutcome {
    Done,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogRepairItem {
    pub action: LogAction,
    pub outcome: LogRepairOutcome,
    pub freed_bytes: u64,
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogRepairReport {
    pub items: Vec<LogRepairItem>,
    pub freed_bytes: u64,
}

fn gb(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10) / GIB;
    format!("{}.{} GB", tenths / 10, tenths % 10)
}

pub(crate) fn parse_size(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let split = raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len());
    let (num, unit) = raw.split_at(split);
    let n: u64 = num.parse().ok()?;
    let mult = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" => 1024,
        "M" | "MB" => MIB,
        "G" | "GB" => GIB,
        "T" | "TB" => GIB.saturating_mul(1024),
        _ => return None,
    };
    Some(n.saturating_mul(mult))
}

fn is_verbose(level: &str) -> bool {
    VERBOSE_LEVELS.iter().any(|v| level.eq_ignore_ascii_case(v))
}

struct Limits {
    container_log: u64,
    log_max_size_mb: u64,
    log_max_files: u64,
    journal_mb: u64,
    app_log: u64,
    act_cache_hours: u64,
}

impl Limits {
    fn of(cfg: &DiskGuardConfig) -> Self {
        Self {
            container_log: cfg.container_log_max_mb().saturating_mul(MIB),
            log_max_size_mb: cfg.log_max_size_mb(),
            log_max_files: cfg.log_max_files(),
            journal_mb: cfg.journal_max_mb(),
            app_log: cfg.app_log_max_mb().saturating_mul(MIB),
            act_cache_hours: cfg.act_cache_max_age_hours(),
        }
    }

    const fn engine_defaults(&self, runtime: RuntimeKind) -> LogAction {
        LogAction::SetEngineLogDefaults {
            runtime,
            max_size_mb: self.log_max_size_mb,
            max_files: self.log_max_files,
        }
    }

    const fn engine_restart(&self, runtime: RuntimeKind) -> LogAction {
        LogAction::RestartEngine {
            runtime,
            max_size_mb: self.log_max_size_mb,
            max_files: self.log_max_files,
        }
    }
}

fn engine_findings(survey: &LogSurvey, l: &Limits, out: &mut Vec<LogFinding>) {
    for e in survey.engines.iter().filter(|e| !e.bounded) {
        let actions = vec![l.engine_defaults(e.runtime), l.engine_restart(e.runtime)];
        out.push(LogFinding {
            kind: LogFindingKind::EngineLogDefaultsMissing,
            subject: e.runtime.as_str().to_owned(),
            bytes: 0,
            title: format!("{} container logs have no size limit", e.runtime.as_str()),
            cause: format!(
                "{}, with no max-size and max-file, so every container log grows until the disk is full",
                e.detail
            ),
            actions,
        });
    }
}

fn container_findings(survey: &LogSurvey, l: &Limits, out: &mut Vec<LogFinding>) {
    for c in &survey.containers {
        let large = c.bytes > l.container_log;
        if !large && c.bounded {
            continue;
        }
        let name = if c.name.is_empty() {
            c.id.clone()
        } else {
            c.name.clone()
        };
        let mut actions = Vec::new();
        if large {
            actions.push(LogAction::TruncateContainerLog {
                id: c.id.clone(),
                path: c.path.clone(),
                bytes: c.bytes,
            });
        }
        if !c.bounded && survey.recreatable.contains(&c.runtime) {
            actions.push(LogAction::RecreateContainer {
                runtime: c.runtime,
                id: c.id.clone(),
                name: name.clone(),
            });
        }
        let rotation = if c.bounded {
            "it rotates"
        } else {
            "it was created without max-size, so it never rotates until recreated"
        };
        out.push(LogFinding {
            kind: if large {
                LogFindingKind::ContainerLogLarge
            } else {
                LogFindingKind::ContainerLogUnbounded
            },
            subject: name.clone(),
            bytes: c.bytes,
            title: format!("{name}'s container log is {}", gb(c.bytes)),
            cause: format!("{} holds {}; {rotation}", c.path, gb(c.bytes)),
            actions,
        });
    }
}

fn journal_findings(survey: &LogSurvey, l: &Limits, out: &mut Vec<LogFinding>) {
    let Some(j) = &survey.journal else {
        return;
    };
    let cap = l.journal_mb.saturating_mul(MIB);
    let vacuum = LogAction::VacuumJournal {
        max_use_mb: l.journal_mb,
    };
    match j.max_use.as_deref() {
        None => {
            let mut actions = vec![LogAction::CapJournal {
                max_use_mb: l.journal_mb,
            }];
            if j.bytes > cap {
                actions.push(vacuum);
            }
            out.push(LogFinding {
                kind: LogFindingKind::JournalUncapped,
                subject: "journald".to_owned(),
                bytes: j.bytes,
                title: format!("The journal has no size cap ({})", gb(j.bytes)),
                cause: format!(
                    "journald sets no SystemMaxUse, so the journal may take up to 10% of its filesystem; it holds {}",
                    gb(j.bytes)
                ),
                actions,
            });
        }
        Some(max) => {
            let limit = parse_size(max).unwrap_or(cap).max(cap);
            if j.bytes > limit {
                out.push(LogFinding {
                    kind: LogFindingKind::JournalLarge,
                    subject: "journald".to_owned(),
                    bytes: j.bytes,
                    title: format!("The journal holds {}", gb(j.bytes)),
                    cause: format!("SystemMaxUse={max}, yet the journal holds {}", gb(j.bytes)),
                    actions: vec![vacuum],
                });
            }
        }
    }
}

fn file_findings(survey: &LogSurvey, l: &Limits, out: &mut Vec<LogFinding>) {
    for f in &survey.unrotated {
        out.push(LogFinding {
            kind: LogFindingKind::LogUnrotated,
            subject: f.path.clone(),
            bytes: f.bytes,
            title: format!("{} is {} and never rotated", f.path, gb(f.bytes)),
            cause: format!("no logrotate rule covers {}", f.path),
            actions: vec![LogAction::RotateLogs {
                paths: vec![f.path.clone()],
                max_size_mb: l.log_max_size_mb,
                max_files: l.log_max_files,
            }],
        });
    }
}

fn app_findings(
    survey: &LogSurvey,
    declared: &[contract::app_logs::DeclaredAppLog],
    l: &Limits,
    out: &mut Vec<LogFinding>,
) {
    for d in declared {
        let bytes: u64 = survey
            .app_logs
            .iter()
            .filter(|s| s.label == d.source.app && d.source.paths.contains(&s.path))
            .map(|s| s.bytes)
            .sum();
        let lower = d
            .source
            .level
            .as_deref()
            .filter(|lvl| is_verbose(lvl))
            .zip(d.source.quiet_level.as_deref())
            .filter(|(now, quiet)| !now.eq_ignore_ascii_case(quiet));
        let large = bytes > l.app_log;
        if !large && lower.is_none() {
            continue;
        }
        let actions: Vec<LogAction> = lower
            .map(|(_, quiet)| LogAction::LowerAppLogLevel {
                provider: d.provider.clone(),
                app: d.source.app.clone(),
                level: quiet.to_owned(),
            })
            .into_iter()
            .collect();
        let level = d.source.level.as_deref().unwrap_or("its default level");
        out.push(LogFinding {
            kind: if large {
                LogFindingKind::AppLogLarge
            } else {
                LogFindingKind::AppLogVerbose
            },
            subject: d.source.app.clone(),
            bytes,
            title: format!("{} logs hold {} at {level}", d.source.app, gb(bytes)),
            cause: format!(
                "{} writes to {} at {level}",
                d.source.app,
                d.source.paths.join(", ")
            ),
            actions,
        });
    }
}

fn deleted_findings(survey: &LogSurvey, out: &mut Vec<LogFinding>) {
    let mut by_proc: BTreeMap<(u32, String, Option<String>), u64> = BTreeMap::new();
    for d in &survey.deleted_open {
        let slot = by_proc
            .entry((d.pid, d.process.clone(), d.unit.clone()))
            .or_default();
        *slot = slot.saturating_add(d.bytes);
    }
    for ((pid, process, unit), bytes) in by_proc {
        if bytes < DELETED_OPEN_MIN_BYTES {
            continue;
        }
        let runner = unit
            .as_deref()
            .filter(|u| crate::log_guard_root::is_runner_unit(u));
        let actions: Vec<LogAction> = runner
            .map(|u| LogAction::RestartIdleRunner { unit: u.to_owned() })
            .into_iter()
            .collect();
        let busy = if runner.is_some() && !survey.running_tasks.is_empty() {
            format!(
                "; it is running {}, so it restarts once idle",
                survey.running_tasks.join(", ")
            )
        } else {
            String::new()
        };
        out.push(LogFinding {
            kind: LogFindingKind::DeletedOpenFiles,
            subject: format!("{process} ({pid})"),
            bytes,
            title: format!("{process} holds {} of deleted files open", gb(bytes)),
            cause: format!(
                "{process} (pid {pid}) keeps {} of deleted files open, which df counts and du does not; the space returns when it closes them or restarts{busy}",
                gb(bytes)
            ),
            actions,
        });
    }
}

fn cache_findings(survey: &LogSurvey, l: &Limits, out: &mut Vec<LogFinding>) {
    for c in &survey.act_caches {
        out.push(LogFinding {
            kind: LogFindingKind::ActCacheStale,
            subject: c.dir.clone(),
            bytes: c.bytes,
            title: format!("The act cache holds {} of stale entries", gb(c.bytes)),
            cause: format!(
                "{} has {} file(s) older than {}h",
                c.dir, c.files, l.act_cache_hours
            ),
            actions: vec![LogAction::PruneActCache {
                dir: c.dir.clone(),
                max_age_hours: l.act_cache_hours,
            }],
        });
    }
}

#[must_use]
pub fn findings(
    survey: &LogSurvey,
    declared: &[contract::app_logs::DeclaredAppLog],
    cfg: &DiskGuardConfig,
) -> Vec<LogFinding> {
    let l = Limits::of(cfg);
    let mut out = Vec::new();
    engine_findings(survey, &l, &mut out);
    container_findings(survey, &l, &mut out);
    journal_findings(survey, &l, &mut out);
    file_findings(survey, &l, &mut out);
    app_findings(survey, declared, &l, &mut out);
    deleted_findings(survey, &mut out);
    cache_findings(survey, &l, &mut out);
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.key().cmp(&b.key())));
    out
}

#[must_use]
pub fn auto_actions(findings: &[LogFinding]) -> Vec<LogAction> {
    ordered(
        findings
            .iter()
            .flat_map(|f| f.actions.iter())
            .filter(|a| !a.is_disruptive())
            .cloned()
            .collect(),
    )
}

fn ordered(mut actions: Vec<LogAction>) -> Vec<LogAction> {
    actions.sort_by_key(LogAction::phase);
    actions.dedup();
    actions
}

fn runner_act_caches() -> Vec<String> {
    let home = crate::ci_runner::runner_home();
    crate::ci_runner::config_dirs(files::ops::orca_home().as_deref())
        .iter()
        .filter(|d| d.join(".runner").is_file())
        .filter_map(|d| {
            let raw = std::fs::read_to_string(d.join("config.yaml")).unwrap_or_default();
            crate::ci_runner::cache_dir(&raw, home.as_deref())
                .ok()
                .flatten()
        })
        .map(|p| p.display().to_string())
        .collect()
}

fn survey_request(
    cfg: &DiskGuardConfig,
    declared: &[contract::app_logs::DeclaredAppLog],
) -> LogSurveyRequest {
    LogSurveyRequest {
        container_logs: Vec::new(),
        app_paths: declared
            .iter()
            .flat_map(|d| {
                d.source.paths.iter().map(|p| AppLogPath {
                    app: d.source.app.clone(),
                    path: p.clone(),
                })
            })
            .collect(),
        act_caches: runner_act_caches(),
        act_cache_max_age_secs: cfg.act_cache_max_age_hours().saturating_mul(HOUR_SECS),
        unrotated_min_bytes: cfg.unrotated_min_mb().saturating_mul(MIB),
    }
}

struct RuntimeView {
    engines: Vec<EngineSurvey>,
    logs: Vec<ContainerLogRef>,
    recreatable: Vec<RuntimeKind>,
    running_tasks: Vec<String>,
}

fn adapter_for(runtime: RuntimeKind) -> Option<std::sync::Arc<dyn RuntimeAdapter>> {
    containers::registered_adapters()
        .into_iter()
        .find(|a| a.kind() == runtime && a.supports_engine_log_policy())
}

async fn runtime_view() -> RuntimeView {
    let mut view = RuntimeView {
        engines: Vec::new(),
        logs: Vec::new(),
        recreatable: Vec::new(),
        running_tasks: Vec::new(),
    };
    for a in containers::registered_adapters() {
        if let Ok(listed) = a.list(&ListFilter::default()).await {
            view.running_tasks.extend(
                listed
                    .into_iter()
                    .filter(|c| c.state == ContainerState::Running)
                    .map(|c| c.name)
                    .filter(|n| n.trim_start_matches('/').starts_with(RUNNER_TASK_PREFIX)),
            );
        }
        if !a.supports_engine_log_policy() {
            continue;
        }
        let runtime = a.kind();
        if a.supports_container_recreate() {
            view.recreatable.push(runtime);
        }
        match a.engine_log_policy().await {
            Ok(p) => view.engines.push(EngineSurvey {
                runtime,
                bounded: p.bounded,
                detail: p.detail,
            }),
            Err(e) => tracing::debug!("{} engine log policy: {e}", runtime.as_str()),
        }
        if let Ok(files) = a.container_log_files().await {
            view.logs.extend(
                files
                    .into_iter()
                    .map(|file| ContainerLogRef { runtime, file }),
            );
        }
    }
    view
}

pub async fn audit(cfg: &DiskGuardConfig) -> LogAudit {
    let host = system::host_identity::display_hostname().to_owned();
    if !cfg!(target_os = "linux") {
        return LogAudit {
            host,
            ..LogAudit::default()
        };
    }
    let declared = contract::app_logs::sources().await;
    let view = runtime_view().await;
    let mut request = {
        let (cfg, declared) = (cfg.clone(), declared.clone());
        tokio::task::spawn_blocking(move || survey_request(&cfg, &declared))
            .await
            .unwrap_or_default()
    };
    request.container_logs = view.logs;
    let result = crate::autofs::run_privileged(&PrivilegedOp::LogSurvey { request }).await;
    match result.log_survey {
        Some(mut survey) if result.errors.is_empty() => {
            survey.engines = view.engines;
            survey.recreatable = view.recreatable;
            survey.running_tasks = view.running_tasks;
            LogAudit {
                host,
                findings: findings(&survey, &declared, cfg),
                errors: Vec::new(),
            }
        }
        Some(_) | None => LogAudit {
            host,
            findings: Vec::new(),
            errors: if result.errors.is_empty() {
                vec!["the storage-apply helper returned no survey".to_owned()]
            } else {
                result.errors
            },
        },
    }
}

const fn repaired(action: LogAction, outcome: LogRepairOutcome, detail: String) -> LogRepairItem {
    LogRepairItem {
        action,
        outcome,
        freed_bytes: 0,
        detail,
    }
}

async fn set_engine_policy(
    runtime: RuntimeKind,
    max_size_mb: u64,
    max_files: u64,
    restart: bool,
) -> Result<String, String> {
    let adapter = adapter_for(runtime)
        .ok_or_else(|| format!("no {} adapter sets an engine log policy", runtime.as_str()))?;
    adapter
        .set_engine_log_policy(&EngineLogPolicySetArg {
            max_size_mb,
            max_files,
            restart,
            dry_run: false,
        })
        .await
        .map(|c| c.detail)
        .map_err(|e| e.to_string())
}

async fn recreate_container(runtime: RuntimeKind, id: &str) -> Result<String, String> {
    let adapter = containers::registered_adapters()
        .into_iter()
        .find(|a| a.kind() == runtime && a.supports_container_recreate())
        .ok_or_else(|| format!("no {} adapter recreates containers", runtime.as_str()))?;
    adapter
        .recreate(id)
        .await
        .map(|()| "recreated with the bounded log options".to_owned())
        .map_err(|e| e.to_string())
}

async fn app_level(provider: &str, app: &str, level: &str) -> Result<String, String> {
    let args = contract::app_logs::AppLogLevelArgs {
        app: app.to_owned(),
        level: level.to_owned(),
    };
    match contract::app_logs::set_level(provider, args).await {
        Ok(o) if o.ok => Ok(o.message),
        Ok(o) => Err(o.message),
        Err(e) => Err(format!("{e:#}")),
    }
}

async fn run_seam_action(action: LogAction) -> LogRepairItem {
    let result = match &action {
        LogAction::SetEngineLogDefaults {
            runtime,
            max_size_mb,
            max_files,
        } => set_engine_policy(*runtime, *max_size_mb, *max_files, false).await,
        LogAction::RestartEngine {
            runtime,
            max_size_mb,
            max_files,
        } => set_engine_policy(*runtime, *max_size_mb, *max_files, true).await,
        LogAction::RecreateContainer { runtime, id, .. } => recreate_container(*runtime, id).await,
        LogAction::LowerAppLogLevel {
            provider,
            app,
            level,
        } => app_level(provider, app, level).await,
        LogAction::TruncateContainerLog { .. }
        | LogAction::CapJournal { .. }
        | LogAction::VacuumJournal { .. }
        | LogAction::RotateLogs { .. }
        | LogAction::PruneActCache { .. }
        | LogAction::RestartIdleRunner { .. } => Err("runs as root".to_owned()),
    };
    match result {
        Ok(detail) => repaired(action, LogRepairOutcome::Done, detail),
        Err(detail) => repaired(action, LogRepairOutcome::Failed, detail),
    }
}

async fn run_root_batch(batch: Vec<LogAction>, items: &mut Vec<LogRepairItem>) {
    if batch.is_empty() {
        return;
    }
    let busy = runtime_view().await.running_tasks;
    let (blocked, run): (Vec<LogAction>, Vec<LogAction>) = batch
        .into_iter()
        .partition(|a| matches!(a, LogAction::RestartIdleRunner { .. }) && !busy.is_empty());
    items.extend(blocked.into_iter().map(|a| {
        repaired(
            a,
            LogRepairOutcome::Skipped,
            format!(
                "the runner is busy with {}; it restarts once idle",
                busy.join(", ")
            ),
        )
    }));
    if run.is_empty() {
        return;
    }
    let result = crate::autofs::run_privileged(&PrivilegedOp::LogRepair {
        actions: run.clone(),
    })
    .await;
    if result.log_repair.is_empty() {
        let detail = result.errors.join("; ");
        items.extend(
            run.into_iter()
                .map(|a| repaired(a, LogRepairOutcome::Failed, detail.clone())),
        );
    } else {
        items.extend(result.log_repair);
    }
}

pub async fn repair(actions: Vec<LogAction>) -> LogRepairReport {
    let mut items = Vec::new();
    let mut batch = Vec::new();
    for action in ordered(actions) {
        if action.through_seam() {
            run_root_batch(std::mem::take(&mut batch), &mut items).await;
            items.push(run_seam_action(action).await);
        } else {
            batch.push(action);
        }
    }
    run_root_batch(batch, &mut items).await;
    LogRepairReport {
        freed_bytes: items.iter().map(|i| i.freed_bytes).sum(),
        items,
    }
}

#[must_use]
pub fn fill_rate_per_hour(prev_avail: u64, avail: u64, elapsed_secs: u64, prev_rate: u64) -> u64 {
    if elapsed_secs == 0 {
        return prev_rate;
    }
    let lost = prev_avail.saturating_sub(avail);
    let now = u64::try_from(u128::from(lost) * u128::from(HOUR_SECS) / u128::from(elapsed_secs))
        .unwrap_or(u64::MAX);
    prev_rate.saturating_mul(3).saturating_add(now) / 4
}

#[must_use]
pub fn hours_to_full(avail: u64, rate_per_hour: u64) -> Option<u64> {
    (rate_per_hour > 0).then(|| avail / rate_per_hour)
}

#[must_use]
pub fn is_measured_filesystem(fs: &str, read_only: bool) -> bool {
    !read_only && !matches!(fs, "composefs" | "squashfs" | "erofs" | "iso9660")
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug)]
pub struct DiskLogsAuditArgs {}

#[orca_tool(
    id = "01a2b640-afa9-7812-be61-402aec2b5a80",
    domain = "disk.logs",
    verb = "audit",
    role = "admin",
    description = "Report runaway logs and disk growth on this system: container logs over `containerLogMaxMb` or created without a size bound and engines with no bounded log default, both as each container runtime adapter reports them (`engine_log_policy`, `container_log_files`), journald with no SystemMaxUse or over its cap, `/var/log` files no logrotate rule covers, app logs plugins declare through the `app_logs` seam (size and verbose levels), processes holding deleted files open (the gap between df and du), and act_runner cache entries older than `actCacheMaxAgeHours`. Each finding names its cause and the pinned repairs `disk.logs.repair` would plan. Host reads run as root through `orca admin storage-apply`; nothing changes."
)]
async fn disk_logs_audit(
    _args: DiskLogsAuditArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<LogAudit> {
    let cfg = tokio::task::spawn_blocking(crate::disk_guard::load).await?;
    Ok(audit(&cfg).await)
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct DiskLogsRepairArgs {
    #[arg(long = "action", value_parser = parse_action)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[orca(
        description = "The exact repairs a dry run pinned. Without actions the verb audits and plans every repair the findings name; `plan.apply` replays them."
    )]
    pub actions: Vec<LogAction>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DiskLogsRepairOutput {
    Plan(Box<ExecutionPlan>),
    Report(LogRepairReport),
}

fn plan(args: &DiskLogsRepairArgs) -> anyhow::Result<ExecutionPlan> {
    let host = system::host_identity::display_hostname();
    let inputs: contract::JsonAny = serde_json::to_value(args)?.into();
    let changes = args.actions.iter().map(LogAction::change).collect();
    let plan = ExecutionPlan::generic(REPAIR_TOOL, inputs.clone());
    Ok(if args.actions.is_empty() {
        plan.detailed(format!("No log repairs needed on {host}"), changes)
            .refuse(host, "no runaway logs right now")
    } else {
        plan.detailed(
            format!("{} log repair(s) on {host}", args.actions.len()),
            changes,
        )
    }
    .replaying(inputs))
}

#[orca_tool(
    id = "01a2b640-afaa-7b92-b438-400de492c954",
    domain = "disk.logs",
    verb = "repair",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Plan, then apply, repairs for runaway logs on this system: set the engine's log default (`logMaxSizeMb` x `logMaxFiles`) and restart the engine through its runtime adapter, truncate oversized container logs in place without stopping the container, recreate containers through their runtime adapter so they take the bounded options, cap and vacuum journald, add logrotate coverage for unrotated `/var/log` files, lower a verbose app's log level through its `app_logs` provider, prune act_runner cache entries by age, and restart a runner holding deleted files open only while no `GITEA-ACTIONS-TASK-*` container runs. Without pinned actions the verb only plans; `plan.apply` replays exactly the pinned actions, and host repairs are re-checked as root."
)]
async fn disk_logs_repair(
    args: DiskLogsRepairArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<DiskLogsRepairOutput> {
    if args.actions.is_empty() {
        let cfg = tokio::task::spawn_blocking(crate::disk_guard::load).await?;
        let found = audit(&cfg).await;
        if let Some(e) = found.errors.first() {
            anyhow::bail!("log survey failed: {e}");
        }
        let actions = ordered(found.findings.into_iter().flat_map(|f| f.actions).collect());
        return Ok(DiskLogsRepairOutput::Plan(Box::new(plan(
            &DiskLogsRepairArgs { actions },
        )?)));
    }
    if ctx.dry_run() {
        return Ok(DiskLogsRepairOutput::Plan(Box::new(plan(&args)?)));
    }
    Ok(DiskLogsRepairOutput::Report(repair(args.actions).await))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(name: &str, bytes: u64, bounded: bool) -> ContainerLog {
        ContainerLog {
            runtime: RuntimeKind::Docker,
            id: "a".repeat(64),
            name: name.to_owned(),
            path: format!(
                "/var/lib/docker/containers/{0}/{0}-json.log",
                "a".repeat(64)
            ),
            bytes,
            bounded,
        }
    }

    #[test]
    fn the_bazarr_incident_plans_defaults_truncation_and_recreate() {
        let survey = LogSurvey {
            engines: vec![EngineSurvey {
                runtime: RuntimeKind::Docker,
                bounded: false,
                detail: "no driver".into(),
            }],
            containers: vec![
                container("bazarr", 84 * GIB, false),
                container("ok", MIB, true),
            ],
            recreatable: vec![RuntimeKind::Docker],
            ..LogSurvey::default()
        };
        let f = findings(&survey, &[], &DiskGuardConfig::default());
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].kind, LogFindingKind::ContainerLogLarge);
        assert!(matches!(
            f[0].actions[0],
            LogAction::TruncateContainerLog { .. }
        ));
        assert!(matches!(
            f[0].actions[1],
            LogAction::RecreateContainer { .. }
        ));
        assert_eq!(f[1].kind, LogFindingKind::EngineLogDefaultsMissing);
        let auto = auto_actions(&f);
        assert!(auto.iter().all(|a| !a.is_disruptive()));
        let all = ordered(f.iter().flat_map(|x| x.actions.clone()).collect());
        assert!(matches!(
            all[0],
            LogAction::SetEngineLogDefaults {
                max_size_mb: 50,
                max_files: 3,
                ..
            }
        ));
        assert!(matches!(
            all.last(),
            Some(LogAction::RecreateContainer { .. })
        ));
    }

    #[test]
    fn an_uncapped_journal_is_capped_and_vacuumed_when_over() {
        let survey = LogSurvey {
            journal: Some(JournalSurvey {
                bytes: 4 * GIB,
                max_use: None,
            }),
            ..LogSurvey::default()
        };
        let f = findings(&survey, &[], &DiskGuardConfig::default());
        assert_eq!(f[0].kind, LogFindingKind::JournalUncapped);
        assert_eq!(f[0].actions.len(), 2);
        let capped = LogSurvey {
            journal: Some(JournalSurvey {
                bytes: 100 * MIB,
                max_use: Some("1G".into()),
            }),
            ..LogSurvey::default()
        };
        assert!(findings(&capped, &[], &DiskGuardConfig::default()).is_empty());
    }

    #[test]
    fn a_runner_holding_deleted_files_restarts_only_through_the_idle_action() {
        let survey = LogSurvey {
            deleted_open: vec![DeletedOpen {
                pid: 7,
                process: "act_runner".into(),
                unit: Some("act_runner.service".into()),
                path: "/tmp/job".into(),
                bytes: 21 * GIB,
            }],
            running_tasks: vec!["GITEA-ACTIONS-TASK-1".into()],
            ..LogSurvey::default()
        };
        let f = findings(&survey, &[], &DiskGuardConfig::default());
        assert_eq!(f[0].kind, LogFindingKind::DeletedOpenFiles);
        assert!(f[0].cause.contains("df counts and du does not"));
        assert!(f[0].cause.contains("restarts once idle"));
        assert_eq!(
            f[0].actions,
            vec![LogAction::RestartIdleRunner {
                unit: "act_runner.service".into()
            }]
        );
    }

    #[test]
    fn a_debug_app_gets_its_level_lowered_through_its_provider() {
        let declared = vec![contract::app_logs::DeclaredAppLog {
            provider: "bazarr".into(),
            source: contract::app_logs::AppLogSource {
                app: "bazarr".into(),
                paths: vec!["/srv/bazarr/log".into()],
                level: Some("DEBUG".into()),
                quiet_level: Some("info".into()),
            },
        }];
        let f = findings(
            &LogSurvey::default(),
            &declared,
            &DiskGuardConfig::default(),
        );
        assert_eq!(f[0].kind, LogFindingKind::AppLogVerbose);
        assert!(
            matches!(&f[0].actions[0], LogAction::LowerAppLogLevel { level, .. } if level == "info")
        );
    }

    #[test]
    fn sizes_parse_with_systemd_suffixes() {
        assert_eq!(parse_size("1G"), Some(GIB));
        assert_eq!(parse_size("500M"), Some(500 * MIB));
        assert_eq!(parse_size("12"), Some(12));
        assert_eq!(parse_size("x"), None);
    }

    #[test]
    fn growth_predicts_hours_to_full() {
        let rate = fill_rate_per_hour(100 * GIB, 90 * GIB, HOUR_SECS, 0);
        assert_eq!(rate, 10 * GIB / 4);
        let rate = fill_rate_per_hour(90 * GIB, 80 * GIB, HOUR_SECS, 10 * GIB);
        assert_eq!(rate, 10 * GIB);
        assert_eq!(hours_to_full(80 * GIB, rate), Some(8));
        assert_eq!(hours_to_full(80 * GIB, 0), None);
        assert_eq!(fill_rate_per_hour(10, 20, 60, 0), 0);
    }

    #[test]
    fn read_only_and_image_roots_are_not_measured() {
        assert!(!is_measured_filesystem("composefs", false));
        assert!(!is_measured_filesystem("overlay", true));
        assert!(is_measured_filesystem("btrfs", false));
    }

    #[test]
    fn a_plan_pins_its_actions_as_the_replayed_args() {
        let args = DiskLogsRepairArgs {
            actions: vec![LogAction::VacuumJournal { max_use_mb: 1024 }],
        };
        let p = plan(&args).unwrap();
        assert_eq!(p.changes.len(), 1);
        let replay: DiskLogsRepairArgs = serde_json::from_value(p.replay.unwrap().0).unwrap();
        assert_eq!(replay.actions, args.actions);
        assert_eq!(
            plan(&DiskLogsRepairArgs::default()).unwrap().refusals.len(),
            1
        );
    }
}
