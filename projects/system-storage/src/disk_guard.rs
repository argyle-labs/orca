use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use contract::plan::{ExecutionPlan, PlannedChange};
use derive_tool::orca_tool;
use system::host::DiskTone;
use system::policy_scope::{Scope, ScopeWrite, member_classes, trusted_by_name, writer_is_admin};

use crate::storage_quota::{
    self, ClassBudget, EvictionOutcome, PathClass, QuotaConfig, StorageQuotaEnforceOutput,
};

pub const CONFIG_NOUN: &str = "disk.guard";
pub const CLEANUP_TOOL: &str = "disk.cleanup";

const GIB: u64 = 1024 * 1024 * 1024;
const DAY_SECS: u64 = 86_400;
const MAX_FREE_PCT: u8 = 90;
const DEFAULT_WARN_FREE_PCT: u8 = 15;
const DEFAULT_WARN_FREE_GB: u64 = 30;
const DEFAULT_CRIT_FREE_PCT: u8 = 5;
const DEFAULT_CRIT_FREE_GB: u64 = 10;
const DEFAULT_IDLE_DAYS: u64 = 7;
const DEFAULT_CI_CACHE_BUDGET_GB: u64 = 40;
const DEFAULT_SCCACHE_BUDGET_GB: u64 = 20;
const DEFAULT_CONTAINER_LOG_MAX_MB: u64 = 200;
const DEFAULT_LOG_MAX_SIZE_MB: u64 = 50;
const DEFAULT_LOG_MAX_FILES: u64 = 3;
const DEFAULT_JOURNAL_MAX_MB: u64 = 1024;
const DEFAULT_UNROTATED_MIN_MB: u64 = 100;
const DEFAULT_APP_LOG_MAX_MB: u64 = 1024;
const DEFAULT_ACT_CACHE_MAX_AGE_HOURS: u64 = 24;
const DEFAULT_FILL_HORIZON_HOURS: u64 = 24;
const DEFAULT_DEV_ROOT: &str = "~/code";
const WALK_DEPTH: usize = 5;
const NEVER_DESCEND: &[&str] = &["target", "node_modules", ".git"];
const NEVER_TOUCH: &[&str] = &[".lima", ".colima", ".docker", ".orbstack", ".vagrant.d"];
const BUILD_PROCESSES: &[&str] = &[
    "cargo",
    "rustc",
    "clippy-driver",
    "rust-analyzer",
    "cargo-nextest",
    "xcodebuild",
    "gradle",
];
const BUILD_DIRS: &[&str] = &["target", "node_modules", ".build"];
const MAX_PINNED_ITEMS: usize = 200;

#[cfg(target_os = "macos")]
mod defaults {
    pub(super) const CI_CACHE: &str = "~/Library/Caches/orca-ci";
    pub(super) const SCCACHE: &str = "~/Library/Caches/Mozilla.sccache";
    pub(super) const GO_CACHE: &str = "~/Library/Caches/go-build";
    pub(super) const PNPM_STORE: &str = "~/Library/pnpm/store";
}

#[cfg(not(target_os = "macos"))]
mod defaults {
    pub(super) const CI_CACHE: &str = "~/.cache/orca-ci";
    pub(super) const SCCACHE: &str = "~/.cache/sccache";
    pub(super) const GO_CACHE: &str = "~/.cache/go-build";
    pub(super) const PNPM_STORE: &str = "~/.local/share/pnpm/store";
}

const NPM_CACHE: &str = "~/.npm/_cacache";

#[derive::orca_struct(args, eq)]
#[orca(default)]
pub struct DiskGuardConfig {
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(description = "Warn when a volume has less than this percent free. Default 15.")]
    pub warn_free_pct: Option<u8>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(description = "Warn when a volume has less than this many GB free. Default 30.")]
    pub warn_free_gb: Option<u64>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(description = "Critical when a volume has less than this percent free. Default 5.")]
    pub crit_free_pct: Option<u8>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(description = "Critical when a volume has less than this many GB free. Default 10.")]
    pub crit_free_gb: Option<u64>,
    #[arg(long = "dev-root")]
    #[orca(skip_if = "Vec::is_empty")]
    #[orca(
        description = "Directories searched for Rust `target/` dirs and git worktrees. Default `~/code`. Each must lie strictly inside the home directory."
    )]
    pub dev_roots: Vec<String>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(description = "A `target/` build untouched this many days is removable. Default 7.")]
    pub idle_days: Option<u64>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(
        description = "CI slot cache root. Default `~/Library/Caches/orca-ci` on macOS, `~/.cache/orca-ci` elsewhere."
    )]
    pub ci_cache: Option<String>,
    #[arg(long = "ci-cache-root")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[orca(
        description = "Extra CI slot cache roots, absolute paths that may lie outside the home directory (e.g. a runner's dedicated cache volume). Used by the `ci-cache` class only; system directories are refused."
    )]
    pub ci_cache_roots: Vec<String>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(
        description = "Size budget of the CI slot cache in GB; slots beyond it go oldest first. Default 40."
    )]
    pub ci_cache_budget_gb: Option<u64>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(description = "sccache directory. Default sccache's own per-OS location.")]
    pub sccache_dir: Option<String>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(description = "sccache is trimmed oldest first down to this many GB. Default 20.")]
    pub sccache_budget_gb: Option<u64>,
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(
        description = "Apply the safe cleanup classes on its own when a volume turns critical. Default false: the cleanup is offered and an operator approves it."
    )]
    pub auto_cleanup: Option<bool>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Prune the `ci-cache` class to its budget every hour, skipping locked slots, and notify what it freed. Default false."
    )]
    pub ci_cache_auto_prune: Option<bool>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "A container log larger than this many MB is truncated in place. Default 200."
    )]
    pub container_log_max_mb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Engine and logrotate rotation size in MB. Default 50.")]
    pub log_max_size_mb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Rotated log files kept. Default 3.")]
    pub log_max_files: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "journald SystemMaxUse and vacuum target in MB. Default 1024.")]
    pub journal_max_mb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "A `/var/log` file no logrotate rule covers is reported above this many MB. Default 100."
    )]
    pub unrotated_min_mb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "A plugin-declared app log location larger than this many MB is reported. Default 1024."
    )]
    pub app_log_max_mb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "act_runner cache entries older than this many hours are pruned. Default 24."
    )]
    pub act_cache_max_age_hours: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Flag a volume whose growth rate fills it within this many hours. Default 24."
    )]
    pub fill_horizon_hours: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Apply the non-disruptive log repairs on their own (truncate, engine defaults, journald cap and vacuum, logrotate, act cache, idle runner restart). Default false: repairs are planned and an operator approves them. Engine restarts and container recreates always ask."
    )]
    pub auto_log_repair: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thresholds {
    pub warn_free_pct: u8,
    pub warn_free_bytes: u64,
    pub crit_free_pct: u8,
    pub crit_free_bytes: u64,
}

impl Thresholds {
    #[must_use]
    pub fn tone(&self, total: u64, avail: u64) -> DiskTone {
        let below = |pct: u8, bytes: u64| {
            avail < bytes || u128::from(avail) * 100 < u128::from(total) * u128::from(pct)
        };
        if below(self.crit_free_pct, self.crit_free_bytes) {
            DiskTone::Critical
        } else if below(self.warn_free_pct, self.warn_free_bytes) {
            DiskTone::Warn
        } else {
            DiskTone::Ok
        }
    }

    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "warn below {}% or {} GB free, critical below {}% or {} GB",
            self.warn_free_pct,
            self.warn_free_bytes / GIB,
            self.crit_free_pct,
            self.crit_free_bytes / GIB
        )
    }
}

impl DiskGuardConfig {
    #[must_use]
    pub fn thresholds(&self) -> Thresholds {
        Thresholds {
            warn_free_pct: self
                .warn_free_pct
                .unwrap_or(DEFAULT_WARN_FREE_PCT)
                .min(MAX_FREE_PCT),
            warn_free_bytes: self
                .warn_free_gb
                .unwrap_or(DEFAULT_WARN_FREE_GB)
                .saturating_mul(GIB),
            crit_free_pct: self
                .crit_free_pct
                .unwrap_or(DEFAULT_CRIT_FREE_PCT)
                .min(MAX_FREE_PCT),
            crit_free_bytes: self
                .crit_free_gb
                .unwrap_or(DEFAULT_CRIT_FREE_GB)
                .saturating_mul(GIB),
        }
    }

    #[must_use]
    pub fn auto_cleanup(&self) -> bool {
        self.auto_cleanup.unwrap_or(false)
    }

    #[must_use]
    pub fn ci_cache_auto_prune(&self) -> bool {
        self.ci_cache_auto_prune.unwrap_or(false)
    }

    #[must_use]
    pub fn container_log_max_mb(&self) -> u64 {
        self.container_log_max_mb
            .unwrap_or(DEFAULT_CONTAINER_LOG_MAX_MB)
            .max(1)
    }

    #[must_use]
    pub fn log_max_size_mb(&self) -> u64 {
        self.log_max_size_mb
            .unwrap_or(DEFAULT_LOG_MAX_SIZE_MB)
            .max(1)
    }

    #[must_use]
    pub fn log_max_files(&self) -> u64 {
        self.log_max_files.unwrap_or(DEFAULT_LOG_MAX_FILES).max(1)
    }

    #[must_use]
    pub fn journal_max_mb(&self) -> u64 {
        self.journal_max_mb.unwrap_or(DEFAULT_JOURNAL_MAX_MB).max(1)
    }

    #[must_use]
    pub fn unrotated_min_mb(&self) -> u64 {
        self.unrotated_min_mb
            .unwrap_or(DEFAULT_UNROTATED_MIN_MB)
            .max(1)
    }

    #[must_use]
    pub fn app_log_max_mb(&self) -> u64 {
        self.app_log_max_mb.unwrap_or(DEFAULT_APP_LOG_MAX_MB).max(1)
    }

    #[must_use]
    pub fn act_cache_max_age_hours(&self) -> u64 {
        self.act_cache_max_age_hours
            .unwrap_or(DEFAULT_ACT_CACHE_MAX_AGE_HOURS)
            .max(1)
    }

    #[must_use]
    pub fn fill_horizon_hours(&self) -> u64 {
        self.fill_horizon_hours
            .unwrap_or(DEFAULT_FILL_HORIZON_HOURS)
            .max(1)
    }

    #[must_use]
    pub fn auto_log_repair(&self) -> bool {
        self.auto_log_repair.unwrap_or(false)
    }

    fn dev_roots(&self) -> Vec<String> {
        if self.dev_roots.is_empty() {
            vec![DEFAULT_DEV_ROOT.to_owned()]
        } else {
            self.dev_roots.clone()
        }
    }

    fn idle_secs(&self) -> u64 {
        self.idle_days
            .unwrap_or(DEFAULT_IDLE_DAYS)
            .saturating_mul(DAY_SECS)
    }

    fn ci_cache(&self) -> &str {
        self.ci_cache.as_deref().unwrap_or(defaults::CI_CACHE)
    }

    fn sccache_dir(&self) -> &str {
        self.sccache_dir.as_deref().unwrap_or(defaults::SCCACHE)
    }
}

fn scope_preference(local: &str, classes: &[String]) -> Vec<String> {
    std::iter::once(Scope::Member(local.to_owned()).token())
        .chain(classes.iter().map(|c| Scope::Class(c.clone()).token()))
        .chain(std::iter::once(Scope::Fleet.token()))
        .collect()
}

fn pick(by_name: &HashMap<String, String>, preference: &[String]) -> DiskGuardConfig {
    preference
        .iter()
        .find_map(|name| by_name.get(name))
        .and_then(|json| {
            wire::stored::decode(CONFIG_NOUN, json)
                .map_err(|e| tracing::warn!("disk.guard config row is unreadable: {e}"))
                .ok()
        })
        .unwrap_or_default()
}

#[must_use]
pub fn load() -> DiskGuardConfig {
    let local = system::host_identity::machine_id().to_owned();
    let classes = member_classes(files::ops::orca_home().as_deref());
    let stored = db::pool::with_pooled_or_open(|conn| {
        let rows = db::config_store::list(conn, Some(CONFIG_NOUN), None)?;
        Ok(trusted_by_name(rows, &local, |w| writer_is_admin(conn, w)).0)
    });
    match stored {
        Ok(by_name) => pick(&by_name, &scope_preference(&local, &classes)),
        Err(e) => {
            tracing::warn!("disk.guard config read failed, using defaults: {e:#}");
            DiskGuardConfig::default()
        }
    }
}

fn check_ci_root(root: &Path, home: Option<&Path>) -> Result<(), &'static str> {
    if !root.is_absolute() {
        return Err("is not an absolute path");
    }
    storage_quota::check_base_structure(root.to_str().ok_or("is not valid UTF-8")?, home)?;
    if storage_quota::SYSTEM_DIRS
        .iter()
        .any(|s| root.starts_with(s))
    {
        return Err("lies under a system directory");
    }
    Ok(())
}

fn validate(cfg: &DiskGuardConfig, home: Option<&Path>) -> anyhow::Result<()> {
    for (name, pct) in [
        ("warnFreePct", cfg.warn_free_pct),
        ("critFreePct", cfg.crit_free_pct),
    ] {
        if let Some(p) = pct
            && p > MAX_FREE_PCT
        {
            anyhow::bail!("{name} {p} exceeds the maximum of {MAX_FREE_PCT}");
        }
    }
    let t = cfg.thresholds();
    if t.crit_free_pct > t.warn_free_pct || t.crit_free_bytes > t.warn_free_bytes {
        anyhow::bail!("critical thresholds must not exceed the warn thresholds");
    }
    let mut roots = cfg.dev_roots();
    roots.extend([cfg.ci_cache().to_owned(), cfg.sccache_dir().to_owned()]);
    for root in &roots {
        if let Err(reason) = storage_quota::check_base_structure(root, home) {
            anyhow::bail!("`{root}` {reason}");
        }
    }
    for root in &cfg.ci_cache_roots {
        if let Err(reason) = check_ci_root(Path::new(root), home) {
            anyhow::bail!("ciCacheRoots `{root}` {reason}");
        }
    }
    Ok(())
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct DiskGuardConfigUpsertArgs {
    #[arg(long)]
    #[orca(skip_if_none)]
    #[orca(
        description = "`fleet`, `class:<name>` or `member:<id>`; the most specific scope's row applies whole. Defaults to this member."
    )]
    pub scope: Option<String>,
    #[command(flatten)]
    #[orca(flatten)]
    pub config: DiskGuardConfig,
}

#[derive::orca_struct(no_clone)]
pub struct DiskGuardConfigUpsertOutput {
    pub scope: String,
    pub config: DiskGuardConfig,
    #[orca(skip_if_none)]
    pub warning: Option<String>,
}

#[orca_tool(
    id = "019b5c6e-0a41-7d2c-9b6e-3f1a8c2d4e51",
    domain = "disk.guard.config",
    verb = "upsert",
    role = "admin",
    description = "Replace the low-disk monitor and cleanup config at one scope: free-space thresholds, the dev roots searched for build output and worktrees, cache locations and budgets, and whether the safe cleanup classes may run on their own at critical level."
)]
fn disk_guard_config_upsert(
    args: DiskGuardConfigUpsertArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<DiskGuardConfigUpsertOutput> {
    let write = ScopeWrite::resolve(args.scope.as_deref())?;
    validate(
        &args.config,
        storage_quota::canonical_home(ctx.config.env.home.as_deref()).as_deref(),
    )?;
    let json = serde_json::to_string(&args.config)?;
    db::pool::with_pooled_or_open(|conn| write.store(conn, CONFIG_NOUN, &json, ctx).map(drop))?;
    Ok(DiskGuardConfigUpsertOutput {
        scope: write.scope.token(),
        config: args.config,
        warning: write.warning,
    })
}

#[derive::orca_struct(copy, eq, hash, ord, args, rename_all = "kebab-case")]
pub enum CleanupClass {
    RustTargets,
    CiCache,
    Sccache,
    GoCache,
    PackageCaches,
    Worktrees,
}

impl CleanupClass {
    pub const SAFE: [Self; 5] = [
        Self::RustTargets,
        Self::CiCache,
        Self::Sccache,
        Self::GoCache,
        Self::PackageCaches,
    ];

    const fn of(class: PathClass) -> Option<Self> {
        match class {
            PathClass::CargoTarget => Some(Self::RustTargets),
            PathClass::CiCache => Some(Self::CiCache),
            PathClass::Sccache => Some(Self::Sccache),
            PathClass::Tmp | PathClass::VmDisk => None,
        }
    }

    const fn path_class(self) -> Option<PathClass> {
        match self {
            Self::RustTargets => Some(PathClass::CargoTarget),
            Self::CiCache => Some(PathClass::CiCache),
            Self::Sccache => Some(PathClass::Sccache),
            Self::GoCache | Self::PackageCaches | Self::Worktrees => None,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::RustTargets => "Rust build output",
            Self::CiCache => "CI slot",
            Self::Sccache => "sccache shard",
            Self::GoCache => "Go build cache",
            Self::PackageCaches => "package cache",
            Self::Worktrees => "merged git worktree",
        }
    }
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum ItemKind {
    BuildOutput,
    GoCache,
    NpmCache,
    PnpmStore,
    Worktree,
}

impl ItemKind {
    const fn action(self) -> &'static str {
        match self {
            Self::BuildOutput => "delete",
            Self::GoCache => "run `go clean -cache`",
            Self::NpmCache => "run `npm cache clean --force`",
            Self::PnpmStore => "run `pnpm store prune`",
            Self::Worktree => "run `git worktree remove`",
        }
    }
}

#[derive::orca_struct(
    eq,
    description = "One removal a dry run pinned; executing re-checks it first."
)]
pub struct PinnedItem {
    pub class: CleanupClass,
    pub kind: ItemKind,
    pub path: String,
    pub bytes: u64,
    pub last_used_unix: u64,
    #[orca(optional)]
    pub repo: Option<String>,
    #[orca(optional)]
    pub branch: Option<String>,
    #[orca(optional, description = "The worktree branch head the plan saw.")]
    pub head: Option<String>,
    pub detail: String,
}

fn parse_item(s: &str) -> Result<PinnedItem, String> {
    serde_json::from_str(s).map_err(|e| format!("invalid item JSON: {e}"))
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct DiskCleanupArgs {
    #[arg(long = "class", value_enum)]
    #[orca(skip_if = "Vec::is_empty")]
    #[orca(
        description = "Which classes to plan; repeatable. Empty means every class except `worktrees`, which is planned only when named."
    )]
    pub classes: Vec<CleanupClass>,
    #[arg(long = "item", value_parser = parse_item)]
    #[orca(skip_if = "Vec::is_empty")]
    #[orca(
        description = "The exact items a dry run pinned. The plan fills these in and `plan.apply` replays them; without items the verb only plans."
    )]
    pub items: Vec<PinnedItem>,
}

impl DiskCleanupArgs {
    fn selected(&self) -> Vec<CleanupClass> {
        if self.classes.is_empty() {
            CleanupClass::SAFE.to_vec()
        } else {
            let mut c = self.classes.clone();
            c.sort_unstable();
            c.dedup();
            c
        }
    }
}

#[derive::orca_struct(copy, eq)]
pub enum CleanupOutcome {
    Removed,
    Skipped,
    Failed,
}

#[derive::orca_struct]
pub struct CleanupItem {
    pub class: CleanupClass,
    pub path: String,
    pub bytes: u64,
    pub outcome: CleanupOutcome,
    pub freed_bytes: u64,
    #[orca(optional)]
    pub detail: Option<String>,
}

#[derive::orca_struct(default)]
pub struct DiskCleanupReport {
    pub items: Vec<CleanupItem>,
    pub freed_bytes: u64,
}

#[derive::orca_struct(verbatim, no_clone)]
#[orca(untagged)]
pub enum DiskCleanupOutput {
    Plan(Box<ExecutionPlan>),
    Report(DiskCleanupReport),
}

#[derive(Clone, Debug)]
pub struct CleanupEnv {
    pub home: PathBuf,
    pub path: Option<OsString>,
}

impl CleanupEnv {
    #[must_use]
    pub fn from_ctx(ctx: &contract::ToolCtx) -> Option<Self> {
        Some(Self {
            home: storage_quota::canonical_home(ctx.config.env.home.as_deref())?,
            path: ctx.config.env.path.clone(),
        })
    }

    fn resolve(&self, raw: &str) -> Option<PathBuf> {
        let expanded = PathBuf::from(utils::path::expand_tilde(raw));
        let canon = std::fs::canonicalize(expanded).ok()?;
        (canon.starts_with(&self.home) && canon != self.home && !touches_vm(&canon))
            .then_some(canon)
    }

    fn resolve_ci_root(&self, raw: &str) -> Option<PathBuf> {
        let canon = std::fs::canonicalize(raw).ok()?;
        (check_ci_root(&canon, Some(&self.home)).is_ok() && !touches_vm(&canon)).then_some(canon)
    }

    fn ci_roots(&self, cfg: &DiskGuardConfig) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self.resolve(cfg.ci_cache()).into_iter().collect();
        for root in cfg
            .ci_cache_roots
            .iter()
            .filter_map(|r| self.resolve_ci_root(r))
        {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        roots
    }

    fn command(&self, program: &str) -> std::process::Command {
        let mut cmd = utils::command::new(program);
        if let Some(path) = &self.path {
            cmd.env("PATH", path);
        }
        for inherited in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            cmd.env_remove(inherited);
        }
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> Option<std::process::Output> {
        self.command("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()
    }

    fn git_ok(&self, dir: &Path, args: &[&str]) -> bool {
        self.git(dir, args).is_some_and(|o| o.status.success())
    }

    fn git_line(&self, dir: &Path, args: &[&str]) -> Option<String> {
        self.git(dir, args)
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    fn toplevel(&self, dir: &Path) -> Option<PathBuf> {
        self.git_line(dir, &["rev-parse", "--show-toplevel"])
            .and_then(|t| std::fs::canonicalize(t).ok())
    }

    fn status(&self, dir: &Path, ignored: bool) -> Option<String> {
        let args: &[&str] = if ignored {
            &["status", "--porcelain", "--ignored"]
        } else {
            &["status", "--porcelain"]
        };
        self.git(dir, args)
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    fn is_dirty(&self, dir: &Path) -> bool {
        self.status(dir, false).is_none_or(|s| !s.trim().is_empty())
    }
}

fn touches_vm(path: &Path) -> bool {
    path.components()
        .any(|c| NEVER_TOUCH.iter().any(|n| c.as_os_str() == *n))
}

fn is_plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

#[derive(Debug, Default)]
struct DevTree {
    targets: Vec<PathBuf>,
    repos: Vec<PathBuf>,
}

fn walk(dir: &Path, depth: usize, found: &mut DevTree) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    if dir.join(".git").is_dir() {
        found.repos.push(dir.to_path_buf());
    }
    for entry in rd.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        if touches_vm(&path) {
            continue;
        }
        if name == "target" && storage_quota::has_class_marker(PathClass::CargoTarget, &path) {
            found.targets.push(path);
            continue;
        }
        if depth > 0 && !NEVER_DESCEND.iter().any(|n| name == *n) {
            walk(&path, depth - 1, found);
        }
    }
}

fn discover(roots: &[PathBuf]) -> DevTree {
    let mut found = DevTree::default();
    for root in roots {
        walk(root, WALK_DEPTH, &mut found);
    }
    found.targets.sort();
    found.repos.sort();
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Proc {
    name: String,
    cwd: Option<PathBuf>,
    args: Vec<String>,
}

fn is_build_tool(name: &str, args: &[String]) -> bool {
    BUILD_PROCESSES.contains(&name) || (name == "java" && args.iter().any(|a| a.contains("gradle")))
}

fn processes(keep: impl Fn(&str, &[String]) -> bool) -> Vec<Proc> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, UpdateKind};
    let me = rustix::process::geteuid().as_raw();
    let mut sys = sysinfo::System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cwd(UpdateKind::Always)
            .with_cmd(UpdateKind::Always)
            .with_user(UpdateKind::Always),
    );
    sys.processes()
        .values()
        .filter(|p| p.user_id().is_some_and(|u| **u == me))
        .filter_map(|p| {
            let name = p.name().to_string_lossy().into_owned();
            let args: Vec<String> = p
                .cmd()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            keep(&name, &args).then(|| Proc {
                name,
                cwd: p.cwd().map(Path::to_path_buf),
                args,
            })
        })
        .collect()
}

fn arg_path(arg: &str) -> Option<&Path> {
    let value = arg.split_once('=').map_or(arg, |(_, v)| v);
    value.starts_with('/').then(|| Path::new(value))
}

fn uses(dir: &Path, procs: &[Proc]) -> bool {
    procs.iter().any(|p| {
        p.cwd.as_deref().is_some_and(|c| c.starts_with(dir))
            || p.args
                .iter()
                .filter_map(|a| arg_path(a))
                .any(|a| a.starts_with(dir))
    })
}

fn target_blocked(env: &CleanupEnv, target: &Path, procs: &[Proc]) -> Option<&'static str> {
    let owner = target.parent().unwrap_or(target);
    let top = env.toplevel(owner);
    let checkout = top.as_deref().unwrap_or(owner);
    if uses(checkout, procs) {
        return Some("a build process works in its checkout");
    }
    (top.is_some() && env.is_dirty(checkout)).then_some("its checkout has uncommitted changes")
}

fn now_unix() -> u64 {
    storage_quota::now_unix().unwrap_or(0)
}

fn ignored_keepers(porcelain: &str) -> Vec<String> {
    porcelain
        .lines()
        .filter_map(|l| l.strip_prefix("!! "))
        .filter(|p| {
            !Path::new(p.trim_end_matches('/'))
                .components()
                .any(|c| BUILD_DIRS.iter().any(|b| c.as_os_str() == *b))
        })
        .map(str::to_owned)
        .collect()
}

fn remote_base(env: &CleanupEnv, repo: &Path) -> Option<String> {
    env.git_line(repo, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"])
        .or_else(|| {
            ["refs/remotes/origin/main", "refs/remotes/origin/master"]
                .into_iter()
                .find(|r| env.git_ok(repo, &["rev-parse", "--verify", "--quiet", r]))
                .map(str::to_owned)
        })
}

struct WorktreeCheck<'a> {
    env: &'a CleanupEnv,
    roots: &'a [PathBuf],
    procs: &'a [Proc],
    idle_secs: u64,
    now: u64,
}

impl WorktreeCheck<'_> {
    fn check(&self, repo: &Path, path: &Path, branch: &str) -> Result<PinnedItem, String> {
        let env = self.env;
        if !is_plain_dir(path) {
            return Err("not a directory any more".into());
        }
        if !self.roots.iter().any(|r| path.starts_with(r) && path != r) || touches_vm(path) {
            return Err("outside the dev roots".into());
        }
        let base = remote_base(env, repo).ok_or("no remote default branch to compare with")?;
        let head = env
            .git_line(repo, &["rev-parse", "--verify", "--quiet", branch])
            .ok_or("branch is gone")?;
        let base_sha = env
            .git_line(repo, &["rev-parse", "--verify", "--quiet", &base])
            .ok_or("remote default branch is unreadable")?;
        if head == base_sha {
            return Err("branch tip is the remote default branch tip".into());
        }
        if !env.git_ok(repo, &["merge-base", "--is-ancestor", &head, &base]) {
            return Err(format!("not merged into {base}"));
        }
        let status = env.status(path, true).ok_or("git status failed")?;
        if status.lines().any(|l| !l.starts_with("!! ")) {
            return Err("uncommitted changes".into());
        }
        let keepers = ignored_keepers(&status);
        if !keepers.is_empty() {
            return Err(format!("holds ignored files: {}", keepers.join(", ")));
        }
        if uses(path, self.procs) {
            return Err("a build process works in it".into());
        }
        let committed: u64 = env
            .git_line(repo, &["log", "-1", "--format=%ct", &head])
            .and_then(|t| t.parse().ok())
            .unwrap_or(u64::MAX);
        let (bytes, newest) = storage_quota::tree_stat(path);
        let last = committed.max(newest);
        if self.now.saturating_sub(last) < self.idle_secs {
            return Err("touched within the idle window".into());
        }
        Ok(PinnedItem {
            class: CleanupClass::Worktrees,
            kind: ItemKind::Worktree,
            path: path.display().to_string(),
            bytes,
            last_used_unix: last,
            repo: Some(repo.display().to_string()),
            branch: Some(branch.to_owned()),
            detail: format!(
                "clean, and {} is merged into {}",
                branch.trim_start_matches("refs/heads/"),
                base.trim_start_matches("refs/remotes/")
            ),
            head: Some(head),
        })
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct WorktreeEntry {
    path: PathBuf,
    branch: Option<String>,
    pinned: bool,
}

fn parse_worktrees(porcelain: &str) -> Vec<WorktreeEntry> {
    let mut out = Vec::new();
    for block in porcelain.split("\n\n") {
        let mut entry = WorktreeEntry::default();
        for line in block.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                entry.path = PathBuf::from(p);
            } else if let Some(b) = line.strip_prefix("branch ") {
                entry.branch = Some(b.to_owned());
            } else if line.starts_with("locked") || line.starts_with("prunable") {
                entry.pinned = true;
            }
        }
        if !entry.path.as_os_str().is_empty() {
            out.push(entry);
        }
    }
    out
}

fn worktree_items(check: &WorktreeCheck<'_>, repos: &[PathBuf]) -> Vec<PinnedItem> {
    let mut out = Vec::new();
    for repo in repos {
        let Some(listing) = check
            .env
            .git(repo, &["worktree", "list", "--porcelain"])
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        else {
            continue;
        };
        for wt in parse_worktrees(&listing).into_iter().skip(1) {
            let Some(branch) = wt.branch.as_deref().filter(|_| !wt.pinned) else {
                continue;
            };
            let Ok(path) = std::fs::canonicalize(&wt.path) else {
                continue;
            };
            match check.check(repo, &path, branch) {
                Ok(item) => out.push(item),
                Err(why) => tracing::debug!("disk.cleanup keeps {}: {why}", path.display()),
            }
        }
    }
    out
}

fn cache_items(classes: &[CleanupClass], env: &CleanupEnv) -> Vec<PinnedItem> {
    [
        (CleanupClass::GoCache, ItemKind::GoCache, defaults::GO_CACHE),
        (CleanupClass::PackageCaches, ItemKind::NpmCache, NPM_CACHE),
        (
            CleanupClass::PackageCaches,
            ItemKind::PnpmStore,
            defaults::PNPM_STORE,
        ),
    ]
    .into_iter()
    .filter(|(class, _, _)| classes.contains(class))
    .filter_map(|(class, kind, raw)| {
        let path = env.resolve(raw).filter(|p| is_plain_dir(p))?;
        let (bytes, newest) = storage_quota::tree_stat(&path);
        (bytes > 0).then(|| PinnedItem {
            class,
            kind,
            path: path.display().to_string(),
            bytes,
            last_used_unix: newest,
            repo: None,
            branch: None,
            head: None,
            detail: if kind == ItemKind::PnpmStore {
                "prune removes only packages no project references; this is the store's whole size"
                    .to_owned()
            } else {
                "the cache is emptied".to_owned()
            },
        })
    })
    .collect()
}

fn escape(path: &Path) -> String {
    glob::Pattern::escape(&path.to_string_lossy())
}

fn quota_config(
    classes: &[CleanupClass],
    cfg: &DiskGuardConfig,
    env: &CleanupEnv,
    roots: &[PathBuf],
    targets: &[PathBuf],
) -> Option<QuotaConfig> {
    let mut bases: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let mut budgets = Vec::new();
    if classes.contains(&CleanupClass::RustTargets) && !targets.is_empty() {
        budgets.push(ClassBudget {
            class: PathClass::CargoTarget,
            budget_bytes: u64::MAX,
            roots: targets.iter().map(|t| escape(t)).collect(),
            max_age_secs: Some(cfg.idle_secs()),
        });
    }
    let ci_roots = if classes.contains(&CleanupClass::CiCache) {
        env.ci_roots(cfg)
    } else {
        Vec::new()
    };
    if !ci_roots.is_empty() {
        budgets.push(ClassBudget {
            class: PathClass::CiCache,
            budget_bytes: cfg
                .ci_cache_budget_gb
                .unwrap_or(DEFAULT_CI_CACHE_BUDGET_GB)
                .saturating_mul(GIB),
            roots: ci_roots
                .iter()
                .map(|ci| format!("{}/target/*/*", escape(ci)))
                .collect(),
            max_age_secs: None,
        });
        bases.extend(ci_roots.iter().map(|ci| ci.display().to_string()));
    }
    if classes.contains(&CleanupClass::Sccache)
        && let Some(sccache) = env.resolve(cfg.sccache_dir())
    {
        budgets.push(ClassBudget {
            class: PathClass::Sccache,
            budget_bytes: cfg
                .sccache_budget_gb
                .unwrap_or(DEFAULT_SCCACHE_BUDGET_GB)
                .saturating_mul(GIB),
            roots: vec![escape(&sccache)],
            max_age_secs: None,
        });
        bases.push(sccache.display().to_string());
    }
    (!budgets.is_empty()).then(|| QuotaConfig {
        bases,
        floor_pct: Some(0),
        budgets,
        ..QuotaConfig::default()
    })
}

struct Survey {
    quota: Option<QuotaConfig>,
    others: Vec<PinnedItem>,
}

fn survey(classes: &[CleanupClass], cfg: &DiskGuardConfig, env: &CleanupEnv) -> Survey {
    let roots: Vec<PathBuf> = cfg
        .dev_roots()
        .iter()
        .filter_map(|r| env.resolve(r))
        .collect();
    let wants_dev =
        classes.contains(&CleanupClass::RustTargets) || classes.contains(&CleanupClass::Worktrees);
    let found = if wants_dev {
        discover(&roots)
    } else {
        DevTree::default()
    };
    let procs = if wants_dev {
        processes(is_build_tool)
    } else {
        Vec::new()
    };
    let worktrees = if classes.contains(&CleanupClass::Worktrees) {
        worktree_items(
            &WorktreeCheck {
                env,
                roots: &roots,
                procs: &procs,
                idle_secs: cfg.idle_secs(),
                now: now_unix(),
            },
            &found.repos,
        )
    } else {
        Vec::new()
    };
    let targets: Vec<PathBuf> = found
        .targets
        .into_iter()
        .filter(|t| !worktrees.iter().any(|w| t.starts_with(&w.path)))
        .filter(|t| target_blocked(env, t, &procs).is_none())
        .collect();
    let mut others = cache_items(classes, env);
    others.extend(worktrees);
    Survey {
        quota: quota_config(classes, cfg, env, &roots, &targets),
        others,
    }
}

fn quota_pins(out: &StorageQuotaEnforceOutput) -> Vec<PinnedItem> {
    out.evictions
        .iter()
        .filter(|e| e.outcome == EvictionOutcome::Planned)
        .filter_map(|e| {
            Some(PinnedItem {
                class: CleanupClass::of(e.class)?,
                kind: ItemKind::BuildOutput,
                path: e.path.clone(),
                bytes: e.bytes,
                last_used_unix: e.last_used_unix,
                repo: None,
                branch: None,
                head: None,
                detail: "rebuildable".to_owned(),
            })
        })
        .collect()
}

async fn pinned_survey(
    classes: Vec<CleanupClass>,
    cfg: DiskGuardConfig,
    env: CleanupEnv,
) -> anyhow::Result<Vec<PinnedItem>> {
    let home = env.home.clone();
    let survey = tokio::task::spawn_blocking(move || survey(&classes, &cfg, &env)).await?;
    let mut items = match survey.quota {
        Some(q) => quota_pins(&storage_quota::enforce(q, Some(home), true).await?),
        None => Vec::new(),
    };
    items.extend(survey.others);
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    items.truncate(MAX_PINNED_ITEMS);
    Ok(items)
}

fn gb(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10) / GIB;
    format!("{}.{} GB", tenths / 10, tenths % 10)
}

fn date(unix: u64) -> String {
    i64::try_from(unix)
        .ok()
        .and_then(utils::time::Timestamp::from_unix_seconds)
        .map_or_else(|| "an unknown date".to_owned(), |t| t.to_rfc3339())
}

fn change(item: &PinnedItem) -> PlannedChange {
    PlannedChange::new(item.path.clone(), item.kind.action()).with_detail(format!(
        "{}: {}, last used {}; {}",
        item.class.label(),
        gb(item.bytes),
        date(item.last_used_unix),
        item.detail
    ))
}

fn plan(args: &DiskCleanupArgs) -> anyhow::Result<ExecutionPlan> {
    let host = system::host_identity::display_hostname();
    let freed: u64 = args.items.iter().map(|i| i.bytes).sum();
    let inputs: contract::JsonAny = serde_json::to_value(args)?.into();
    let changes = args.items.iter().map(change).collect();
    let plan = ExecutionPlan::generic(CLEANUP_TOOL, inputs.clone());
    Ok(if args.items.is_empty() {
        plan.detailed(format!("Nothing to clean up on {host}"), changes)
            .refuse(host, "nothing is removable right now")
    } else {
        plan.detailed(format!("Frees up to {} on {host}", gb(freed)), changes)
    }
    .replaying(inputs))
}

fn report(
    item: &PinnedItem,
    outcome: CleanupOutcome,
    freed: u64,
    detail: Option<String>,
) -> CleanupItem {
    CleanupItem {
        class: item.class,
        path: item.path.clone(),
        bytes: item.bytes,
        outcome,
        freed_bytes: freed,
        detail,
    }
}

fn skipped(item: &PinnedItem, why: impl Into<String>) -> CleanupItem {
    report(item, CleanupOutcome::Skipped, 0, Some(why.into()))
}

fn run_output(
    item: &PinnedItem,
    result: std::io::Result<std::process::Output>,
    before: u64,
) -> CleanupItem {
    let after = storage_quota::tree_stat(Path::new(&item.path)).0;
    let freed = before.saturating_sub(after);
    match result {
        Ok(o) if o.status.success() => report(item, CleanupOutcome::Removed, freed, None),
        Ok(o) => report(
            item,
            CleanupOutcome::Failed,
            freed,
            Some(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        ),
        Err(e) => report(item, CleanupOutcome::Failed, freed, Some(e.to_string())),
    }
}

fn run_cache(item: &PinnedItem, env: &CleanupEnv) -> CleanupItem {
    let path = PathBuf::from(&item.path);
    let expected = match item.kind {
        ItemKind::GoCache => defaults::GO_CACHE,
        ItemKind::NpmCache => NPM_CACHE,
        ItemKind::PnpmStore => defaults::PNPM_STORE,
        ItemKind::BuildOutput | ItemKind::Worktree => return skipped(item, "not a cache"),
    };
    if env.resolve(expected).as_deref() != Some(path.as_path()) || !is_plain_dir(&path) {
        return skipped(item, "no longer the configured cache directory");
    }
    let before = storage_quota::tree_stat(&path).0;
    let mut cmd = match item.kind {
        ItemKind::GoCache => {
            let mut c = env.command("go");
            c.args(["clean", "-cache"]).env("GOCACHE", &path);
            c
        }
        ItemKind::NpmCache => {
            let mut c = env.command("npm");
            c.args(["cache", "clean", "--force"])
                .env("npm_config_cache", path.parent().unwrap_or(&path));
            c
        }
        ItemKind::PnpmStore | ItemKind::BuildOutput | ItemKind::Worktree => {
            let mut c = env.command("pnpm");
            c.args(["store", "prune", "--store-dir"]).arg(&path);
            c
        }
    };
    run_output(item, cmd.output(), before)
}

fn run_worktree(item: &PinnedItem, check: &WorktreeCheck<'_>) -> CleanupItem {
    let (Some(repo), Some(branch)) = (item.repo.as_deref(), item.branch.as_deref()) else {
        return skipped(item, "the plan did not name its repository and branch");
    };
    let path = PathBuf::from(&item.path);
    let fresh = match check.check(Path::new(repo), &path, branch) {
        Ok(fresh) => fresh,
        Err(why) => return skipped(item, why),
    };
    if fresh.head != item.head {
        return skipped(item, "branch head moved since the plan");
    }
    let before = fresh.bytes;
    let result = check
        .env
        .command("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "remove"])
        .arg(&path)
        .output();
    run_output(item, result, before)
}

async fn run_build_outputs(
    pins: Vec<PinnedItem>,
    cfg: &DiskGuardConfig,
    env: &CleanupEnv,
) -> anyhow::Result<Vec<CleanupItem>> {
    let (ok, gone): (Vec<PinnedItem>, Vec<PinnedItem>) = pins
        .into_iter()
        .partition(|p| is_plain_dir(Path::new(&p.path)));
    let mut items: Vec<CleanupItem> = gone
        .into_iter()
        .map(|p| skipped(&p, "no longer a directory"))
        .collect();
    let mut classes: Vec<CleanupClass> = ok.iter().map(|p| p.class).collect();
    classes.sort_unstable();
    classes.dedup();
    let fresh = {
        let (classes, cfg, env) = (classes.clone(), cfg.clone(), env.clone());
        tokio::task::spawn_blocking(move || survey(&classes, &cfg, &env)).await?
    };
    let Some(quota) = fresh.quota else {
        items.extend(
            ok.iter()
                .map(|p| skipped(p, "its class has nothing removable now")),
        );
        return Ok(items);
    };
    let pins: storage_quota::Pins = ok
        .iter()
        .filter_map(|p| Some((p.path.clone(), (p.class.path_class()?, p.last_used_unix))))
        .collect();
    let done = storage_quota::enforce_pinned(quota, Some(env.home.clone()), pins).await?;
    items.extend(done.evictions.iter().filter_map(|e| {
        Some(CleanupItem {
            class: CleanupClass::of(e.class)?,
            path: e.path.clone(),
            bytes: e.bytes,
            outcome: match e.outcome {
                EvictionOutcome::Deleted => CleanupOutcome::Removed,
                EvictionOutcome::Failed => CleanupOutcome::Failed,
                EvictionOutcome::Planned
                | EvictionOutcome::SkippedLocked
                | EvictionOutcome::SkippedUnsafe => CleanupOutcome::Skipped,
            },
            freed_bytes: e.freed_bytes,
            detail: e.error.clone(),
        })
    }));
    Ok(items)
}

fn refuse_root() -> anyhow::Result<()> {
    if rustix::process::geteuid().is_root() {
        return Err(contract::OrcaError::forbidden(
            "disk cleanup runs as the user who owns the files, never as root",
        )
        .into());
    }
    Ok(())
}

pub async fn execute(
    items: Vec<PinnedItem>,
    cfg: DiskGuardConfig,
    env: CleanupEnv,
) -> anyhow::Result<DiskCleanupReport> {
    refuse_root()?;
    let (builds, rest): (Vec<PinnedItem>, Vec<PinnedItem>) = items
        .into_iter()
        .partition(|i| i.kind == ItemKind::BuildOutput);
    let mut done = run_build_outputs(builds, &cfg, &env).await?;
    done.extend(
        tokio::task::spawn_blocking(move || {
            let roots: Vec<PathBuf> = cfg
                .dev_roots()
                .iter()
                .filter_map(|r| env.resolve(r))
                .collect();
            let procs = processes(is_build_tool);
            let check = WorktreeCheck {
                env: &env,
                roots: &roots,
                procs: &procs,
                idle_secs: cfg.idle_secs(),
                now: now_unix(),
            };
            rest.iter()
                .map(|i| match i.kind {
                    ItemKind::Worktree => run_worktree(i, &check),
                    ItemKind::GoCache | ItemKind::NpmCache | ItemKind::PnpmStore => {
                        run_cache(i, &env)
                    }
                    ItemKind::BuildOutput => skipped(i, "not a build output"),
                })
                .collect::<Vec<_>>()
        })
        .await?,
    );
    Ok(DiskCleanupReport {
        freed_bytes: done.iter().map(|i| i.freed_bytes).sum(),
        items: done,
    })
}

pub async fn clean(
    classes: Vec<CleanupClass>,
    cfg: DiskGuardConfig,
    env: CleanupEnv,
) -> anyhow::Result<DiskCleanupReport> {
    refuse_root()?;
    let items = pinned_survey(classes, cfg.clone(), env.clone()).await?;
    execute(items, cfg, env).await
}

#[orca_tool(
    id = "019b5c6e-0a41-7d2c-9b6e-3f1a8c2d4e52",
    domain = "disk",
    verb = "cleanup",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Plan freeing disk space on this system from rebuildable data only: Rust `target/` output under the dev roots idle for `idleDays` (skipping any whose cargo lock is held, whose checkout a build process works in, or whose checkout has uncommitted changes), CI slots beyond the cache budget oldest first, sccache trimmed oldest first to its budget, the Go build cache, npm's cache and unreferenced pnpm packages, and, only when `worktrees` is named, clean idle worktrees whose branch is merged into the remote default branch. The plan pins every item with its size and last use; `plan.apply` removes only those, re-checking each and skipping any that changed. Without pinned items the verb only plans. Never touches VM disks, user data or anything outside the configured roots, and refuses to run as root."
)]
async fn disk_cleanup(
    args: DiskCleanupArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<DiskCleanupOutput> {
    refuse_root()?;
    if !args.items.is_empty() && ctx.dry_run() {
        return Ok(DiskCleanupOutput::Plan(Box::new(plan(&args)?)));
    }
    let env = CleanupEnv::from_ctx(ctx)
        .ok_or_else(|| anyhow::anyhow!("HOME is not set, so there is nothing to clean"))?;
    let cfg = tokio::task::spawn_blocking(load).await?;
    if args.items.is_empty() {
        let items = pinned_survey(args.selected(), cfg, env).await?;
        return Ok(DiskCleanupOutput::Plan(Box::new(plan(&DiskCleanupArgs {
            classes: args.classes,
            items,
        })?)));
    }
    Ok(DiskCleanupOutput::Report(
        execute(args.items, cfg, env).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_json(json: &str) -> DiskGuardConfig {
        serde_json::from_str(json).unwrap()
    }

    fn canon_tmp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap();
        (dir, path)
    }

    fn env_at(home: &Path) -> CleanupEnv {
        CleanupEnv {
            home: home.to_path_buf(),
            path: None,
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = utils::command::new("git")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn commit(dir: &Path, file: &str, body: &str) {
        std::fs::write(dir.join(file), body).unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", file]);
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        root: PathBuf,
        repo: PathBuf,
    }

    fn fixture() -> Fixture {
        let (tmp, home) = canon_tmp();
        let root = home.join("code");
        let origin = home.join("origin.git");
        let repo = root.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        git(&home, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        git(&home, &["init", "-q", repo.to_str().unwrap()]);
        std::fs::write(repo.join(".gitignore"), "target/\n.env\n").unwrap();
        commit(&repo, "a", "1");
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        git(&repo, &["remote", "set-head", "origin", "main"]);
        Fixture {
            _tmp: tmp,
            home,
            root,
            repo,
        }
    }

    impl Fixture {
        fn worktree(&self, name: &str, merged: bool) -> PathBuf {
            let wt = self.repo.join(".worktrees").join(name);
            git(
                &self.repo,
                &["worktree", "add", "-q", "-b", name, wt.to_str().unwrap()],
            );
            commit(&wt, name, name);
            if merged {
                git(&self.repo, &["merge", "-q", "--ff-only", name]);
                commit(&self.repo, &format!("after-{name}"), "next");
                git(&self.repo, &["push", "-q", "origin", "main"]);
            }
            std::fs::canonicalize(wt).unwrap()
        }

        fn check<'a>(env: &'a CleanupEnv, roots: &'a [PathBuf]) -> WorktreeCheck<'a> {
            WorktreeCheck {
                env,
                roots,
                procs: &[],
                idle_secs: 0,
                now: u64::MAX,
            }
        }

        fn verdict(&self, wt: &Path, name: &str) -> Result<PinnedItem, String> {
            let env = env_at(&self.home);
            let roots = [self.root.clone()];
            Self::check(&env, &roots).check(&self.repo, wt, &format!("refs/heads/{name}"))
        }
    }

    #[test]
    fn default_thresholds_match_the_documented_floors() {
        let t = DiskGuardConfig::default().thresholds();
        assert_eq!(t.warn_free_pct, 15);
        assert_eq!(t.warn_free_bytes, 30 * GIB);
        assert_eq!(t.crit_free_pct, 5);
        assert_eq!(t.crit_free_bytes, 10 * GIB);
    }

    #[test]
    fn tone_takes_the_worse_of_percent_and_bytes() {
        let t = DiskGuardConfig::default().thresholds();
        let tb = 1000 * GIB;
        assert_eq!(t.tone(tb, 200 * GIB), DiskTone::Ok);
        assert_eq!(t.tone(tb, 140 * GIB), DiskTone::Warn);
        assert_eq!(t.tone(tb, 40 * GIB), DiskTone::Critical);
        assert_eq!(t.tone(100 * GIB, 25 * GIB), DiskTone::Warn);
        assert_eq!(t.tone(100 * GIB, 9 * GIB), DiskTone::Critical);
    }

    #[test]
    fn the_member_row_wins_over_class_and_fleet() {
        let pref = scope_preference("m1", &["ci-runner".to_owned()]);
        assert_eq!(pref, ["member:m1", "class:ci-runner", "fleet"]);
        let mut rows = HashMap::new();
        rows.insert("fleet".to_owned(), r#"{"idleDays":30}"#.to_owned());
        rows.insert("class:ci-runner".to_owned(), r#"{"idleDays":3}"#.to_owned());
        assert_eq!(pick(&rows, &pref).idle_days, Some(3));
        rows.insert("member:m1".to_owned(), r#"{"idleDays":1}"#.to_owned());
        assert_eq!(pick(&rows, &pref).idle_days, Some(1));
    }

    #[test]
    fn a_stored_row_with_a_removed_field_still_applies() {
        let pref = scope_preference("m1", &[]);
        let mut rows = HashMap::new();
        rows.insert(
            "member:m1".to_owned(),
            r#"{"idleDays":4,"retiredKnob":true}"#.to_owned(),
        );
        assert_eq!(pick(&rows, &pref).idle_days, Some(4));
    }

    #[test]
    fn validation_refuses_crit_above_warn_and_roots_outside_home() {
        let home = Path::new("/Users/me");
        assert!(validate(&cfg_json(r#"{"critFreeGb":40}"#), Some(home)).is_err());
        assert!(validate(&cfg_json(r#"{"devRoots":["/Users/me"]}"#), Some(home)).is_err());
        assert!(validate(&cfg_json(r#"{"devRoots":["/Users/me/code"]}"#), Some(home)).is_ok());
    }

    #[test]
    fn ci_cache_roots_refuse_system_dirs_and_relative_paths() {
        let home = Path::new("/home/orca");
        let with = |roots: &str| cfg_json(&format!(r#"{{"ciCacheRoots":{roots}}}"#));
        for refused in [
            "/",
            "/etc",
            "/usr",
            "/var",
            "/var/lib/docker/orca-ci",
            "/boot",
            "/home",
        ] {
            assert!(
                validate(&with(&format!(r#"["{refused}"]"#)), Some(home)).is_err(),
                "{refused}"
            );
        }
        assert!(validate(&with(r#"["srv/ci-cache"]"#), Some(home)).is_err());
        assert!(validate(&with(r#"["/srv/ci-cache/cargo"]"#), Some(home)).is_ok());
    }

    #[test]
    fn a_named_ci_root_outside_home_serves_only_the_ci_cache_class() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let (home, outside) = (base.join("home"), base.join("ci"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let env = env_at(&home);
        let cfg = cfg_json(&format!(
            r#"{{"ciCacheRoots":["{}"],"sccacheDir":"{}","devRoots":["{}"]}}"#,
            outside.display(),
            outside.display(),
            outside.display()
        ));
        assert_eq!(env.ci_roots(&cfg), vec![outside.clone()]);
        assert_eq!(env.resolve(&outside.display().to_string()), None);
        let q = quota_config(&CleanupClass::SAFE, &cfg, &env, &[], &[]).unwrap();
        assert_eq!(q.budgets.len(), 1);
        assert_eq!(q.budgets[0].class, PathClass::CiCache);
        assert_eq!(
            q.budgets[0].roots,
            vec![format!("{}/target/*/*", escape(&outside))]
        );
        assert!(quota_config(&[CleanupClass::Sccache], &cfg, &env, &[], &[]).is_none());
    }

    #[test]
    fn the_default_class_set_never_includes_worktrees() {
        let default = DiskCleanupArgs::default().selected();
        assert_eq!(default, CleanupClass::SAFE.to_vec());
        assert!(!default.contains(&CleanupClass::Worktrees));
        let named = DiskCleanupArgs {
            classes: vec![CleanupClass::Worktrees, CleanupClass::Worktrees],
            items: Vec::new(),
        };
        assert_eq!(named.selected(), vec![CleanupClass::Worktrees]);
    }

    #[test]
    fn a_merged_clean_worktree_is_pinned_with_its_head() {
        let f = fixture();
        let wt = f.worktree("done", true);
        let item = f.verdict(&wt, "done").unwrap();
        assert_eq!(item.kind, ItemKind::Worktree);
        assert_eq!(
            item.head.as_deref(),
            Some(git(&wt, &["rev-parse", "HEAD"]).as_str())
        );
        assert!(item.detail.contains("origin/main"), "{}", item.detail);
    }

    #[test]
    fn an_unmerged_worktree_is_kept() {
        let f = fixture();
        let wt = f.worktree("open", false);
        assert!(f.verdict(&wt, "open").unwrap_err().contains("not merged"));
    }

    #[test]
    fn a_dirty_worktree_is_kept() {
        let f = fixture();
        let wt = f.worktree("dirty", true);
        std::fs::write(wt.join("dirty"), "changed").unwrap();
        assert_eq!(f.verdict(&wt, "dirty").unwrap_err(), "uncommitted changes");
    }

    #[test]
    fn a_new_branch_at_the_remote_tip_is_kept() {
        let f = fixture();
        let wt = f.repo.join(".worktrees").join("fresh");
        git(
            &f.repo,
            &["worktree", "add", "-q", "-b", "fresh", wt.to_str().unwrap()],
        );
        let wt = std::fs::canonicalize(wt).unwrap();
        assert!(
            f.verdict(&wt, "fresh")
                .unwrap_err()
                .contains("remote default branch tip")
        );
    }

    #[test]
    fn ignored_files_other_than_build_output_keep_a_worktree() {
        let f = fixture();
        let wt = f.worktree("notes", true);
        std::fs::create_dir_all(wt.join("target").join("debug")).unwrap();
        std::fs::write(wt.join("target").join("debug").join("x"), "o").unwrap();
        assert!(f.verdict(&wt, "notes").is_ok());
        std::fs::write(wt.join(".env"), "SECRET=1").unwrap();
        assert_eq!(
            f.verdict(&wt, "notes").unwrap_err(),
            "holds ignored files: .env"
        );
    }

    #[test]
    fn an_idle_window_keeps_a_recent_worktree() {
        let f = fixture();
        let wt = f.worktree("recent", true);
        let env = env_at(&f.home);
        let roots = [f.root.clone()];
        let check = WorktreeCheck {
            idle_secs: 7 * DAY_SECS,
            now: now_unix(),
            ..Fixture::check(&env, &roots)
        };
        assert!(check.check(&f.repo, &wt, "refs/heads/recent").is_err());
    }

    #[test]
    fn executing_a_pin_whose_head_moved_skips_it() {
        let f = fixture();
        let wt = f.worktree("moved", true);
        let env = env_at(&f.home);
        let roots = [f.root.clone()];
        let check = Fixture::check(&env, &roots);
        let mut item = check.check(&f.repo, &wt, "refs/heads/moved").unwrap();
        item.head = Some("0000000000000000000000000000000000000000".to_owned());
        let r = run_worktree(&item, &check);
        assert_eq!(r.outcome, CleanupOutcome::Skipped);
        assert!(wt.exists());
        let item = check.check(&f.repo, &wt, "refs/heads/moved").unwrap();
        assert_eq!(run_worktree(&item, &check).outcome, CleanupOutcome::Removed);
        assert!(!wt.exists());
    }

    #[test]
    fn executing_a_pin_that_turned_dirty_skips_it() {
        let f = fixture();
        let wt = f.worktree("late", true);
        let env = env_at(&f.home);
        let roots = [f.root.clone()];
        let check = Fixture::check(&env, &roots);
        let item = check.check(&f.repo, &wt, "refs/heads/late").unwrap();
        std::fs::write(wt.join("late"), "edited after the plan").unwrap();
        let r = run_worktree(&item, &check);
        assert_eq!(r.outcome, CleanupOutcome::Skipped);
        assert_eq!(r.detail.as_deref(), Some("uncommitted changes"));
        assert!(wt.exists());
    }

    #[test]
    fn a_cache_pin_outside_the_configured_cache_is_skipped() {
        let (_t, home) = canon_tmp();
        let item = PinnedItem {
            class: CleanupClass::GoCache,
            kind: ItemKind::GoCache,
            path: home.join("elsewhere").display().to_string(),
            bytes: 1,
            last_used_unix: 0,
            repo: None,
            branch: None,
            head: None,
            detail: String::new(),
        };
        assert_eq!(
            run_cache(&item, &env_at(&home)).outcome,
            CleanupOutcome::Skipped
        );
    }

    #[test]
    fn a_dirty_checkout_protects_a_nested_crates_target() {
        let f = fixture();
        let target = f.repo.join("crates").join("x").join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("CACHEDIR.TAG"), "").unwrap();
        let env = env_at(&f.home);
        assert_eq!(target_blocked(&env, &target, &[]), None);
        std::fs::write(f.repo.join("a"), "edited").unwrap();
        assert_eq!(
            target_blocked(&env, &target, &[]),
            Some("its checkout has uncommitted changes")
        );
    }

    #[test]
    fn in_use_matches_cwd_and_path_args_on_component_boundaries() {
        let proc = |cwd: Option<&str>, arg: &str| Proc {
            name: "cargo".into(),
            cwd: cwd.map(PathBuf::from),
            args: vec![arg.to_owned()],
        };
        let orca = Path::new("/Users/me/code/orca");
        assert!(uses(
            orca,
            &[proc(Some("/Users/me/code/orca/crates/a"), "build")]
        ));
        assert!(uses(
            orca,
            &[proc(None, "--out-dir=/Users/me/code/orca/target/debug")]
        ));
        assert!(!uses(orca, &[proc(Some("/Users/me/code/orca2"), "build")]));
        assert!(!uses(
            orca,
            &[proc(None, "--out-dir=/Users/me/code/orca2/target")]
        ));
        assert!(!uses(orca, &[proc(None, "relative/path")]));
    }

    #[test]
    fn a_running_process_is_found_by_its_working_directory() {
        let (_t, dir) = canon_tmp();
        let mut child = utils::command::new("sleep")
            .arg("30")
            .current_dir(&dir)
            .spawn()
            .unwrap();
        let seen = processes(|name, _| name == "sleep");
        let found = uses(&dir, &seen);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found, "{seen:?}");
    }

    #[test]
    fn discovery_skips_symlinked_targets_and_vm_dirs() {
        let (_t, home) = canon_tmp();
        let root = home.join("code");
        let repo = root.join("org").join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("target").join("debug")).unwrap();
        std::fs::write(repo.join("target").join("CACHEDIR.TAG"), "").unwrap();
        let elsewhere = home.join("real-target");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("CACHEDIR.TAG"), "").unwrap();
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&elsewhere, other.join("target")).unwrap();
        let vm = root.join(".lima").join("vm").join("target");
        std::fs::create_dir_all(&vm).unwrap();
        std::fs::write(vm.join("CACHEDIR.TAG"), "").unwrap();
        let found = discover(&[root]);
        assert_eq!(found.targets, vec![repo.join("target")]);
        assert_eq!(found.repos, vec![repo]);
    }

    #[test]
    fn a_symlinked_dev_root_counts_only_when_it_lands_inside_home() {
        let (_t, home) = canon_tmp();
        let (_o, outside) = canon_tmp();
        std::fs::create_dir_all(home.join("real")).unwrap();
        std::os::unix::fs::symlink(home.join("real"), home.join("code")).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("away")).unwrap();
        let env = env_at(&home);
        assert_eq!(
            env.resolve(&home.join("code").display().to_string()),
            Some(home.join("real"))
        );
        assert_eq!(env.resolve(&home.join("away").display().to_string()), None);
        assert_eq!(env.resolve(&home.display().to_string()), None);
    }

    #[test]
    fn a_plan_pins_its_items_as_the_replayed_args() {
        let args = DiskCleanupArgs {
            classes: Vec::new(),
            items: vec![PinnedItem {
                class: CleanupClass::RustTargets,
                kind: ItemKind::BuildOutput,
                path: "/Users/me/code/x/target/debug".into(),
                bytes: 3 * GIB,
                last_used_unix: 1_700_000_000,
                repo: None,
                branch: None,
                head: None,
                detail: "rebuildable".into(),
            }],
        };
        let p = plan(&args).unwrap();
        assert!(p.summary.starts_with("Frees up to 3.0 GB"), "{}", p.summary);
        assert_eq!(p.changes.len(), 1);
        assert_eq!(p.changes[0].action, "delete");
        assert_eq!(p.refusals.len(), 0);
        let replay: DiskCleanupArgs = serde_json::from_value(p.replay.clone().unwrap().0).unwrap();
        assert_eq!(replay.items, args.items);
        assert_eq!(plan(&args).unwrap().changes, p.changes);
        let empty = plan(&DiskCleanupArgs::default()).unwrap();
        assert_eq!(empty.refusals.len(), 1);
    }

    #[test]
    fn quota_config_covers_only_the_selected_path_classes() {
        let (_t, home) = canon_tmp();
        let ci = home.join("ci");
        std::fs::create_dir_all(&ci).unwrap();
        let env = env_at(&home);
        let cfg = cfg_json(&format!(r#"{{"ciCache":"{}","idleDays":2}}"#, ci.display()));
        let target = home.join("code").join("x").join("target");
        let q = quota_config(
            &[CleanupClass::RustTargets, CleanupClass::CiCache],
            &cfg,
            &env,
            &[home.join("code")],
            std::slice::from_ref(&target),
        )
        .unwrap();
        assert_eq!(q.floor_pct, Some(0));
        assert_eq!(q.budgets.len(), 2);
        assert_eq!(q.budgets[0].max_age_secs, Some(2 * DAY_SECS));
        assert!(quota_config(&[CleanupClass::GoCache], &cfg, &env, &[], &[]).is_none());
    }

    #[test]
    fn worktree_porcelain_parses_branches_and_pins() {
        let listing = "worktree /r\nbranch refs/heads/main\n\nworktree /r/a\nbranch refs/heads/a\n\nworktree /r/b\ndetached\n\nworktree /r/c\nbranch refs/heads/c\nlocked\n";
        let wts = parse_worktrees(listing);
        assert_eq!(wts.len(), 4);
        assert_eq!(wts[2].branch, None);
        assert!(wts[3].pinned);
    }
}
