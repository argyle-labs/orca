use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use contract::plan::{ExecutionPlan, PlannedChange};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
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
const DEFAULT_DEV_ROOT: &str = "~/code";
const WALK_DEPTH: usize = 5;
const NEVER_DESCEND: &[&str] = &["target", "node_modules", ".git"];
const NEVER_TOUCH: &[&str] = &[".lima", ".colima", ".docker", ".orbstack", ".vagrant.d"];
const BUILD_PROCESSES: &[&str] = &["cargo", "rustc", "clippy-driver", "rust-analyzer"];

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

#[derive::orca_struct(args)]
#[derive(Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct DiskGuardConfig {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Warn when a volume has less than this percent free. Default 15.")]
    pub warn_free_pct: Option<u8>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Warn when a volume has less than this many GB free. Default 30.")]
    pub warn_free_gb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Critical when a volume has less than this percent free. Default 5.")]
    pub crit_free_pct: Option<u8>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Critical when a volume has less than this many GB free. Default 10.")]
    pub crit_free_gb: Option<u64>,
    #[arg(long = "dev-root")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[orca(
        description = "Directories searched for Rust `target/` dirs and git worktrees. Default `~/code`. Each must lie strictly inside the home directory."
    )]
    pub dev_roots: Vec<String>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "A `target/` build untouched this many days is removable. Default 7.")]
    pub idle_days: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "CI slot cache root. Default `~/Library/Caches/orca-ci` on macOS, `~/.cache/orca-ci` elsewhere."
    )]
    pub ci_cache: Option<String>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Size budget of the CI slot cache in GB; slots beyond it go oldest first. Default 40."
    )]
    pub ci_cache_budget_gb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "sccache directory. Default sccache's own per-OS location.")]
    pub sccache_dir: Option<String>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "sccache is trimmed oldest first down to this many GB. Default 20.")]
    pub sccache_budget_gb: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Apply the safe cleanup classes on its own when a volume turns critical. Default false: the cleanup is offered and an operator approves it."
    )]
    pub auto_cleanup: Option<bool>,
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
            serde_json::from_str(json)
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
    Ok(())
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct DiskGuardConfigUpsertArgs {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "`fleet`, `class:<name>` or `member:<id>`; the most specific scope's row applies whole. Defaults to this member."
    )]
    pub scope: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub config: DiskGuardConfig,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DiskGuardConfigUpsertOutput {
    pub scope: String,
    pub config: DiskGuardConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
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

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum CleanupClass {
    RustTargets,
    CiCache,
    Sccache,
    GoCache,
    PackageCaches,
    Worktrees,
}

impl CleanupClass {
    pub const ALL: [Self; 6] = [
        Self::RustTargets,
        Self::CiCache,
        Self::Sccache,
        Self::GoCache,
        Self::PackageCaches,
        Self::Worktrees,
    ];

    #[must_use]
    pub const fn safe(self) -> bool {
        !matches!(self, Self::Worktrees)
    }

    const fn of(class: PathClass) -> Option<Self> {
        match class {
            PathClass::CargoTarget => Some(Self::RustTargets),
            PathClass::CiCache => Some(Self::CiCache),
            PathClass::Sccache => Some(Self::Sccache),
            PathClass::Tmp | PathClass::VmDisk => None,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::RustTargets => "Rust build output",
            Self::CiCache => "CI slot cache",
            Self::Sccache => "sccache",
            Self::GoCache => "Go build cache",
            Self::PackageCaches => "package cache",
            Self::Worktrees => "merged git worktree",
        }
    }
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct DiskCleanupArgs {
    #[arg(long = "class", value_enum)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[orca(
        description = "Which classes to clean; repeatable. Empty means every class: `rust-targets`, `ci-cache`, `sccache`, `go-cache`, `package-caches`, `worktrees`."
    )]
    pub classes: Vec<CleanupClass>,
}

impl DiskCleanupArgs {
    fn selected(&self) -> Vec<CleanupClass> {
        if self.classes.is_empty() {
            CleanupClass::ALL.to_vec()
        } else {
            let mut c = self.classes.clone();
            c.sort_unstable();
            c.dedup();
            c
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CleanupOutcome {
    Removed,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CleanupItem {
    pub class: CleanupClass,
    pub path: String,
    pub bytes: u64,
    pub outcome: CleanupOutcome,
    pub freed_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiskCleanupReport {
    pub items: Vec<CleanupItem>,
    pub freed_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DiskCleanupOutput {
    Plan(Box<ExecutionPlan>),
    Report(DiskCleanupReport),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Removal {
    Run {
        program: &'static str,
        args: Vec<String>,
        env: Vec<(&'static str, PathBuf)>,
    },
    Worktree {
        repo: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Removable {
    class: CleanupClass,
    path: PathBuf,
    bytes: u64,
    detail: String,
    removal: Removal,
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

    fn git_stdout(&self, dir: &Path, args: &[&str]) -> Option<String> {
        self.git(dir, args)
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    fn is_dirty(&self, dir: &Path) -> bool {
        self.git_stdout(dir, &["status", "--porcelain"])
            .is_none_or(|s| !s.trim().is_empty())
    }
}

fn touches_vm(path: &Path) -> bool {
    path.components()
        .any(|c| NEVER_TOUCH.iter().any(|n| c.as_os_str() == *n))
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

fn building(owner: &Path, procs: &[utils::procs::Process]) -> bool {
    let owner = owner.to_string_lossy();
    procs.iter().any(|p| {
        BUILD_PROCESSES.iter().any(|n| p.name == *n) && p.args.iter().any(|a| a.contains(&*owner))
    })
}

fn build_processes() -> Vec<utils::procs::Process> {
    let filter = utils::procs::Filter {
        uid: Some(rustix::process::geteuid().as_raw()),
        ancestor: None,
    };
    utils::procs::list(&filter)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| BUILD_PROCESSES.iter().any(|n| p.name == *n))
        .collect()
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

fn merge_base_ref(env: &CleanupEnv, repo: &Path) -> Option<String> {
    env.git_stdout(
        repo,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )
    .map(|s| s.trim().to_owned())
    .filter(|s| !s.is_empty())
    .or_else(|| {
        ["main", "master"]
            .into_iter()
            .find(|b| env.git_ok(repo, &["rev-parse", "--verify", "--quiet", b]))
            .map(str::to_owned)
    })
}

fn worktree_candidates(env: &CleanupEnv, repos: &[PathBuf], roots: &[PathBuf]) -> Vec<Removable> {
    let mut out = Vec::new();
    for repo in repos {
        let Some(listing) = env.git_stdout(repo, &["worktree", "list", "--porcelain"]) else {
            continue;
        };
        let Some(base) = merge_base_ref(env, repo) else {
            continue;
        };
        for wt in parse_worktrees(&listing).into_iter().skip(1) {
            let Some(branch) = wt.branch.as_deref().filter(|_| !wt.pinned) else {
                continue;
            };
            let Ok(path) = std::fs::canonicalize(&wt.path) else {
                continue;
            };
            if !roots.iter().any(|r| path.starts_with(r) && path != *r) || touches_vm(&path) {
                continue;
            }
            if env.is_dirty(&path)
                || !env.git_ok(repo, &["merge-base", "--is-ancestor", branch, &base])
            {
                continue;
            }
            out.push(Removable {
                class: CleanupClass::Worktrees,
                bytes: storage_quota::tree_bytes(&path),
                detail: format!(
                    "clean, and {} is merged into {base}",
                    branch.trim_start_matches("refs/heads/")
                ),
                path,
                removal: Removal::Worktree { repo: repo.clone() },
            });
        }
    }
    out
}

fn command_candidates(classes: &[CleanupClass], env: &CleanupEnv) -> Vec<Removable> {
    let mut out = Vec::new();
    let mut push = |class, raw: &str, detail: &str, removal: fn(&Path) -> Removal| {
        if !classes.contains(&class) {
            return;
        }
        if let Some(path) = env.resolve(raw) {
            let bytes = storage_quota::tree_bytes(&path);
            if bytes > 0 {
                out.push(Removable {
                    class,
                    removal: removal(&path),
                    path,
                    bytes,
                    detail: detail.to_owned(),
                });
            }
        }
    };
    push(
        CleanupClass::GoCache,
        defaults::GO_CACHE,
        "`go clean -cache` empties it",
        |p| Removal::Run {
            program: "go",
            args: vec!["clean".into(), "-cache".into()],
            env: vec![("GOCACHE", p.to_path_buf())],
        },
    );
    push(
        CleanupClass::PackageCaches,
        NPM_CACHE,
        "`npm cache clean --force` empties it",
        |p| Removal::Run {
            program: "npm",
            args: vec!["cache".into(), "clean".into(), "--force".into()],
            env: vec![(
                "npm_config_cache",
                p.parent()
                    .map_or_else(|| p.to_path_buf(), Path::to_path_buf),
            )],
        },
    );
    push(
        CleanupClass::PackageCaches,
        defaults::PNPM_STORE,
        "`pnpm store prune` removes only packages no project references; this is the store's whole size",
        |p| Removal::Run {
            program: "pnpm",
            args: vec![
                "store".into(),
                "prune".into(),
                "--store-dir".into(),
                p.display().to_string(),
            ],
            env: Vec::new(),
        },
    );
    out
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
    if classes.contains(&CleanupClass::CiCache)
        && let Some(ci) = env.resolve(cfg.ci_cache())
    {
        budgets.push(ClassBudget {
            class: PathClass::CiCache,
            budget_bytes: cfg
                .ci_cache_budget_gb
                .unwrap_or(DEFAULT_CI_CACHE_BUDGET_GB)
                .saturating_mul(GIB),
            roots: vec![format!("{}/target/*/*", escape(&ci))],
            max_age_secs: None,
        });
        bases.push(ci.display().to_string());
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
    others: Vec<Removable>,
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
    let worktrees = if classes.contains(&CleanupClass::Worktrees) {
        worktree_candidates(env, &found.repos, &roots)
    } else {
        Vec::new()
    };
    let procs = if classes.contains(&CleanupClass::RustTargets) {
        build_processes()
    } else {
        Vec::new()
    };
    let targets: Vec<PathBuf> = found
        .targets
        .into_iter()
        .filter(|t| {
            let owner = t.parent().unwrap_or(t);
            !worktrees.iter().any(|w| t.starts_with(&w.path))
                && !building(owner, &procs)
                && (!owner.join(".git").exists() || !env.is_dirty(owner))
        })
        .collect();
    let mut others = command_candidates(classes, env);
    others.extend(worktrees);
    Survey {
        quota: quota_config(classes, cfg, env, &roots, &targets),
        others,
    }
}

fn gb(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10) / GIB;
    format!("{}.{} GB", tenths / 10, tenths % 10)
}

fn quota_changes(out: &StorageQuotaEnforceOutput) -> (Vec<PlannedChange>, u64) {
    let mut freed = 0;
    let changes = out
        .evictions
        .iter()
        .filter_map(|e| {
            let class = CleanupClass::of(e.class)?;
            let (action, why) = match e.outcome {
                EvictionOutcome::Planned => {
                    freed += e.bytes;
                    ("delete", "")
                }
                EvictionOutcome::SkippedLocked => ("keep", "; a build holds its lock"),
                EvictionOutcome::SkippedUnsafe => ("keep", "; it is not safe to remove"),
                EvictionOutcome::Deleted | EvictionOutcome::Failed => return None,
            };
            Some(
                PlannedChange::new(e.path.clone(), action).with_detail(format!(
                    "{}: {}, last used {}{why}",
                    class.label(),
                    gb(e.bytes),
                    idle_for(e.last_used_unix)
                )),
            )
        })
        .collect();
    (changes, freed)
}

fn idle_for(last_used_unix: u64) -> String {
    let now = storage_quota::now_unix().unwrap_or(last_used_unix);
    let days = now.saturating_sub(last_used_unix) / DAY_SECS;
    match days {
        0 => "today".to_owned(),
        1 => "1 day ago".to_owned(),
        d => format!("{d} days ago"),
    }
}

fn other_change(c: &Removable) -> PlannedChange {
    let action = match c.removal {
        Removal::Run { .. } => "run",
        Removal::Worktree { .. } => "delete",
    };
    PlannedChange::new(c.path.display().to_string(), action).with_detail(format!(
        "{}: {}; {}",
        c.class.label(),
        gb(c.bytes),
        c.detail
    ))
}

fn plan(
    args: &DiskCleanupArgs,
    quota: Option<&StorageQuotaEnforceOutput>,
    others: &[Removable],
) -> anyhow::Result<ExecutionPlan> {
    let (mut changes, mut freed) = quota.map_or_else(|| (Vec::new(), 0), quota_changes);
    for c in others {
        changes.push(other_change(c));
        freed = freed.saturating_add(c.bytes);
    }
    let host = system::host_identity::display_hostname();
    let summary = if changes.is_empty() {
        format!("Nothing to clean up on {host}")
    } else {
        format!("Frees up to {} on {host}", gb(freed))
    };
    Ok(
        ExecutionPlan::generic(CLEANUP_TOOL, serde_json::to_value(args)?.into())
            .detailed(summary, changes),
    )
}

fn run(c: &Removable, env: &CleanupEnv) -> CleanupItem {
    let result = match &c.removal {
        Removal::Run {
            program,
            args,
            env: vars,
        } => {
            let mut cmd = env.command(program);
            cmd.args(args);
            for (k, v) in vars {
                cmd.env(k, v);
            }
            cmd.output()
        }
        Removal::Worktree { repo } => env
            .command("git")
            .arg("-C")
            .arg(repo)
            .args(["worktree", "remove"])
            .arg(&c.path)
            .output(),
    };
    let after = storage_quota::tree_bytes(&c.path);
    let (outcome, detail) = match result {
        Ok(o) if o.status.success() => (CleanupOutcome::Removed, None),
        Ok(o) => (
            CleanupOutcome::Failed,
            Some(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
        ),
        Err(e) => (CleanupOutcome::Failed, Some(e.to_string())),
    };
    CleanupItem {
        class: c.class,
        path: c.path.display().to_string(),
        bytes: c.bytes,
        outcome,
        freed_bytes: c.bytes.saturating_sub(after),
        detail,
    }
}

fn quota_items(out: &StorageQuotaEnforceOutput) -> Vec<CleanupItem> {
    out.evictions
        .iter()
        .filter_map(|e| {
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
        })
        .collect()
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

async fn surveyed(
    classes: Vec<CleanupClass>,
    cfg: DiskGuardConfig,
    env: CleanupEnv,
) -> anyhow::Result<Survey> {
    Ok(tokio::task::spawn_blocking(move || survey(&classes, &cfg, &env)).await?)
}

async fn enforce(
    survey: &Survey,
    env: &CleanupEnv,
    dry_run: bool,
) -> anyhow::Result<Option<StorageQuotaEnforceOutput>> {
    match &survey.quota {
        Some(q) => Ok(Some(
            storage_quota::enforce(q.clone(), Some(env.home.clone()), dry_run).await?,
        )),
        None => Ok(None),
    }
}

pub async fn clean(
    classes: Vec<CleanupClass>,
    cfg: DiskGuardConfig,
    env: CleanupEnv,
) -> anyhow::Result<DiskCleanupReport> {
    refuse_root()?;
    let survey = surveyed(classes, cfg, env.clone()).await?;
    let quota = enforce(&survey, &env, false).await?;
    let others = survey.others;
    let run_env = env;
    let mut items = quota.as_ref().map_or_else(Vec::new, quota_items);
    items.extend(
        tokio::task::spawn_blocking(move || {
            others.iter().map(|c| run(c, &run_env)).collect::<Vec<_>>()
        })
        .await?,
    );
    Ok(DiskCleanupReport {
        freed_bytes: items.iter().map(|i| i.freed_bytes).sum(),
        items,
    })
}

#[orca_tool(
    id = "019b5c6e-0a41-7d2c-9b6e-3f1a8c2d4e52",
    domain = "disk",
    verb = "cleanup",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Free disk space on this system from rebuildable data only: Rust `target/` output under the dev roots idle for `idleDays` (skipping any a cargo/rustc process uses, whose cargo lock is held, or whose checkout has uncommitted changes), CI slots beyond the cache budget oldest first, sccache trimmed oldest first to its budget, the Go build cache, npm's cache and unreferenced pnpm packages, and git worktrees under the dev roots that are clean and whose branch is merged. Never touches VM disks, user data or anything outside the configured roots, and refuses to run as root. `dryRun` lists exactly what would be removed and how much it frees; `plan.apply` runs that plan."
)]
async fn disk_cleanup(
    args: DiskCleanupArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<DiskCleanupOutput> {
    refuse_root()?;
    let env = CleanupEnv::from_ctx(ctx)
        .ok_or_else(|| anyhow::anyhow!("HOME is not set, so there is nothing to clean"))?;
    let cfg = tokio::task::spawn_blocking(load).await?;
    if !ctx.dry_run() {
        return Ok(DiskCleanupOutput::Report(
            clean(args.selected(), cfg, env).await?,
        ));
    }
    let survey = surveyed(args.selected(), cfg, env.clone()).await?;
    let quota = enforce(&survey, &env, true).await?;
    Ok(DiskCleanupOutput::Plan(Box::new(plan(
        &args,
        quota.as_ref(),
        &survey.others,
    )?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_json(json: &str) -> DiskGuardConfig {
        serde_json::from_str(json).unwrap()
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
        assert_eq!(t.tone(0, 0), DiskTone::Critical);
    }

    #[test]
    fn configured_thresholds_override_the_defaults_and_cap_the_percent() {
        let t = cfg_json(r#"{"warnFreePct":99,"warnFreeGb":50,"critFreeGb":1}"#).thresholds();
        assert_eq!(t.warn_free_pct, MAX_FREE_PCT);
        assert_eq!(t.warn_free_bytes, 50 * GIB);
        assert_eq!(t.crit_free_bytes, GIB);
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
        rows.insert("member:m1".to_owned(), "not json".to_owned());
        assert_eq!(pick(&rows, &pref), DiskGuardConfig::default());
    }

    #[test]
    fn validation_refuses_crit_above_warn_and_roots_outside_home() {
        let home = Path::new("/Users/me");
        assert!(validate(&cfg_json(r#"{"critFreeGb":40}"#), Some(home)).is_err());
        assert!(validate(&cfg_json(r#"{"devRoots":["/Users/me"]}"#), Some(home)).is_err());
        assert!(validate(&cfg_json(r#"{"devRoots":["/"]}"#), Some(home)).is_err());
        assert!(validate(&cfg_json(r#"{"devRoots":["/Users/me/code"]}"#), Some(home)).is_ok());
    }

    #[test]
    fn only_worktrees_are_outside_the_safe_set() {
        assert_eq!(
            CleanupClass::ALL.into_iter().filter(|c| c.safe()).count(),
            5
        );
        assert!(!CleanupClass::Worktrees.safe());
    }

    #[test]
    fn worktree_porcelain_parses_branches_and_pins() {
        let listing = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /r/.worktrees/a\nHEAD def\nbranch refs/heads/feat/a\n\nworktree /r/.worktrees/b\nHEAD 123\ndetached\n\nworktree /r/.worktrees/c\nHEAD 456\nbranch refs/heads/c\nlocked\n";
        let wts = parse_worktrees(listing);
        assert_eq!(wts.len(), 4);
        assert_eq!(wts[1].branch.as_deref(), Some("refs/heads/feat/a"));
        assert!(!wts[1].pinned);
        assert_eq!(wts[2].branch, None);
        assert!(wts[3].pinned);
    }

    #[test]
    fn discovery_finds_cargo_targets_and_repos_but_never_vm_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("code");
        let repo = root.join("org").join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("target").join("debug")).unwrap();
        std::fs::write(repo.join("target").join("CACHEDIR.TAG"), "").unwrap();
        std::fs::create_dir_all(repo.join("docs").join("target")).unwrap();
        let vm = root.join(".lima").join("vm").join("target");
        std::fs::create_dir_all(&vm).unwrap();
        std::fs::write(vm.join("CACHEDIR.TAG"), "").unwrap();
        let found = discover(&[root]);
        assert_eq!(found.targets, vec![repo.join("target")]);
        assert_eq!(found.repos, vec![repo]);
    }

    #[test]
    fn a_build_process_naming_the_checkout_protects_it() {
        let proc = |name: &str, arg: &str| utils::procs::Process {
            pid: 1,
            ppid: 0,
            uid: 0,
            name: name.to_owned(),
            args: vec![arg.to_owned()],
            cpu_time: None,
            state: None,
            start_time: None,
        };
        let owner = Path::new("/Users/me/code/orca");
        assert!(building(
            owner,
            &[proc(
                "rustc",
                "--out-dir=/Users/me/code/orca/target/debug/deps"
            )]
        ));
        assert!(!building(owner, &[proc("zsh", "/Users/me/code/orca")]));
        assert!(!building(
            owner,
            &[proc("rustc", "/Users/me/code/other/target")]
        ));
    }

    #[test]
    fn resolve_keeps_paths_strictly_inside_home_and_off_vm_disks() {
        let tmp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(home.join("cache")).unwrap();
        std::fs::create_dir_all(home.join(".lima").join("disk")).unwrap();
        let env = CleanupEnv {
            home: home.clone(),
            path: None,
        };
        assert_eq!(
            env.resolve(&home.join("cache").display().to_string()),
            Some(home.join("cache"))
        );
        assert_eq!(env.resolve(&home.display().to_string()), None);
        assert_eq!(
            env.resolve(&home.join(".lima/disk").display().to_string()),
            None
        );
        assert_eq!(env.resolve("/tmp"), None);
    }

    #[test]
    fn quota_config_covers_only_the_selected_path_classes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(tmp.path()).unwrap();
        let ci = home.join("ci");
        std::fs::create_dir_all(&ci).unwrap();
        let env = CleanupEnv {
            home: home.clone(),
            path: None,
        };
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
        assert_eq!(q.budgets[0].class, PathClass::CargoTarget);
        assert_eq!(q.budgets[0].max_age_secs, Some(2 * DAY_SECS));
        assert_eq!(
            q.budgets[1].roots,
            vec![format!("{}/target/*/*", ci.display())]
        );
        assert!(quota_config(&[CleanupClass::GoCache], &cfg, &env, &[], &[]).is_none());
    }

    #[test]
    fn a_plan_lists_each_removal_with_its_size() {
        let c = Removable {
            class: CleanupClass::GoCache,
            path: PathBuf::from("/Users/me/Library/Caches/go-build"),
            bytes: 3 * GIB,
            detail: "`go clean -cache` empties it".to_owned(),
            removal: Removal::Run {
                program: "go",
                args: Vec::new(),
                env: Vec::new(),
            },
        };
        let p = plan(&DiskCleanupArgs::default(), None, &[c]).unwrap();
        assert!(p.detailed);
        assert!(p.summary.starts_with("Frees up to 3.0 GB"), "{}", p.summary);
        assert_eq!(p.changes.len(), 1);
        assert_eq!(p.changes[0].action, "run");
        let empty = plan(&DiskCleanupArgs::default(), None, &[]).unwrap();
        assert!(empty.summary.starts_with("Nothing to clean up"));
    }

    #[test]
    fn selected_classes_default_to_all_and_dedupe() {
        assert_eq!(DiskCleanupArgs::default().selected().len(), 6);
        let args = DiskCleanupArgs {
            classes: vec![
                CleanupClass::Sccache,
                CleanupClass::GoCache,
                CleanupClass::Sccache,
            ],
        };
        assert_eq!(
            args.selected(),
            vec![CleanupClass::Sccache, CleanupClass::GoCache]
        );
    }
}
