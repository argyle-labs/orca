use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use derive_tool::orca_tool;
use notifications::{Event, EventClass, Severity};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::storage_lease::{LeaseSnapshot, LeaseStore};
use system::periodic::{self, PeriodicSpec};
use system::policy_scope::{Scope, ScopeWrite, member_classes, trusted_by_name, writer_is_admin};

pub const CONFIG_KEY: &str = "storage.quota.config";
pub const CONFIG_NOUN: &str = "storage.quota";
pub const CI_RUNNER_CLASS: &str = "ci-runner";
pub const OPT_IN_MARKER: &str = ".orca-quota-ok";
const LEGACY_RUNNER_CACHE_DIR_KEY: &str = "ci.runner.cache.dir";
const LEGACY_RUNNER_CACHE_CAP_KEY: &str = "ci.runner.cache.cap_gb";
const LEGACY_RUNNER_CACHE_DEFAULT_CAP_GB: u64 = 10;
const DEFAULT_FLOOR_PCT: u8 = 15;
const MAX_FLOOR_PCT: u8 = 90;
const MAX_LEASE_SECS: u64 = 30 * 24 * 3600;
const DEFAULT_FLOOR_MIN_AGE_SECS: u64 = 6 * 3600;
const DEFAULT_FLOOR_MAX_BYTES: u64 = 50 * 1024 * 1024 * 1024;
const DEFAULT_FLOOR_MAX_UNITS: u32 = 20;
const TICK_INTERVAL: Duration = Duration::from_mins(30);
const LIST_TTL: Duration = Duration::from_mins(1);
const WALK_WORKERS: usize = 4;
const LOCK_FILES: &[&str] = &[".cargo-lock", ".package-cache", ".lock", ".orca-in-use"];
const LOCK_PROBE_DEPTH: usize = 3;
const ACT_CACHE_BLOBS: &str = "cache";
const RUNNER_STATE_FILES: &[&str] = &["bolt.db"];
const ACT_UPLOADS: &str = "tmp";
const STALE_UPLOAD_SECS: u64 = 5 * 60;
const TOMBSTONE_PREFIX: &str = ".orca-evicting-";
const ENFORCE_LOCK_FILE: &str = "storage-quota.lock";
const CARGO_MARKERS: &[&str] = &["CACHEDIR.TAG", ".rustc_info.json"];
const SCCACHE_DIR_NAMES: &[&str] = &["sccache", "Mozilla.sccache"];
const GIB: u64 = 1024 * 1024 * 1024;
const DAY_SECS: u64 = 86_400;
const DOCKER_DATA_ROOT: &str = "/var/lib/docker";
const SYSTEM_DIRS: &[&str] = &[
    "/Applications",
    "/Library",
    "/System",
    "/bin",
    "/boot",
    "/cores",
    "/dev",
    "/etc",
    "/lib",
    "/lib64",
    "/opt/homebrew",
    "/private/etc",
    "/private/var",
    "/proc",
    "/sbin",
    "/sys",
    "/usr",
    "/var",
];

static ENFORCE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LIST_CACHE: Mutex<Option<(Instant, String, StorageQuotaListOutput)>> = Mutex::new(None);
static LIST_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PathClass {
    CargoTarget,
    CiCache,
    Sccache,
    Tmp,
    VmDisk,
}

impl PathClass {
    #[must_use]
    pub const fn rebuildable(self) -> bool {
        !matches!(self, Self::VmDisk)
    }
}

#[derive::orca_struct(args)]
#[derive(Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaConfig {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Run the janitor on the scheduler. The verbs work whenever budgets exist."
    )]
    pub enabled: Option<bool>,
    #[arg(long)]
    #[orca(
        description = "Directories every root must resolve strictly inside. `/`, `$HOME`, its ancestors and system directories are refused. The most specific scope that sets bases replaces every broader scope's bases."
    )]
    pub bases: Vec<String>,
    #[arg(long)]
    #[orca(
        description = "Minimum free space per volume, percent of its size. Default 15, max 90."
    )]
    pub floor_pct: Option<u8>,
    #[arg(long)]
    #[orca(
        description = "Floor eviction only takes items untouched for at least this long. Default 6h."
    )]
    pub floor_min_age_secs: Option<u64>,
    #[arg(long)]
    #[orca(description = "Most bytes floor eviction may delete per run. Default 50 GiB.")]
    pub floor_max_bytes: Option<u64>,
    #[arg(long)]
    #[orca(description = "Most items floor eviction may delete per run. Default 20.")]
    pub floor_max_units: Option<u32>,
    #[arg(long, value_parser = parse_budget)]
    #[orca(
        description = "Per-class budgets. On the CLI, one JSON object per flag: `--budgets '{\"class\":\"cargo-target\",\"budgetBytes\":1,\"roots\":[\"~/code/*/target\"]}'`."
    )]
    pub budgets: Vec<ClassBudget>,
    #[arg(long)]
    #[serde(
        alias = "dockerBuildCacheKeepBytes",
        skip_serializing_if = "Option::is_none"
    )]
    #[orca(
        description = "Prune every container runtime's build cache down to this many bytes on every run. Absent leaves build caches alone. `dockerBuildCacheKeepBytes` is read as an alias so rows stored under the earlier key still apply."
    )]
    pub build_cache_keep_bytes: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Remove every container runtime's dangling images on every run.")]
    pub prune_dangling_images: Option<bool>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Longest `storage.lock` lease this member grants. Default 24h.")]
    pub max_lease_secs: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Let the scheduled janitor delete on its own. Default false: it proposes the plan to a grant holder, who applies it with `storage.quota.enforce`."
    )]
    pub auto_apply: Option<bool>,
}

impl QuotaConfig {
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(false)
    }

    #[must_use]
    pub fn auto_apply(&self) -> bool {
        self.auto_apply.unwrap_or(false)
    }

    #[must_use]
    pub fn floor_pct(&self) -> u8 {
        self.floor_pct
            .unwrap_or(DEFAULT_FLOOR_PCT)
            .min(MAX_FLOOR_PCT)
    }

    fn floor_limits(&self) -> FloorLimits {
        FloorLimits {
            floor_pct: self.floor_pct(),
            min_age_secs: self
                .floor_min_age_secs
                .unwrap_or(DEFAULT_FLOOR_MIN_AGE_SECS),
            max_bytes: self.floor_max_bytes.unwrap_or(DEFAULT_FLOOR_MAX_BYTES),
            max_units: self.floor_max_units.unwrap_or(DEFAULT_FLOOR_MAX_UNITS),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClassBudget {
    pub class: PathClass,
    pub budget_bytes: u64,
    #[schemars(
        description = "Paths or globs (`~` expanded), e.g. `~/code/*/target`. A `cargo-target` root needs `CACHEDIR.TAG` or `.rustc_info.json`; a `sccache` root must be named `sccache` or `Mozilla.sccache` and hold only sccache's disk layout; `ci-cache` and `tmp` roots need an `.orca-quota-ok` marker file."
    )]
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Items untouched for longer than this are deleted whatever the class uses."
    )]
    pub max_age_secs: Option<u64>,
}

fn parse_budget(s: &str) -> Result<ClassBudget, String> {
    serde_json::from_str(s).map_err(|e| format!("invalid budget JSON: {e}"))
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RefusedRoot {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Copy, Debug)]
struct FloorLimits {
    floor_pct: u8,
    min_age_secs: u64,
    max_bytes: u64,
    max_units: u32,
}

type FileId = (u64, u64, u32, u128);

#[derive(Clone, Debug)]
struct Unit {
    path: PathBuf,
    name: OsString,
    id: Option<FileId>,
    root: PathBuf,
    root_id: Option<FileId>,
    class_idx: usize,
    volume: Option<String>,
    bytes: u64,
    newest_unix: u64,
    guards: UnitGuards,
    rebuildable: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct UnitGuards {
    locked: bool,
    crosses: bool,
}

impl Unit {
    const fn evictable(&self) -> bool {
        self.rebuildable && !self.guards.locked && !self.guards.crosses
    }
}

#[derive(Clone, Debug)]
struct ClassScan {
    class: PathClass,
    budget_bytes: u64,
    max_age_secs: Option<u64>,
    roots: Vec<PathBuf>,
    root_ids: Vec<Option<FileId>>,
    refused: Vec<RefusedRoot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Volume {
    total: u64,
    avail: u64,
}

#[derive(Debug, Default)]
struct Scan {
    refused_bases: Vec<RefusedRoot>,
    classes: Vec<ClassScan>,
    units: Vec<Unit>,
    volumes: HashMap<String, Volume>,
    janitor_roots: Vec<PathBuf>,
}

impl Scan {
    fn class_of(&self, u: &Unit) -> Option<PathClass> {
        self.classes.get(u.class_idx).map(|c| c.class)
    }
}

fn temp_roots() -> Vec<PathBuf> {
    [std::env::temp_dir(), PathBuf::from("/tmp")]
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect()
}

#[derive(Debug, Default)]
struct AllowedBases {
    inside: Vec<PathBuf>,
    exact: Vec<PathBuf>,
}

impl AllowedBases {
    fn local(home: Option<&Path>) -> Self {
        let inside = home
            .map(Path::to_path_buf)
            .into_iter()
            .chain(files::ops::orca_home().and_then(|h| std::fs::canonicalize(h).ok()))
            .collect();
        Self {
            inside,
            exact: runner_owned_dirs(files::ops::orca_home().as_deref()),
        }
    }

    fn allows(&self, base: &Path) -> bool {
        self.inside.iter().any(|a| base.starts_with(a) && base != a)
            || self.exact.iter().any(|e| e == base)
    }
}

fn runner_owned_dirs(orca_home: Option<&Path>) -> Vec<PathBuf> {
    if !member_classes(orca_home)
        .iter()
        .any(|c| c == CI_RUNNER_CLASS)
    {
        return Vec::new();
    }
    let runner_home = crate::ci_runner::runner_home();
    let mut dirs = Vec::new();
    for dir in crate::ci_runner::config_dirs(orca_home) {
        if !dir.join(".runner").is_file() {
            continue;
        }
        let raw = std::fs::read_to_string(dir.join("config.yaml")).unwrap_or_default();
        for d in crate::ci_runner::owned_dirs(&raw, runner_home.as_deref()) {
            if let Ok(canon) = std::fs::canonicalize(&d)
                && !canon.starts_with(DOCKER_DATA_ROOT)
                && !dirs.contains(&canon)
            {
                dirs.push(canon);
            }
        }
    }
    dirs
}

fn check_base(
    base: &Path,
    home: Option<&Path>,
    temps: &[PathBuf],
    allowed: &AllowedBases,
) -> Result<(), &'static str> {
    if base.parent().is_none() {
        return Err("is the filesystem root");
    }
    if let Some(home) = home
        && home.starts_with(base)
    {
        return Err("is the home directory or one of its ancestors");
    }
    if temps.iter().any(|t| base.starts_with(t)) || allowed.allows(base) {
        return Ok(());
    }
    if SYSTEM_DIRS
        .iter()
        .map(Path::new)
        .any(|s| base.starts_with(s) || s.starts_with(base))
    {
        return Err("is or contains a system directory");
    }
    Ok(())
}

fn resolve_bases(bases: &[String], home: Option<&Path>) -> (Vec<PathBuf>, Vec<RefusedRoot>) {
    let temps = temp_roots();
    let allowed = AllowedBases::local(home);
    let mut ok = Vec::new();
    let mut refused = Vec::new();
    for b in bases {
        let reason = match std::fs::canonicalize(utils::path::expand_tilde(b)) {
            Err(_) => "does not exist",
            Ok(canon) => match check_base(&canon, home, &temps, &allowed) {
                Ok(()) => {
                    ok.push(canon);
                    continue;
                }
                Err(r) => r,
            },
        };
        refused.push(RefusedRoot {
            path: b.clone(),
            reason: reason.to_owned(),
        });
    }
    (ok, refused)
}

fn check_root(root: &Path, bases: &[PathBuf], home: Option<&Path>) -> Result<(), &'static str> {
    if root.parent().is_none() {
        return Err("resolves to the filesystem root");
    }
    if let Some(home) = home
        && home.starts_with(root)
    {
        return Err("resolves to the home directory or one of its ancestors");
    }
    if !bases.iter().any(|b| root.starts_with(b) && root != b) {
        return Err("outside every configured base");
    }
    Ok(())
}

fn is_plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

fn is_hex_shard(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| {
        n.len() == 1
            && n.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn is_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn is_sccache_layout(root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    let mut recognised = false;
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        let path = entry.path();
        let ok = if is_hex_shard(&name) {
            is_dir(&path)
                && std::fs::read_dir(&path).is_ok_and(|sub| {
                    sub.into_iter()
                        .all(|e| e.is_ok_and(|e| is_hex_shard(&e.file_name()) && is_dir(&e.path())))
                })
        } else if name == "CACHEDIR.TAG" {
            is_plain_file(&path)
        } else if name == "preprocessor" {
            is_dir(&path)
        } else {
            name.to_str().is_some_and(|n| n.starts_with(".sccachetmp")) && is_plain_file(&path)
        };
        if !ok {
            return false;
        }
        recognised = true;
    }
    recognised
}

pub(crate) fn has_class_marker(class: PathClass, root: &Path) -> bool {
    match class {
        PathClass::CargoTarget => CARGO_MARKERS.iter().any(|m| is_plain_file(&root.join(m))),
        PathClass::Sccache => {
            root.file_name()
                .is_some_and(|n| SCCACHE_DIR_NAMES.iter().any(|s| n == *s))
                && is_sccache_layout(root)
        }
        PathClass::CiCache | PathClass::Tmp => is_plain_file(&root.join(OPT_IN_MARKER)),
        PathClass::VmDisk => true,
    }
}

fn resolve_roots(
    class: PathClass,
    patterns: &[String],
    bases: &[PathBuf],
    home: Option<&Path>,
) -> (Vec<PathBuf>, Vec<RefusedRoot>) {
    let mut roots = Vec::new();
    let mut refused = Vec::new();
    for pattern in patterns {
        let expanded = utils::path::expand_tilde(pattern);
        let matches = match glob::glob(&expanded) {
            Ok(m) => m,
            Err(e) => {
                refused.push(RefusedRoot {
                    path: pattern.clone(),
                    reason: format!("invalid glob: {e}"),
                });
                continue;
            }
        };
        for found in matches.flatten() {
            let Ok(canon) = std::fs::canonicalize(&found) else {
                continue;
            };
            let verdict = check_root(&canon, bases, home).and_then(|()| {
                if has_class_marker(class, &canon) {
                    Ok(())
                } else {
                    Err("missing the class marker file")
                }
            });
            match verdict {
                Ok(()) => {
                    if !roots.contains(&canon) {
                        roots.push(canon);
                    }
                }
                Err(reason) => refused.push(RefusedRoot {
                    path: found.display().to_string(),
                    reason: reason.to_owned(),
                }),
            }
        }
    }
    (roots, refused)
}

#[cfg(unix)]
fn any_lock_held(paths: &[PathBuf]) -> bool {
    paths.iter().any(|p| {
        matches!(
            fd_remove::lock_at(rustix::fs::CWD, p.as_path()),
            fd_remove::LockProbe::Held
        )
    })
}

#[cfg(not(unix))]
fn any_lock_held(paths: &[PathBuf]) -> bool {
    paths
        .iter()
        .any(|p| std::fs::File::open(p).is_ok_and(|f| f.try_lock().is_err()))
}

fn lock_files_in(dir: &Path) -> Vec<PathBuf> {
    LOCK_FILES.iter().map(|n| dir.join(n)).collect()
}

fn unit_lock_files(root: &Path, unit: &Path) -> Vec<PathBuf> {
    let mut out = lock_files_in(root);
    let mut dirs = vec![(unit.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        out.extend(lock_files_in(&dir));
        if depth == LOCK_PROBE_DEPTH {
            continue;
        }
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let subdirs = rd
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
            dirs.extend(subdirs.map(|e| (e.path(), depth + 1)));
        }
    }
    out
}

#[cfg(unix)]
fn id_of(path: &Path) -> Option<FileId> {
    fd_remove::path_id(path)
}

#[cfg(not(unix))]
fn id_of(_path: &Path) -> Option<FileId> {
    None
}

#[cfg(unix)]
fn crosses_device(md: &std::fs::Metadata, dev: Option<u64>) -> bool {
    use std::os::unix::fs::MetadataExt;
    dev.is_some_and(|d| md.dev() != d)
}

#[cfg(not(unix))]
fn crosses_device(_md: &std::fs::Metadata, dev: Option<u64>) -> bool {
    dev.is_some()
}

#[cfg(unix)]
fn disk_bytes(md: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    md.blocks().saturating_mul(512)
}

#[cfg(not(unix))]
fn disk_bytes(md: &std::fs::Metadata) -> u64 {
    md.len()
}

#[cfg(unix)]
fn first_link(md: &std::fs::Metadata, seen: &Mutex<HashSet<(u64, u64)>>) -> bool {
    use std::os::unix::fs::MetadataExt;
    seen.lock()
        .is_ok_and(|mut s| s.insert((md.dev(), md.ino())))
}

#[cfg(not(unix))]
fn first_link(_md: &std::fs::Metadata, _seen: &Mutex<HashSet<(u64, u64)>>) -> bool {
    true
}

fn unshared_bytes(md: &std::fs::Metadata, seen: &Mutex<HashSet<(u64, u64)>>) -> u64 {
    if first_link(md, seen) {
        disk_bytes(md)
    } else {
        0
    }
}

fn mtime_unix(md: &std::fs::Metadata) -> u64 {
    md.modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

struct Measured {
    id: Option<FileId>,
    bytes: u64,
    newest: u64,
    crosses: bool,
}

fn measure(path: &Path, dev: Option<u64>, seen: &Mutex<HashSet<(u64, u64)>>) -> Measured {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return Measured {
            id: None,
            bytes: 0,
            newest: 0,
            crosses: false,
        };
    };
    let mut out = Measured {
        id: id_of(path),
        bytes: unshared_bytes(&md, seen),
        newest: mtime_unix(&md),
        crosses: crosses_device(&md, dev),
    };
    if out.crosses || !md.is_dir() {
        return out;
    }
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(md) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            if crosses_device(&md, dev) {
                out.crosses = true;
                continue;
            }
            out.bytes = out.bytes.saturating_add(unshared_bytes(&md, seen));
            out.newest = out.newest.max(mtime_unix(&md));
            if md.is_dir() {
                stack.push(e.path());
            }
        }
    }
    out
}

pub(crate) fn tree_stat(path: &Path) -> (u64, u64) {
    let m = measure(path, None, &Mutex::new(HashSet::new()));
    (m.bytes, m.newest)
}

fn is_tombstone(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|n| n.strip_prefix(TOMBSTONE_PREFIX))
        .is_some_and(|id| uuid::Uuid::try_parse(id).is_ok())
}

fn units_of(class: PathClass, root: &Path) -> Vec<PathBuf> {
    if !class.rebuildable() {
        return vec![root.to_path_buf()];
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| {
            let Ok(t) = e.file_type() else { return false };
            let name = e.file_name();
            if is_tombstone(&name) {
                return false;
            }
            match class {
                PathClass::CargoTarget => t.is_dir(),
                PathClass::CiCache | PathClass::Sccache | PathClass::Tmp | PathClass::VmDisk => {
                    !t.is_symlink()
                        && name != OPT_IN_MARKER
                        && !RUNNER_STATE_FILES.iter().any(|n| name == *n)
                        && !LOCK_FILES.iter().any(|n| name == *n)
                        && (class != PathClass::CiCache || name != ACT_UPLOADS)
                }
            }
        })
        .map(|e| e.path())
        .collect();
    if class == PathClass::CiCache {
        out.extend(stale_uploads(&root.join(ACT_UPLOADS)));
    }
    out.sort();
    out
}

fn stale_uploads(uploads: &Path) -> Vec<PathBuf> {
    let Ok(now) = now_unix() else {
        return Vec::new();
    };
    let stale_before = now.saturating_sub(STALE_UPLOAD_SECS);
    let Ok(rd) = std::fs::read_dir(uploads) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_symlink()) && !is_tombstone(&e.file_name()))
        .map(|e| e.path())
        .filter(|p| measure(p, None, &Mutex::default()).newest < stale_before)
        .collect()
}

type VolumeOf<'a> = &'a mut dyn FnMut(&Path) -> Option<(String, Volume)>;

#[cfg(unix)]
fn local_volumes() -> impl FnMut(&Path) -> Option<(String, Volume)> {
    let mut by_device: HashMap<u64, (String, Volume)> = HashMap::new();
    move |path| {
        let device = std::os::unix::fs::MetadataExt::dev(&std::fs::metadata(path).ok()?);
        if let Some(known) = by_device.get(&device) {
            return Some(known.clone());
        }
        let st = rustix::fs::statvfs(path).ok()?;
        let volume = Volume {
            total: st.f_blocks.saturating_mul(st.f_frsize),
            avail: st.f_bavail.saturating_mul(st.f_frsize),
        };
        let mount = mount_point_of(path, device).display().to_string();
        by_device.insert(device, (mount.clone(), volume));
        Some((mount, volume))
    }
}

#[cfg(not(unix))]
fn local_volumes() -> impl FnMut(&Path) -> Option<(String, Volume)> {
    |_| None
}

#[cfg(unix)]
fn mount_point_of(path: &Path, device: u64) -> PathBuf {
    let on_device = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| std::os::unix::fs::MetadataExt::dev(&m) == device)
    };
    let mut mount = path;
    while let Some(parent) = mount.parent().filter(|p| on_device(p)) {
        mount = parent;
    }
    mount.to_path_buf()
}

struct Pending {
    path: PathBuf,
    volume: Option<String>,
    root: PathBuf,
    root_id: Option<FileId>,
    class_idx: usize,
    class: PathClass,
}

struct PendingQueue<'a> {
    seen: &'a mut HashSet<PathBuf>,
    pending: &'a mut Vec<Pending>,
}

#[derive(Clone, Copy)]
struct ScanRoot<'a> {
    class_idx: usize,
    class: PathClass,
    root: &'a Path,
    root_id: Option<FileId>,
}

fn enqueue_root_units(
    at: ScanRoot<'_>,
    queue: &mut PendingQueue<'_>,
    out: &mut Scan,
    volume_of: VolumeOf<'_>,
) {
    let ScanRoot {
        class_idx,
        class,
        root,
        root_id,
    } = at;
    for unit in units_of(class, root) {
        if !queue.seen.insert(unit.clone()) {
            continue;
        }
        let unit_root = unit.parent().unwrap_or(root).to_path_buf();
        let unit_root_id = if unit_root == root {
            root_id
        } else {
            id_of(&unit_root)
        };
        let volume = volume_of(&unit).map(|(name, vol)| {
            out.volumes.entry(name.clone()).or_insert(vol);
            name
        });
        queue.pending.push(Pending {
            path: unit,
            volume,
            root: unit_root,
            root_id: unit_root_id,
            class_idx,
            class,
        });
    }
}

struct MeasureShared<'a> {
    locks: Option<&'a LeaseStore>,
    leases: Option<&'a LeaseSnapshot>,
    seen_inodes: &'a Mutex<HashSet<(u64, u64)>>,
}

fn measure_unit(p: &Pending, shared: &MeasureShared<'_>) -> Unit {
    let m = measure(&p.path, p.root_id.map(|(d, ..)| d), shared.seen_inodes);
    let flocked = shared.locks.is_some()
        && p.class.rebuildable()
        && any_lock_held(&unit_lock_files(&p.root, &p.path));
    let lease_held = shared.leases.is_some_and(|l| l.covers(&p.path));
    Unit {
        path: p.path.clone(),
        name: p.path.file_name().map(OsString::from).unwrap_or_default(),
        id: m.id,
        root: p.root.clone(),
        root_id: p.root_id,
        class_idx: p.class_idx,
        volume: p.volume.clone(),
        bytes: m.bytes,
        newest_unix: m.newest,
        guards: UnitGuards {
            locked: flocked || lease_held,
            crosses: m.crosses,
        },
        rebuildable: p.class.rebuildable(),
    }
}

fn measure_all(pending: &[Pending], shared: &MeasureShared<'_>) -> Vec<Unit> {
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(pending.len()));
    let next_pending = || {
        let i = next.fetch_add(1, Ordering::Relaxed);
        pending.get(i).map(|p| (i, p))
    };
    let worker = || {
        while let Some((i, p)) = next_pending() {
            let unit = measure_unit(p, shared);
            if let Ok(mut r) = results.lock() {
                r.push((i, unit));
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 0..WALK_WORKERS.min(pending.len()) {
            s.spawn(worker);
        }
    });
    let mut results = results.into_inner().unwrap_or_default();
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, u)| u).collect()
}

fn scan(
    cfg: &QuotaConfig,
    home: Option<&Path>,
    locks: Option<&LeaseStore>,
    volume_of: VolumeOf<'_>,
) -> Scan {
    let (bases, refused_bases) = resolve_bases(&cfg.bases, home);
    let mut out = Scan {
        refused_bases,
        ..Scan::default()
    };
    let mut seen = HashSet::new();
    let mut pending: Vec<Pending> = Vec::new();
    for b in &cfg.budgets {
        let (roots, refused) = resolve_roots(b.class, &b.roots, &bases, home);
        let class_idx = out.classes.len();
        let mut root_ids = Vec::with_capacity(roots.len());
        for root in &roots {
            if let Some((name, vol)) = volume_of(root) {
                out.volumes.insert(name, vol);
            }
            let root_id = id_of(root);
            root_ids.push(root_id);
            let mut queue = PendingQueue {
                seen: &mut seen,
                pending: &mut pending,
            };
            let at = ScanRoot {
                class_idx,
                class: b.class,
                root,
                root_id,
            };
            enqueue_root_units(at, &mut queue, &mut out, volume_of);
        }
        out.classes.push(ClassScan {
            class: b.class,
            budget_bytes: b.budget_bytes,
            max_age_secs: b.max_age_secs,
            roots,
            root_ids,
            refused,
        });
    }

    out.janitor_roots = janitor_roots_of(cfg, &bases, home);
    let leases = locks.map(|l| l.snapshot(&out.janitor_roots));
    let seen_inodes = Mutex::new(HashSet::new());
    out.units = measure_all(
        &pending,
        &MeasureShared {
            locks,
            leases: leases.as_ref(),
            seen_inodes: &seen_inodes,
        },
    );
    out
}

fn floor_bytes(total: u64, floor_pct: u8) -> u64 {
    total / 100 * u64::from(floor_pct)
}

fn class_used(scan: &Scan, class_idx: usize) -> u64 {
    scan.units
        .iter()
        .filter(|u| u.class_idx == class_idx && !u.guards.crosses)
        .map(|u| u.bytes)
        .sum()
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FloorShortfall {
    pub volume: String,
    pub need_bytes: u64,
    pub reachable_bytes: u64,
}

#[derive(Debug, Default)]
struct Plan {
    evict: Vec<usize>,
    used_after: HashMap<usize, u64>,
    shortfalls: Vec<FloorShortfall>,
}

#[derive(Default)]
struct EvictionState<'a> {
    plan: Plan,
    picked: HashSet<usize>,
    freed: HashMap<&'a str, u64>,
    floor_units: u32,
    floor_spent: u64,
}

impl<'a> EvictionState<'a> {
    fn pick(&mut self, i: usize, u: &'a Unit, used_after: u64) {
        if let Some(v) = &u.volume {
            *self.freed.entry(v.as_str()).or_default() += u.bytes;
        }
        self.picked.insert(i);
        self.plan.used_after.insert(i, used_after);
        self.plan.evict.push(i);
    }
}

type OldestFirst<'a> = [(usize, &'a Unit)];

fn evict_over_budget<'a>(
    scan: &Scan,
    class_idx: usize,
    oldest_first: &OldestFirst<'a>,
    now_unix: u64,
    state: &mut EvictionState<'a>,
) {
    let Some(class) = scan.classes.get(class_idx) else {
        return;
    };
    let in_class = |u: &Unit| u.class_idx == class_idx && u.evictable();
    let mut used = class_used(scan, class_idx);
    if let Some(max_age) = class.max_age_secs {
        let cutoff = now_unix.saturating_sub(max_age);
        for &(i, u) in oldest_first {
            if in_class(u) && u.newest_unix <= cutoff {
                used = used.saturating_sub(u.bytes);
                state.pick(i, u, cutoff);
            }
        }
    }
    for &(i, u) in oldest_first {
        if used <= class.budget_bytes {
            break;
        }
        if in_class(u) && !state.picked.contains(&i) {
            used = used.saturating_sub(u.bytes);
            state.pick(i, u, u.newest_unix);
        }
    }
}

fn evict_for_volume_floor<'a>(
    (name, vol): (&str, &Volume),
    limits: FloorLimits,
    now_unix: u64,
    oldest_first: &OldestFirst<'a>,
    state: &mut EvictionState<'a>,
) {
    let need = floor_bytes(vol.total, limits.floor_pct);
    let start = vol
        .avail
        .saturating_add(state.freed.get(name).copied().unwrap_or(0));
    if start >= need {
        return;
    }
    let mut free = start;
    let mut tentative = Vec::new();
    let (mut units, mut spent) = (state.floor_units, state.floor_spent);
    for &(i, u) in oldest_first {
        if free >= need {
            break;
        }
        if state.picked.contains(&i)
            || !u.evictable()
            || u.volume.as_deref() != Some(name)
            || now_unix.saturating_sub(u.newest_unix) < limits.min_age_secs
        {
            continue;
        }
        if units >= limits.max_units || spent.saturating_add(u.bytes) > limits.max_bytes {
            break;
        }
        units += 1;
        spent = spent.saturating_add(u.bytes);
        free = free.saturating_add(u.bytes);
        tentative.push(i);
    }
    if free < need {
        state.plan.shortfalls.push(FloorShortfall {
            volume: name.to_owned(),
            need_bytes: need,
            reachable_bytes: free,
        });
        return;
    }
    state.floor_units = units;
    state.floor_spent = spent;
    state.picked.extend(tentative.iter().copied());
    let cutoff = now_unix.saturating_sub(limits.min_age_secs);
    state
        .plan
        .used_after
        .extend(tentative.iter().map(|&i| (i, cutoff)));
    state.plan.evict.extend(tentative);
}

fn plan_evictions(scan: &Scan, limits: FloorLimits, now_unix: u64) -> Plan {
    let mut oldest_first: Vec<(usize, &Unit)> = scan.units.iter().enumerate().collect();
    oldest_first.sort_by_key(|(_, u)| u.newest_unix);
    let mut state = EvictionState::default();

    for (class_idx, class) in scan.classes.iter().enumerate() {
        if class.class.rebuildable() {
            evict_over_budget(scan, class_idx, &oldest_first, now_unix, &mut state);
        }
    }

    let mut vols: Vec<(&String, &Volume)> = scan.volumes.iter().collect();
    vols.sort_by_key(|(n, _)| n.as_str());
    for (name, vol) in vols {
        evict_for_volume_floor((name, vol), limits, now_unix, &oldest_first, &mut state);
    }
    state.plan
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum EvictionOutcome {
    Planned,
    Deleted,
    SkippedLocked,
    SkippedUnsafe,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Eviction {
    pub path: String,
    pub class: PathClass,
    pub bytes: u64,
    pub last_used_unix: u64,
    pub outcome: EvictionOutcome,
    pub freed_bytes: u64,
    pub partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

type RemoveResult = Result<u64, (EvictionOutcome, String, u64)>;

#[cfg(unix)]
mod fd_remove {
    use std::ffi::{CStr, CString, OsStr};
    use std::fs::File;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use rustix::fs::{
        AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, fstat, openat, renameat, statat, unlinkat,
    };
    use rustix::io::Errno;
    use rustix::path::Arg;

    use crate::storage_lease::{Hold, LeaseFreeze};

    use super::{
        EvictionOutcome, FileId, LOCK_FILES, LOCK_PROBE_DEPTH, RemoveResult, TOMBSTONE_PREFIX,
        is_tombstone,
    };

    const MAX_DEPTH: usize = 512;

    type EvictStep = Result<(), (EvictionOutcome, String)>;

    #[cfg(target_vendor = "apple")]
    fn id(st: &Stat, birth: u128) -> FileId {
        (device(st), st.st_ino, kind(st), birth)
    }

    #[cfg(not(target_vendor = "apple"))]
    const fn id(st: &Stat, birth: u128) -> FileId {
        (device(st), st.st_ino, kind(st), birth)
    }

    #[cfg(target_vendor = "apple")]
    fn device(st: &Stat) -> u64 {
        i64::from(st.st_dev).cast_unsigned()
    }

    #[cfg(not(target_vendor = "apple"))]
    const fn device(st: &Stat) -> u64 {
        st.st_dev
    }

    #[cfg(target_vendor = "apple")]
    fn kind(st: &Stat) -> u32 {
        u32::from(FileType::from_raw_mode(st.st_mode).as_raw_mode())
    }

    #[cfg(not(target_vendor = "apple"))]
    const fn kind(st: &Stat) -> u32 {
        FileType::from_raw_mode(st.st_mode).as_raw_mode()
    }

    fn nanos(sec: i64, nsec: u64) -> u128 {
        u128::try_from(sec).map_or(0, |s| s * 1_000_000_000 + u128::from(nsec))
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    const FD_ITSELF: AtFlags = AtFlags::EMPTY_PATH;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const FD_ITSELF: AtFlags = AtFlags::empty();

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn birth<P: Arg>(dir: impl AsFd, p: P, flags: AtFlags, _st: &Stat) -> u128 {
        use rustix::fs::{StatxFlags, statx};
        statx(dir, p, flags, StatxFlags::BTIME)
            .ok()
            .filter(|x| StatxFlags::from_bits_retain(x.stx_mask).contains(StatxFlags::BTIME))
            .map_or(0, |x| {
                nanos(x.stx_btime.tv_sec, u64::from(x.stx_btime.tv_nsec))
            })
    }

    #[cfg(target_vendor = "apple")]
    fn birth<P: Arg>(_dir: impl AsFd, _p: P, _flags: AtFlags, st: &Stat) -> u128 {
        nanos(
            st.st_birthtime,
            u64::try_from(st.st_birthtime_nsec).unwrap_or(0),
        )
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    fn birth<P: Arg>(_dir: impl AsFd, _p: P, _flags: AtFlags, _st: &Stat) -> u128 {
        0
    }

    fn id_fd(fd: &OwnedFd) -> Result<FileId, Errno> {
        let st = fstat(fd)?;
        Ok(id(&st, birth(fd, c"", FD_ITSELF, &st)))
    }

    pub(super) fn stat_at(dir: &OwnedFd, name: &CStr) -> Result<(Stat, FileId), Errno> {
        let st = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let fid = id(&st, birth(dir, name, AtFlags::SYMLINK_NOFOLLOW, &st));
        Ok((st, fid))
    }

    pub(super) fn path_id(path: &Path) -> Option<FileId> {
        let st = statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        Some(id(&st, birth(CWD, path, AtFlags::SYMLINK_NOFOLLOW, &st)))
    }

    #[cfg(test)]
    type AfterRenameHook = Option<Box<dyn Fn()>>;

    #[cfg(test)]
    thread_local! {
        pub(super) static FAIL_UNLINK: std::cell::RefCell<Option<CString>> =
            const { std::cell::RefCell::new(None) };
        pub(super) static AFTER_RENAME: std::cell::RefCell<AfterRenameHook> =
            const { std::cell::RefCell::new(None) };
    }

    fn disk_bytes(st: &Stat) -> u64 {
        u64::try_from(st.st_blocks).unwrap_or(0).saturating_mul(512)
    }

    fn bytes_freed_by_unlink(st: &Stat) -> u64 {
        if st.st_nlink > 1 { 0 } else { disk_bytes(st) }
    }

    fn is_dir(st: &Stat) -> bool {
        FileType::from_raw_mode(st.st_mode) == FileType::Directory
    }

    fn refuse(why: &str) -> (EvictionOutcome, String) {
        (EvictionOutcome::SkippedUnsafe, why.to_owned())
    }

    fn io(e: Errno) -> (EvictionOutcome, String) {
        (EvictionOutcome::Failed, std::io::Error::from(e).to_string())
    }

    pub(super) fn open_dir<P: Arg>(dir: impl AsFd, p: P) -> Result<OwnedFd, Errno> {
        openat(
            dir,
            p,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
    }

    fn list(dir: &OwnedFd) -> Result<Vec<CString>, Errno> {
        let mut names: Vec<CString> = Dir::read_from(dir)?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_owned())
            .filter(|n| n.as_bytes() != b"." && n.as_bytes() != b"..")
            .collect();
        names.sort();
        names.reverse();
        Ok(names)
    }

    pub(super) enum LockProbe {
        Absent,
        Held,
        Locked(File),
    }

    pub(super) fn lock_at<P: Arg>(dir: impl AsFd, p: P) -> LockProbe {
        let Ok(fd) = openat(
            dir,
            p,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            return LockProbe::Absent;
        };
        match fstat(&fd) {
            Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => {}
            _ => return LockProbe::Absent,
        }
        let f = File::from(fd);
        match f.try_lock() {
            Ok(()) => LockProbe::Locked(f),
            Err(_) => LockProbe::Held,
        }
    }

    fn lock_dir(dir: &OwnedFd, guards: &mut Vec<File>) -> EvictStep {
        for n in LOCK_FILES {
            match lock_at(dir, *n) {
                LockProbe::Absent => {}
                LockProbe::Locked(f) => guards.push(f),
                LockProbe::Held => {
                    return Err((
                        EvictionOutcome::SkippedLocked,
                        "a cargo/CI lock is held".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn lock_tree(dir: &OwnedFd, depth: usize, guards: &mut Vec<File>) -> EvictStep {
        lock_dir(dir, guards)?;
        if depth == 0 {
            return Ok(());
        }
        for n in list(dir).map_err(io)? {
            if let Ok(cfd) = open_dir(dir, n.as_c_str()) {
                lock_tree(&cfd, depth - 1, guards)?;
            }
        }
        Ok(())
    }

    #[derive(Clone, Copy)]
    pub(super) struct UnitRef<'a> {
        pub(super) root: &'a Path,
        pub(super) root_id: FileId,
        pub(super) name: &'a OsStr,
        pub(super) unit_id: FileId,
    }

    pub(super) fn remove_unit(
        unit: UnitRef<'_>,
        used_after: u64,
        hold_unleased: impl Fn() -> anyhow::Result<Hold>,
    ) -> RemoveResult {
        let mut freed = 0;
        remove_unit_inner(unit, used_after, hold_unleased, &mut freed)
            .map(|()| freed)
            .map_err(|(o, m)| (o, m, freed))
    }

    fn remove_unit_inner(
        unit: UnitRef<'_>,
        used_after: u64,
        hold_unleased: impl Fn() -> anyhow::Result<Hold>,
        freed: &mut u64,
    ) -> EvictStep {
        let UnitRef {
            root,
            root_id,
            name,
            unit_id,
        } = unit;
        let rfd = open_dir(CWD, root).map_err(|_| refuse("root is no longer a real directory"))?;
        if id_fd(&rfd).map_err(io)? != root_id {
            return Err(refuse("root changed since the scan"));
        }
        let name = CString::new(name.as_bytes()).map_err(|_| refuse("item name is not a path"))?;
        let name = name.as_c_str();
        let (st, sid) = stat_at(&rfd, name).map_err(|_| refuse("item vanished since the scan"))?;
        if sid != unit_id {
            return Err(refuse("item changed since the scan"));
        }
        if u64::try_from(st.st_mtime).unwrap_or(0) > used_after {
            return Err(refuse("item was used since the scan"));
        }
        let mut guards = Vec::new();
        lock_dir(&rfd, &mut guards)?;
        let hold_unleased = || -> Result<LeaseFreeze, (EvictionOutcome, String)> {
            match hold_unleased() {
                Ok(Hold::Unleased(freeze)) => Ok(freeze),
                Ok(Hold::LeasedBy(holder)) => Err((
                    EvictionOutcome::SkippedLocked,
                    format!("leased by {holder}"),
                )),
                Err(e) => Err((EvictionOutcome::SkippedLocked, e.to_string())),
            }
        };
        if !is_dir(&st) {
            let _no_new_leases = hold_unleased()?;
            unlinkat(&rfd, name, AtFlags::empty()).map_err(io)?;
            *freed += bytes_freed_by_unlink(&st);
            return Ok(());
        }
        let ufd = open_dir(&rfd, name).map_err(|_| refuse("item is no longer a real directory"))?;
        if id_fd(&ufd).map_err(io)? != unit_id {
            return Err(refuse("item changed since the scan"));
        }
        lock_tree(&ufd, LOCK_PROBE_DEPTH, &mut guards)?;
        let no_new_leases = hold_unleased()?;
        let tomb = CString::new(format!("{TOMBSTONE_PREFIX}{}", uuid::Uuid::now_v7()))
            .map_err(|_| refuse("tombstone name is not a path"))?;
        renameat(&rfd, name, &rfd, tomb.as_c_str()).map_err(io)?;
        drop(no_new_leases);
        drop(guards);
        #[cfg(test)]
        AFTER_RENAME.with(|f| {
            if let Some(f) = f.borrow().as_ref() {
                f();
            }
        });
        remove_tree(ufd, unit_id, root_id.0, freed)?;
        unlinkat(&rfd, tomb.as_c_str(), AtFlags::REMOVEDIR).map_err(io)
    }

    pub(super) fn remove_tombstones(root: &Path, root_id: FileId) -> Vec<(PathBuf, RemoveResult)> {
        let refused = |why| {
            let (outcome, why) = refuse(why);
            vec![(root.to_path_buf(), Err((outcome, why, 0)))]
        };
        let Ok(rfd) = open_dir(CWD, root) else {
            return refused("root is no longer a real directory");
        };
        if id_fd(&rfd).ok() != Some(root_id) {
            return refused("root changed since the scan");
        }
        let Ok(names) = list(&rfd) else {
            return Vec::new();
        };
        names
            .iter()
            .filter(|n| is_tombstone(OsStr::from_bytes(n.as_bytes())))
            .filter_map(|n| {
                let result = remove_tombstone(&rfd, n)?;
                Some((root.join(OsStr::from_bytes(n.as_bytes())), result))
            })
            .collect()
    }

    fn remove_tombstone(rfd: &OwnedFd, name: &CStr) -> Option<RemoveResult> {
        let (st, sid) = stat_at(rfd, name).ok()?;
        if !is_dir(&st) {
            return None;
        }
        let tfd = open_dir(rfd, name).ok()?;
        if id_fd(&tfd).ok() != Some(sid) {
            return None;
        }
        let mut guards = Vec::new();
        let mut freed = 0;
        Some(
            lock_dir(&tfd, &mut guards)
                .and_then(|()| remove_tree(tfd, sid, sid.0, &mut freed))
                .and_then(|()| unlinkat(rfd, name, AtFlags::REMOVEDIR).map_err(io))
                .map(|()| freed)
                .map_err(|(o, m)| (o, m, freed)),
        )
    }

    struct Frame {
        name: CString,
        id: FileId,
        pending: Vec<CString>,
    }

    fn remove_tree(unit_dir: OwnedFd, unit_id: FileId, dev: u64, freed: &mut u64) -> EvictStep {
        let mut top = list(&unit_dir).map_err(io)?;
        let mut cur = unit_dir;
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            let next = match stack.last_mut() {
                Some(f) => f.pending.pop(),
                None => top.pop(),
            };
            let Some(n) = next else {
                let Some(done) = stack.pop() else {
                    return Ok(());
                };
                let parent = open_dir(&cur, c"..").map_err(io)?;
                let expect = stack.last().map_or(unit_id, |f| f.id);
                if id_fd(&parent).map_err(io)? != expect {
                    return Err(refuse("parent changed during removal"));
                }
                cur = parent;
                unlinkat(&cur, done.name.as_c_str(), AtFlags::REMOVEDIR).map_err(io)?;
                continue;
            };
            let (st, sid) = stat_at(&cur, n.as_c_str()).map_err(io)?;
            if sid.0 != dev {
                return Err(refuse("crosses onto another filesystem"));
            }
            if !is_dir(&st) {
                #[cfg(test)]
                if FAIL_UNLINK.with(|f| f.borrow().as_deref() == Some(n.as_c_str())) {
                    return Err(io(Errno::ACCESS));
                }
                unlinkat(&cur, n.as_c_str(), AtFlags::empty()).map_err(io)?;
                *freed += bytes_freed_by_unlink(&st);
                continue;
            }
            if stack.len() >= MAX_DEPTH {
                return Err(refuse("directory tree is too deep"));
            }
            let child = open_dir(&cur, n.as_c_str()).map_err(io)?;
            if id_fd(&child).map_err(io)? != sid {
                return Err(refuse("directory changed during removal"));
            }
            let pending = list(&child).map_err(io)?;
            stack.push(Frame {
                name: n,
                id: sid,
                pending,
            });
            cur = child;
        }
    }
}

#[cfg(unix)]
fn remove_unit(
    unit: &Unit,
    used_after: u64,
    leases: &LeaseStore,
    janitor_roots: &[PathBuf],
) -> RemoveResult {
    match (unit.root_id, unit.id) {
        (Some(root_id), Some(_))
            if used_after != u64::MAX
                && measure(&unit.path, Some(root_id.0), &Mutex::default()).newest > used_after =>
        {
            Err((
                EvictionOutcome::SkippedUnsafe,
                "item was used since the scan".to_owned(),
                0,
            ))
        }
        (Some(root_id), Some(id)) => {
            let target = fd_remove::UnitRef {
                root: &unit.root,
                root_id,
                name: &unit.name,
                unit_id: id,
            };
            fd_remove::remove_unit(target, used_after, || {
                leases.hold_unleased(&unit.path, janitor_roots)
            })
        }
        _ => Err((
            EvictionOutcome::SkippedUnsafe,
            "item identity unknown".to_owned(),
            0,
        )),
    }
}

#[cfg(not(unix))]
fn remove_unit(
    _unit: &Unit,
    _used_after: u64,
    _leases: &LeaseStore,
    _janitor_roots: &[PathBuf],
) -> RemoveResult {
    Err((
        EvictionOutcome::SkippedUnsafe,
        "eviction is supported on unix only".to_string(),
        0,
    ))
}

#[cfg(unix)]
fn remove_tombstones(scan: &Scan) -> Vec<Eviction> {
    let class_roots = scan.classes.iter().flat_map(|c| {
        c.roots
            .iter()
            .zip(&c.root_ids)
            .map(move |(root, id)| (root, *id, c.class))
    });
    let unit_roots = scan
        .units
        .iter()
        .filter_map(|u| Some((&u.root, u.root_id, scan.class_of(u)?)));
    let mut swept = HashSet::new();
    let mut reported = Vec::new();
    for (root, id, class) in class_roots.chain(unit_roots) {
        let Some(id) = id else { continue };
        if !class.rebuildable() || !swept.insert((root, id)) {
            continue;
        }
        for (path, result) in fd_remove::remove_tombstones(root, id) {
            let result = outcome_of(result);
            let freed = result.2;
            reported.push(eviction(&path, class, freed, 0, result));
        }
    }
    reported
}

#[cfg(not(unix))]
fn remove_tombstones(_scan: &Scan) -> Vec<Eviction> {
    Vec::new()
}

fn outcome_of(result: RemoveResult) -> (EvictionOutcome, Option<String>, u64) {
    match result {
        Ok(freed) => (EvictionOutcome::Deleted, None, freed),
        Err((outcome, why, freed)) => (outcome, Some(why), freed),
    }
}

type EvictionResult = (EvictionOutcome, Option<String>, u64);

fn eviction(
    path: &Path,
    class: PathClass,
    bytes: u64,
    last_used_unix: u64,
    (outcome, error, freed_bytes): EvictionResult,
) -> Eviction {
    Eviction {
        path: path.display().to_string(),
        class,
        bytes,
        last_used_unix,
        outcome,
        freed_bytes,
        partial: outcome != EvictionOutcome::Deleted && freed_bytes > 0,
        error,
    }
}

fn evict(
    unit: &Unit,
    used_after: u64,
    leases: &LeaseStore,
    janitor_roots: &[PathBuf],
) -> (EvictionOutcome, Option<String>, u64) {
    outcome_of(remove_unit(unit, used_after, leases, janitor_roots))
}

fn apply(
    scan: &Scan,
    plan: &[usize],
    used_after: &HashMap<usize, u64>,
    dry_run: bool,
    leases: &LeaseStore,
) -> Vec<Eviction> {
    plan.iter()
        .filter_map(|&i| {
            let u = scan.units.get(i)?;
            let class = scan.class_of(u)?;
            let result = if dry_run {
                (EvictionOutcome::Planned, None, 0)
            } else {
                evict(
                    u,
                    used_after.get(&i).copied().unwrap_or(u64::MAX),
                    leases,
                    &scan.janitor_roots,
                )
            };
            Some(eviction(&u.path, class, u.bytes, u.newest_unix, result))
        })
        .collect()
}

pub(crate) fn now_unix() -> anyhow::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| anyhow::anyhow!("system clock is before the unix epoch"))
}

fn parse_stored(scope: &str, raw: &str, local: &str) -> anyhow::Result<QuotaConfig> {
    let invalid = |e: serde_json::Error| {
        anyhow::anyhow!(
            "stored storage quota config for {scope} is invalid ({e}); rewrite it with storage.quota.config.upsert"
        )
    };
    let mut cfg: QuotaConfig = serde_json::from_str(raw).map_err(invalid)?;
    let legacy: LegacyBudgetMembers = serde_json::from_str(raw).map_err(invalid)?;
    drop_legacy_budget_members(&mut cfg, &legacy, scope, local);
    Ok(cfg)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LegacyBudgetMembers {
    budgets: Vec<LegacyBudgetMember>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LegacyBudgetMember {
    member: Option<String>,
}

fn drop_legacy_budget_members(
    cfg: &mut QuotaConfig,
    legacy: &LegacyBudgetMembers,
    scope: &str,
    local: &str,
) {
    let members: Vec<Option<&str>> = legacy.budgets.iter().map(|b| b.member.as_deref()).collect();
    if members.iter().all(Option::is_none) {
        return;
    }
    let mut idx = 0;
    cfg.budgets.retain(|_| {
        let keep = members
            .get(idx)
            .copied()
            .flatten()
            .is_none_or(|m| m == local);
        idx += 1;
        keep
    });
    tracing::warn!(
        scope,
        "storage quota budgets carry the removed `member` field; rewrite the row with storage.quota.config.upsert, using scope member:<id> for member-specific budgets"
    );
}

#[derive(Debug, Default)]
struct RunnerPaths {
    slot_root: Option<PathBuf>,
    sccache: Option<PathBuf>,
}

impl RunnerPaths {
    fn derive(orca_home: Option<&Path>, runner_home: Option<&Path>) -> Self {
        let env = crate::ci_runner::config_dirs(orca_home)
            .into_iter()
            .find(|d| d.join(".runner").is_file())
            .map(|d| {
                let raw = std::fs::read_to_string(d.join("config.yaml")).unwrap_or_default();
                crate::ci_runner::job_env(&raw, &d)
            })
            .unwrap_or_default();
        Self {
            slot_root: crate::ci_runner::slot_root(runner_home),
            sccache: crate::ci_runner::sccache_dir(&env, runner_home),
        }
    }

    fn local(home: Option<&Path>) -> Self {
        let runner_home = crate::ci_runner::runner_home().or_else(|| home.map(Path::to_path_buf));
        Self::derive(files::ops::orca_home().as_deref(), runner_home.as_deref())
    }
}

fn ci_runner_default(paths: &RunnerPaths) -> QuotaConfig {
    let budget = |class, budget_bytes, max_age_days: u64, roots: &[&str]| ClassBudget {
        class,
        budget_bytes,
        roots: roots.iter().map(ToString::to_string).collect(),
        max_age_secs: Some(max_age_days * DAY_SECS),
    };
    let mut bases = Vec::new();
    let mut budgets = Vec::new();
    if let Some(slot) = &paths.slot_root {
        bases.push(slot.display().to_string());
        let root = slot.join("*/*/*").display().to_string();
        budgets.push(budget(
            PathClass::CargoTarget,
            60 * GIB,
            7,
            &[root.as_str()],
        ));
    }
    if let Some(dir) = &paths.sccache
        && let Some(parent) = dir.parent()
    {
        let parent = parent.display().to_string();
        if !bases.contains(&parent) {
            bases.push(parent);
        }
        let root = dir.display().to_string();
        budgets.push(budget(PathClass::Sccache, 20 * GIB, 30, &[root.as_str()]));
    }
    QuotaConfig {
        enabled: Some(true),
        bases,
        budgets,
        build_cache_keep_bytes: Some(20 * GIB),
        prune_dangling_images: Some(true),
        auto_apply: Some(true),
        ..QuotaConfig::default()
    }
}

fn legacy_runner_cache_layer(dir: &str, cap_gb: u64) -> QuotaConfig {
    let dir = Path::new(dir);
    QuotaConfig {
        enabled: Some(true),
        bases: dir
            .parent()
            .map(|p| p.display().to_string())
            .into_iter()
            .collect(),
        budgets: vec![ClassBudget {
            class: PathClass::CiCache,
            budget_bytes: cap_gb.saturating_mul(GIB),
            roots: vec![dir.join(ACT_CACHE_BLOBS).display().to_string()],
            max_age_secs: None,
        }],
        ..QuotaConfig::default()
    }
}

struct LocalMember<'a> {
    id: &'a str,
    classes: &'a [String],
    home: Option<&'a Path>,
}

fn layers_for(
    stored: &HashMap<String, String>,
    legacy: Option<&str>,
    runner_cache: Option<(&str, u64)>,
    here: &LocalMember<'_>,
) -> (Vec<(String, QuotaConfig)>, Vec<String>) {
    let LocalMember {
        id: local,
        classes,
        home,
    } = *here;
    let mut layers = Vec::new();
    let mut unparseable = Vec::new();
    let mut push = |name: String, parsed: anyhow::Result<QuotaConfig>| match parsed {
        Ok(cfg) => layers.push((name, cfg)),
        Err(e) => {
            tracing::warn!(error = %e, "storage quota layer skipped");
            unparseable.push(format!("{name}: unparseable"));
        }
    };
    let fleet = Scope::Fleet.token();
    if let Some(raw) = stored.get(&fleet) {
        push(fleet.clone(), parse_stored(&fleet, raw, local));
    }
    for class in classes {
        let token = Scope::Class(class.clone()).token();
        match stored.get(&token) {
            Some(raw) => push(token.clone(), parse_stored(&token, raw, local)),
            None if class == CI_RUNNER_CLASS => push(
                format!("{token} (default)"),
                Ok(ci_runner_default(&RunnerPaths::local(home))),
            ),
            None => {}
        }
    }
    if let Some((dir, cap_gb)) = runner_cache {
        push(
            LEGACY_RUNNER_CACHE_DIR_KEY.to_owned(),
            Ok(legacy_runner_cache_layer(dir, cap_gb)),
        );
    }
    let member = Scope::Member(local.to_owned()).token();
    match (stored.get(&member), legacy) {
        (Some(raw), _) => push(member.clone(), parse_stored(&member, raw, local)),
        (None, Some(raw)) => push(CONFIG_KEY.to_owned(), parse_stored(CONFIG_KEY, raw, local)),
        (None, None) => {}
    }
    (layers, unparseable)
}

fn merge_layers(layers: &[(String, QuotaConfig)]) -> Option<QuotaConfig> {
    let mut iter = layers.iter();
    let mut acc = iter.next()?.1.clone();
    for (name, l) in iter {
        acc.enabled = l.enabled.or(acc.enabled);
        if name == LEGACY_RUNNER_CACHE_DIR_KEY {
            for b in &l.bases {
                if !acc.bases.contains(b) {
                    acc.bases.push(b.clone());
                }
            }
        } else if !l.bases.is_empty() {
            acc.bases.clone_from(&l.bases);
        }
        acc.floor_pct = l.floor_pct.or(acc.floor_pct);
        acc.floor_min_age_secs = l.floor_min_age_secs.or(acc.floor_min_age_secs);
        acc.floor_max_bytes = l.floor_max_bytes.or(acc.floor_max_bytes);
        acc.floor_max_units = l.floor_max_units.or(acc.floor_max_units);
        acc.build_cache_keep_bytes = l.build_cache_keep_bytes.or(acc.build_cache_keep_bytes);
        acc.prune_dangling_images = l.prune_dangling_images.or(acc.prune_dangling_images);
        acc.max_lease_secs = l.max_lease_secs.or(acc.max_lease_secs);
        acc.auto_apply = l.auto_apply.or(acc.auto_apply);
        let overridden: HashSet<PathClass> = l.budgets.iter().map(|b| b.class).collect();
        acc.budgets.retain(|b| !overridden.contains(&b.class));
        acc.budgets.extend(l.budgets.iter().cloned());
    }
    Some(acc)
}

struct Loaded {
    layers: Vec<String>,
    config: QuotaConfig,
}

fn load_config(home: Option<&Path>) -> anyhow::Result<(Option<Loaded>, Vec<String>)> {
    let local = system::host_identity::machine_id().to_owned();
    let classes = member_classes(files::ops::orca_home().as_deref());
    let (stored, ignored, legacy, runner_dir, runner_cap) =
        db::pool::with_pooled_or_open(|conn| {
            let rows = db::config_store::list(conn, Some(CONFIG_NOUN), None)?;
            let (stored, ignored) = trusted_by_name(rows, &local, |w| writer_is_admin(conn, w));
            Ok((
                stored,
                ignored,
                db::settings::get(conn, CONFIG_KEY)?,
                db::settings::get(conn, LEGACY_RUNNER_CACHE_DIR_KEY)?,
                db::settings::get(conn, LEGACY_RUNNER_CACHE_CAP_KEY)?,
            ))
        })?;
    if !ignored.is_empty() {
        tracing::warn!(
            ?ignored,
            "storage quota rows ignored: not written by this member's admin path"
        );
    }
    let legacy = legacy.filter(|s| !s.trim().is_empty());
    let runner_dir = runner_dir
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty());
    let runner_cap = runner_cap
        .and_then(|c| c.trim().parse().ok())
        .unwrap_or(LEGACY_RUNNER_CACHE_DEFAULT_CAP_GB);
    let runner_cache = runner_dir.as_deref().map(|d| (d, runner_cap));
    let (layers, unparseable) = layers_for(
        &stored,
        legacy.as_deref(),
        runner_cache,
        &LocalMember {
            id: &local,
            classes: &classes,
            home,
        },
    );
    let mut ignored = ignored;
    ignored.extend(unparseable);
    let loaded = merge_layers(&layers).map(|config| Loaded {
        layers: layers.into_iter().map(|(n, _)| n).collect(),
        config,
    });
    Ok((loaded, ignored))
}

pub(crate) fn canonical_home(home: Option<&Path>) -> Option<PathBuf> {
    home.and_then(|h| std::fs::canonicalize(h).ok())
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct StorageQuotaListArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ClassReport {
    pub class: PathClass,
    pub budget_bytes: u64,
    pub used_bytes: u64,
    pub over_budget: bool,
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<RefusedRoot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crossing: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct VolumeReport {
    pub mount: String,
    pub total_bytes: u64,
    pub avail_bytes: u64,
    pub floor_bytes: u64,
    pub below_floor: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StorageQuotaListOutput {
    pub configured: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "Scopes the effective config was merged from, least specific first.")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Stored scopes skipped because their writer could not be trusted, as `name@owner`."
    )]
    pub ignored_layers: Vec<String>,
    pub floor_pct: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused_bases: Vec<RefusedRoot>,
    pub classes: Vec<ClassReport>,
    pub volumes: Vec<VolumeReport>,
}

fn report(
    cfg: &QuotaConfig,
    layers: Vec<String>,
    ignored_layers: Vec<String>,
    scan: &Scan,
) -> StorageQuotaListOutput {
    let floor_pct = cfg.floor_pct();
    let classes = scan
        .classes
        .iter()
        .enumerate()
        .map(|(idx, c)| {
            let used_bytes = class_used(scan, idx);
            ClassReport {
                class: c.class,
                budget_bytes: c.budget_bytes,
                used_bytes,
                over_budget: used_bytes > c.budget_bytes,
                roots: c.roots.iter().map(|r| r.display().to_string()).collect(),
                refused: c.refused.clone(),
                crossing: scan
                    .units
                    .iter()
                    .filter(|u| u.class_idx == idx && u.guards.crosses)
                    .map(|u| u.path.display().to_string())
                    .collect(),
            }
        })
        .collect();
    let mut volumes: Vec<VolumeReport> = scan
        .volumes
        .iter()
        .map(|(mount, v)| {
            let floor = floor_bytes(v.total, floor_pct);
            VolumeReport {
                mount: mount.clone(),
                total_bytes: v.total,
                avail_bytes: v.avail,
                floor_bytes: floor,
                below_floor: v.avail < floor,
            }
        })
        .collect();
    volumes.sort_by(|a, b| a.mount.cmp(&b.mount));
    StorageQuotaListOutput {
        configured: true,
        enabled: cfg.enabled(),
        layers,
        ignored_layers,
        floor_pct,
        refused_bases: scan.refused_bases.clone(),
        classes,
        volumes,
    }
}

fn cached_list(key: &str) -> Option<StorageQuotaListOutput> {
    LIST_CACHE
        .lock()
        .ok()?
        .as_ref()
        .filter(|(at, k, _)| k == key && at.elapsed() < LIST_TTL)
        .map(|(_, _, out)| out.clone())
}

fn invalidate_list_cache() {
    if let Ok(mut g) = LIST_CACHE.lock() {
        LIST_GENERATION.fetch_add(1, Ordering::SeqCst);
        *g = None;
    }
}

fn store_list(generation: u64, key: String, out: &StorageQuotaListOutput) {
    if let Ok(mut g) = LIST_CACHE.lock()
        && LIST_GENERATION.load(Ordering::SeqCst) == generation
    {
        *g = Some((Instant::now(), key, out.clone()));
    }
}

#[orca_tool(
    id = "a5c6b426-8219-71c6-94be-9b225cbedcd9",
    domain = "storage.quota",
    verb = "list",
    description = "Usage of each declared path class against its budget, and free space of every volume a root lives on against the free floor. Reads only; results are cached for a minute."
)]
async fn storage_quota_list(
    _args: StorageQuotaListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageQuotaListOutput> {
    let out = quota_list(ctx.config.env.home.as_deref()).await?;
    if ctx.owner_cli() || ctx.relay_caller().is_some_and(|c| c.satisfies("admin")) {
        Ok(out)
    } else {
        Ok(without_policy(out))
    }
}

fn without_policy(out: StorageQuotaListOutput) -> StorageQuotaListOutput {
    StorageQuotaListOutput {
        configured: false,
        enabled: false,
        layers: Vec::new(),
        ignored_layers: Vec::new(),
        floor_pct: 0,
        refused_bases: Vec::new(),
        classes: out
            .classes
            .into_iter()
            .map(|c| ClassReport {
                class: c.class,
                budget_bytes: 0,
                used_bytes: c.used_bytes,
                over_budget: false,
                roots: Vec::new(),
                refused: Vec::new(),
                crossing: Vec::new(),
            })
            .collect(),
        volumes: out
            .volumes
            .into_iter()
            .map(|v| VolumeReport {
                mount: v.mount,
                total_bytes: v.total_bytes,
                avail_bytes: v.avail_bytes,
                floor_bytes: 0,
                below_floor: false,
            })
            .collect(),
    }
}

async fn quota_list(home: Option<&Path>) -> anyhow::Result<StorageQuotaListOutput> {
    let home = canonical_home(home);
    let (loaded, ignored_layers) = load_config(home.as_deref())?;
    let Some(Loaded {
        layers,
        config: cfg,
    }) = loaded
    else {
        return Ok(StorageQuotaListOutput {
            configured: false,
            enabled: false,
            layers: Vec::new(),
            ignored_layers,
            floor_pct: DEFAULT_FLOOR_PCT,
            refused_bases: Vec::new(),
            classes: Vec::new(),
            volumes: Vec::new(),
        });
    };
    let key = format!(
        "{}|{}|{}",
        layers.join(","),
        ignored_layers.join(","),
        serde_json::to_string(&cfg)?
    );
    if let Some(hit) = cached_list(&key) {
        return Ok(hit);
    }
    let generation = LIST_GENERATION.load(Ordering::SeqCst);
    let out = tokio::task::spawn_blocking(move || {
        let s = scan(&cfg, home.as_deref(), None, &mut local_volumes());
        report(&cfg, layers, ignored_layers, &s)
    })
    .await?;
    store_list(generation, key, &out);
    Ok(out)
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct StorageQuotaEnforceArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StorageQuotaEnforceOutput {
    pub dry_run: bool,
    pub evictions: Vec<Eviction>,
    pub freed_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floor_shortfalls: Vec<FloorShortfall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build_cache: Vec<BuildCachePrune>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dangling_images: Vec<DanglingImagePrune>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Configured bases refused on this member; nothing under them was considered."
    )]
    pub refused_bases: Vec<RefusedRoot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused_roots: Vec<RefusedRoot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Storage leases past their expiry: listed on a dry run, dropped otherwise."
    )]
    pub expired_leases: Vec<crate::storage_lease::Lease>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BuildCachePrune {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Runtime that ran the prune; absent when no registered runtime supports it."
    )]
    pub runtime: Option<String>,
    pub keep_bytes: u64,
    #[schemars(description = "Runtime-native cache entry ids planned (dry run) or removed.")]
    pub items: Vec<String>,
    pub reclaimed_bytes: u64,
    pub pruned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

const NO_BUILD_CACHE_RUNTIME: &str = "no runtime supports build-cache prune";

async fn prune_build_caches(
    adapters: &[std::sync::Arc<dyn container_runtime::RuntimeAdapter>],
    keep_bytes: u64,
    dry_run: bool,
) -> Vec<BuildCachePrune> {
    let mut out = Vec::new();
    for a in adapters.iter().filter(|a| a.supports_build_cache_prune()) {
        let mut p = BuildCachePrune {
            runtime: Some(a.kind().as_str().to_owned()),
            keep_bytes,
            items: Vec::new(),
            reclaimed_bytes: 0,
            pruned: false,
            error: None,
        };
        match a.prune_build_cache(keep_bytes, dry_run).await {
            Ok(r) => {
                p.items = r.items;
                p.reclaimed_bytes = r.reclaimed_bytes;
                p.pruned = !dry_run;
            }
            Err(e) => p.error = Some(e.to_string()),
        }
        out.push(p);
    }
    if out.is_empty() {
        out.push(BuildCachePrune {
            runtime: None,
            keep_bytes,
            items: Vec::new(),
            reclaimed_bytes: 0,
            pruned: false,
            error: Some(NO_BUILD_CACHE_RUNTIME.to_owned()),
        });
    }
    out
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DanglingImagePrune {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Runtime that ran the prune; absent when no registered runtime supports it."
    )]
    pub runtime: Option<String>,
    #[schemars(description = "Runtime-native image ids planned (dry run) or removed.")]
    pub items: Vec<String>,
    pub reclaimed_bytes: u64,
    pub pruned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

const NO_DANGLING_IMAGE_RUNTIME: &str = "no runtime supports dangling-image prune";

async fn prune_dangling_images(
    adapters: &[std::sync::Arc<dyn container_runtime::RuntimeAdapter>],
    dry_run: bool,
) -> Vec<DanglingImagePrune> {
    let mut out = Vec::new();
    for a in adapters
        .iter()
        .filter(|a| a.supports_dangling_image_prune())
    {
        let mut p = DanglingImagePrune {
            runtime: Some(a.kind().as_str().to_owned()),
            items: Vec::new(),
            reclaimed_bytes: 0,
            pruned: false,
            error: None,
        };
        match a.prune_dangling_images(dry_run).await {
            Ok(r) => {
                p.items = r.items;
                p.reclaimed_bytes = r.reclaimed_bytes;
                p.pruned = !dry_run;
            }
            Err(e) => p.error = Some(e.to_string()),
        }
        out.push(p);
    }
    if out.is_empty() {
        out.push(DanglingImagePrune {
            runtime: None,
            items: Vec::new(),
            reclaimed_bytes: 0,
            pruned: false,
            error: Some(NO_DANGLING_IMAGE_RUNTIME.to_owned()),
        });
    }
    out
}

struct EnforceState {
    lock_dir: PathBuf,
    leases: LeaseStore,
}

impl EnforceState {
    fn local() -> anyhow::Result<Self> {
        let lock_dir = files::ops::orca_home()
            .ok_or_else(|| anyhow::anyhow!("no orca home to hold the storage quota lock in"))?;
        Ok(Self {
            lock_dir,
            leases: LeaseStore::local()?,
        })
    }

    fn lock_across_processes(&self) -> std::io::Result<std::fs::File> {
        std::fs::create_dir_all(&self.lock_dir)?;
        let lock = std::fs::File::create(self.lock_dir.join(ENFORCE_LOCK_FILE))?;
        lock.lock()?;
        Ok(lock)
    }
}

pub(crate) type Pins = std::collections::BTreeMap<String, (PathClass, u64)>;

fn pinned_only(s: &Scan, evict: &[usize], pins: &Pins) -> (Vec<usize>, Vec<Eviction>) {
    let skip = |path: &Path, class, bytes, last, why: &str| {
        eviction(
            path,
            class,
            bytes,
            last,
            (EvictionOutcome::SkippedUnsafe, Some(why.to_owned()), 0),
        )
    };
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = HashSet::new();
    for &i in evict {
        let Some(u) = s.units.get(i) else { continue };
        let key = u.path.display().to_string();
        let Some((class, pinned_newest)) = pins.get(&key) else {
            continue;
        };
        seen.insert(key);
        if u.newest_unix <= *pinned_newest {
            kept.push(i);
        } else {
            skipped.push(skip(
                &u.path,
                *class,
                u.bytes,
                u.newest_unix,
                "used since the plan",
            ));
        }
    }
    for (path, (class, last)) in pins {
        if !seen.contains(path) {
            skipped.push(skip(
                Path::new(path),
                *class,
                0,
                *last,
                "no longer eligible: gone, locked, in use or recently used",
            ));
        }
    }
    (kept, skipped)
}

async fn enforce_with(
    cfg: QuotaConfig,
    home: Option<PathBuf>,
    dry_run: bool,
    state: EnforceState,
) -> anyhow::Result<StorageQuotaEnforceOutput> {
    enforce_scoped(cfg, home, dry_run, state, None).await
}

async fn enforce_scoped(
    cfg: QuotaConfig,
    home: Option<PathBuf>,
    dry_run: bool,
    state: EnforceState,
    pins: Option<Pins>,
) -> anyhow::Result<StorageQuotaEnforceOutput> {
    let _serial = ENFORCE_LOCK.lock().await;
    let limits = cfg.floor_limits();
    let (evictions, floor_shortfalls, refused_bases, refused_roots, expired_leases) =
        tokio::task::spawn_blocking(move || {
            let _other_processes_wait = state.lock_across_processes()?;
            let expired_leases = if dry_run {
                state.leases.expired()?
            } else {
                state.leases.remove_expired()?
            };
            let s = scan(
                &cfg,
                home.as_deref(),
                Some(&state.leases),
                &mut local_volumes(),
            );
            let mut evictions = if dry_run {
                Vec::new()
            } else {
                remove_tombstones(&s)
            };
            let plan = plan_evictions(&s, limits, now_unix()?);
            let evict = match &pins {
                Some(p) => {
                    let (kept, skipped) = pinned_only(&s, &plan.evict, p);
                    evictions.extend(skipped);
                    kept
                }
                None => plan.evict.clone(),
            };
            evictions.extend(apply(&s, &evict, &plan.used_after, dry_run, &state.leases));
            let refused_roots = s.classes.iter().flat_map(|c| c.refused.clone()).collect();
            anyhow::Ok((
                evictions,
                plan.shortfalls,
                s.refused_bases,
                refused_roots,
                expired_leases,
            ))
        })
        .await??;
    let freed_bytes = evictions
        .iter()
        .map(|e| {
            if e.outcome == EvictionOutcome::Planned {
                e.bytes
            } else {
                e.freed_bytes
            }
        })
        .sum();
    if !dry_run {
        invalidate_list_cache();
    }
    Ok(StorageQuotaEnforceOutput {
        dry_run,
        evictions,
        freed_bytes,
        floor_shortfalls,
        build_cache: Vec::new(),
        dangling_images: Vec::new(),
        refused_bases,
        refused_roots,
        expired_leases,
    })
}

pub(crate) async fn enforce_pinned(
    cfg: QuotaConfig,
    home: Option<PathBuf>,
    pins: Pins,
) -> anyhow::Result<StorageQuotaEnforceOutput> {
    let home = canonical_home(home.as_deref());
    let out = enforce_scoped(cfg, home, false, EnforceState::local()?, Some(pins)).await?;
    record(&out).await;
    Ok(out)
}

pub(crate) async fn enforce(
    cfg: QuotaConfig,
    home: Option<PathBuf>,
    dry_run: bool,
) -> anyhow::Result<StorageQuotaEnforceOutput> {
    let keep = cfg.build_cache_keep_bytes;
    let dangling = cfg.prune_dangling_images.unwrap_or(false);
    let home = canonical_home(home.as_deref());
    let mut out = enforce_with(cfg, home, dry_run, EnforceState::local()?).await?;
    if let Some(keep) = keep {
        out.build_cache =
            prune_build_caches(&containers::registered_adapters(), keep, dry_run).await;
    }
    if dangling {
        out.dangling_images =
            prune_dangling_images(&containers::registered_adapters(), dry_run).await;
    }
    if !dry_run {
        record(&out).await;
    }
    Ok(out)
}

fn enforce_title(out: &StorageQuotaEnforceOutput, host: &str) -> String {
    if out.freed_bytes > 0 {
        format!(
            "storage quota janitor freed {} MiB on {host}",
            out.freed_bytes / 1_048_576
        )
    } else {
        format!("storage quota janitor needs attention on {host}")
    }
}

async fn record(out: &StorageQuotaEnforceOutput) {
    log_enforce_outcome(out);
    notify_enforce_outcome(out).await;
}

fn log_enforce_outcome(out: &StorageQuotaEnforceOutput) {
    for e in &out.evictions {
        let line = format!(
            "[storage.quota] {:?}{} {} ({} of {} MiB freed, {:?}){}",
            e.outcome,
            if e.partial { " partial" } else { "" },
            e.path,
            e.freed_bytes / 1_048_576,
            e.bytes / 1_048_576,
            e.class,
            e.error
                .as_deref()
                .map(|m| format!(": {m}"))
                .unwrap_or_default()
        );
        tracing::info!("{}", scrub::scrub_line(&line));
    }
    for s in &out.floor_shortfalls {
        let line = format!(
            "[storage.quota] floor unreachable on {}: need {} MiB free, eligible items reach {} MiB; floor eviction skipped",
            s.volume,
            s.need_bytes / 1_048_576,
            s.reachable_bytes / 1_048_576
        );
        tracing::warn!("{}", scrub::scrub_line(&line));
    }
    for b in &out.build_cache {
        let runtime = b.runtime.as_deref().unwrap_or("-");
        if let Some(e) = &b.error {
            let line = format!("[storage.quota] {runtime} build cache prune failed: {e}");
            tracing::warn!("{}", scrub::scrub_line(&line));
        } else {
            let line = format!(
                "[storage.quota] {runtime} build cache pruned to {} MiB ({} item(s), {} MiB reclaimed)",
                b.keep_bytes / 1_048_576,
                b.items.len(),
                b.reclaimed_bytes / 1_048_576
            );
            tracing::info!("{}", scrub::scrub_line(&line));
        }
    }
    for d in &out.dangling_images {
        let runtime = d.runtime.as_deref().unwrap_or("-");
        if let Some(e) = &d.error {
            let line = format!("[storage.quota] {runtime} dangling image prune failed: {e}");
            tracing::warn!("{}", scrub::scrub_line(&line));
        } else {
            let line = format!(
                "[storage.quota] {runtime} dangling images pruned ({} item(s), {} MiB reclaimed)",
                d.items.len(),
                d.reclaimed_bytes / 1_048_576
            );
            tracing::info!("{}", scrub::scrub_line(&line));
        }
    }
    for r in &out.refused_bases {
        let line = format!("[storage.quota] base {} refused: {}", r.path, r.reason);
        tracing::warn!("{}", scrub::scrub_line(&line));
    }
    for r in &out.refused_roots {
        let line = format!("[storage.quota] root {} refused: {}", r.path, r.reason);
        tracing::warn!("{}", scrub::scrub_line(&line));
    }
}

fn prune_errors<'a>(
    results: impl Iterator<Item = (Option<&'a String>, Option<&'a str>)>,
    fallback: &str,
) -> Vec<String> {
    results
        .filter_map(|(error, runtime)| {
            error.map(|e| format!("{}: {e}", runtime.unwrap_or(fallback)))
        })
        .collect()
}

fn suffix_when(items: &[String], label: &str) -> String {
    if items.is_empty() {
        String::new()
    } else {
        format!("{label}({})", items.join(", "))
    }
}

async fn notify_enforce_outcome(out: &StorageQuotaEnforceOutput) {
    let count = |want: EvictionOutcome| out.evictions.iter().filter(|e| e.outcome == want).count();
    let (deleted, failed) = (
        count(EvictionOutcome::Deleted),
        count(EvictionOutcome::Failed),
    );
    let partial = out.evictions.iter().filter(|e| e.partial).count();
    let short = out.floor_shortfalls.len();
    let refusals: Vec<String> = out
        .refused_bases
        .iter()
        .chain(&out.refused_roots)
        .map(|r| format!("{}: {}", r.path, r.reason))
        .collect();
    let refused = refusals.len();
    let cache_errors = prune_errors(
        out.build_cache
            .iter()
            .map(|b| (b.error.as_ref(), b.runtime.as_deref())),
        "build cache",
    );
    let image_errors = prune_errors(
        out.dangling_images
            .iter()
            .map(|d| (d.error.as_ref(), d.runtime.as_deref())),
        "dangling images",
    );
    let any_failure = failed > 0
        || partial > 0
        || refused > 0
        || !cache_errors.is_empty()
        || !image_errors.is_empty();
    if deleted == 0 && short == 0 && !any_failure {
        return;
    }
    let host = sysinfo::System::host_name().unwrap_or_else(|| "this host".to_owned());
    let severity = if short > 0 {
        Severity::Critical
    } else if any_failure {
        Severity::Warn
    } else {
        Severity::Info
    };
    let body = scrub::scrub_line(&format!(
        "Storage janitor on {host} evicted {deleted} item(s), freeing {} MiB; {failed} failed ({partial} partially deleted); {short} volume(s) below the free floor with too little eligible data to recover it; {refused} configured base(s) or root(s) refused{}{}{}.",
        out.freed_bytes / 1_048_576,
        suffix_when(&refusals, " "),
        suffix_when(&cache_errors, "; build cache prune failed "),
        suffix_when(&image_errors, "; dangling image prune failed "),
    ))
    .into_owned();
    let event = Event::new(
        EventClass::Alert,
        severity,
        enforce_title(out, &host),
        "storage.quota.enforce",
    )
    .with_host(host)
    .with_body(body);
    for outcome in notifications::emit(&event).await {
        if let Err(e) = outcome.result {
            tracing::warn!(backend = %outcome.backend, error = %e, "storage quota notification failed");
        }
    }
}

#[orca_tool(
    id = "a0634e73-477a-7da8-bb06-9a57462373b9",
    domain = "storage.quota",
    verb = "enforce",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Delete items older than their class's max age, then least-recently-used items in rebuildable path classes (`cargo-target`, `ci-cache`, `sccache`, `tmp`) until every class is within budget, then (bounded by min age and per-run caps) until every volume is above the free floor. Never touches anything outside a declared root, and skips items whose cargo/CI lock is held. With `buildCacheKeepBytes` set, also prunes the build cache of every container runtime that supports it; with `pruneDanglingImages`, removes their dangling images. `dryRun` lists exactly what would be deleted and deletes nothing.\n\nEach directory item is renamed to a tombstone while its cargo/CI locks are held, so a build that starts after that recreates the item fresh rather than writing into the tree being deleted. An item modified after the scan but before its removal begins is skipped; a writer that holds no lock while the item is being removed is not protected. Tombstones left by an interrupted run are deleted on the next executing run."
)]
async fn storage_quota_enforce(
    _args: StorageQuotaEnforceArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageQuotaEnforceOutput> {
    let home = canonical_home(ctx.config.env.home.as_deref());
    let loaded = load_config(home.as_deref())?.0.ok_or_else(|| {
        anyhow::anyhow!("no storage quota configured; set one with storage.quota.config.upsert")
    })?;
    enforce(loaded.config, ctx.config.env.home.clone(), ctx.dry_run()).await
}

#[derive(Debug)]
struct BaseRefused {
    path: String,
    reason: String,
}

impl std::fmt::Display for BaseRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a base was refused")
    }
}

impl std::error::Error for BaseRefused {}

fn base_refused(path: &str, reason: &str) -> anyhow::Error {
    anyhow::Error::new(BaseRefused {
        path: path.to_owned(),
        reason: reason.to_owned(),
    })
}

fn reveal_refusal_in_dev(err: anyhow::Error, dev_mode: contract::config::DevMode) -> anyhow::Error {
    match err.downcast_ref::<BaseRefused>() {
        Some(r) if dev_mode.is_on() => anyhow::anyhow!("base `{}` refused: {}", r.path, r.reason),
        _ => err,
    }
}

pub(crate) fn check_base_structure(base: &str, home: Option<&Path>) -> Result<(), &'static str> {
    let path = PathBuf::from(utils::path::expand_tilde(base));
    if !path.is_absolute() {
        return Err("is not absolute");
    }
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err("contains `..`");
    }
    if path.parent().is_none() {
        return Err("is the filesystem root");
    }
    if let Some(home) = home
        && home.starts_with(&path)
    {
        return Err("is the home directory or one of its ancestors");
    }
    if SYSTEM_DIRS.iter().any(|s| Path::new(s).starts_with(&path)) {
        return Err("is or contains a system directory");
    }
    Ok(())
}

fn validate(cfg: &QuotaConfig, home: Option<&Path>, check_bases: bool) -> anyhow::Result<()> {
    if let Some(p) = cfg.floor_pct
        && p > MAX_FLOOR_PCT
    {
        anyhow::bail!("floorPct {p} exceeds the maximum of {MAX_FLOOR_PCT}");
    }
    if let Some(secs) = cfg.max_lease_secs
        && !(1..=MAX_LEASE_SECS).contains(&secs)
    {
        anyhow::bail!("maxLeaseSecs {secs} must be between 1 and {MAX_LEASE_SECS}");
    }
    if cfg.bases.is_empty() && !cfg.budgets.is_empty() {
        anyhow::bail!("at least one base is required");
    }
    if check_bases {
        let (_, refused) = resolve_bases(&cfg.bases, home);
        if let Some(r) = refused.first() {
            return Err(base_refused(&r.path, &r.reason));
        }
    } else {
        for b in &cfg.bases {
            if let Err(reason) = check_base_structure(b, home) {
                return Err(base_refused(b, reason));
            }
        }
    }
    for b in &cfg.budgets {
        if b.roots.is_empty() {
            anyhow::bail!("{:?} budget has no roots", b.class);
        }
        for r in &b.roots {
            glob::Pattern::new(&utils::path::expand_tilde(r))
                .map_err(|e| anyhow::anyhow!("root `{r}` is not a valid glob: {e}"))?;
        }
    }
    Ok(())
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct StorageQuotaConfigUpsertArgs {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "`fleet`, `class:<name>` (e.g. `class:ci-runner`) or `member:<id>`; the most specific scope wins per field and per path class. Defaults to this member."
    )]
    pub scope: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub config: QuotaConfig,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StorageQuotaConfigUpsertOutput {
    pub scope: String,
    pub config: QuotaConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[orca_tool(
    id = "f07add29-6e28-79d9-9991-cde35314c510",
    domain = "storage.quota.config",
    verb = "upsert",
    role = "admin",
    description = "Replace the storage quota config at one scope after validating it: bases may not be `/`, `$HOME`, its ancestors or system directories (fleet and class bases are checked for shape only, as existence is per member), the floor is capped at 90%, and every root must be a valid path or glob. Only rows this member wrote count; replicated rows are ignored."
)]
fn storage_quota_config_upsert(
    args: StorageQuotaConfigUpsertArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageQuotaConfigUpsertOutput> {
    let write = ScopeWrite::resolve(args.scope.as_deref())?;
    let here = write.scope == Scope::Member(write.local.clone());
    validate(
        &args.config,
        canonical_home(ctx.config.env.home.as_deref()).as_deref(),
        here,
    )
    .map_err(|e| reveal_refusal_in_dev(e, ctx.config.dev_mode))?;
    let json = serde_json::to_string(&args.config)?;
    db::pool::with_pooled_or_open(|conn| {
        write.store(conn, CONFIG_NOUN, &json, ctx)?;
        if here {
            db::settings::delete(conn, CONFIG_KEY)?;
        }
        Ok(())
    })?;
    invalidate_list_cache();
    Ok(StorageQuotaConfigUpsertOutput {
        scope: write.scope.token(),
        config: args.config,
        warning: write.warning,
    })
}

pub(crate) fn max_lease_secs(home: Option<&Path>) -> anyhow::Result<u64> {
    let configured = load_config(canonical_home(home).as_deref())?
        .0
        .and_then(|l| l.config.max_lease_secs);
    Ok(configured.unwrap_or(crate::storage_lease::DEFAULT_MAX_LEASE_SECS))
}

fn janitor_roots_of(cfg: &QuotaConfig, bases: &[PathBuf], home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = bases.to_vec();
    for b in cfg.budgets.iter().filter(|b| b.class.rebuildable()) {
        roots.extend(resolve_roots(b.class, &b.roots, bases, home).0);
    }
    roots
}

pub(crate) fn janitor_roots(home: Option<&Path>) -> anyhow::Result<Vec<PathBuf>> {
    let home = canonical_home(home);
    let Some(loaded) = load_config(home.as_deref())?.0 else {
        return Ok(Vec::new());
    };
    let (bases, _) = resolve_bases(&loaded.config.bases, home.as_deref());
    Ok(janitor_roots_of(&loaded.config, &bases, home.as_deref()))
}

async fn janitor_tick(home: Option<PathBuf>) -> anyhow::Result<()> {
    let Some(loaded) = load_config(canonical_home(home.as_deref()).as_deref())?.0 else {
        return Ok(());
    };
    if !loaded.config.enabled() {
        return Ok(());
    }
    let proposal = janitor_pass(
        loaded.config,
        |cfg, dry_run| enforce(cfg, home, dry_run),
        &LAST_PROPOSED_PLAN,
    )
    .await?;
    if let Some((out, items)) = proposal {
        propose(&out, &items).await;
    }
    Ok(())
}

static LAST_PROPOSED_PLAN: Mutex<Option<Vec<String>>> = Mutex::new(None);

async fn janitor_pass<F, Fut>(
    cfg: QuotaConfig,
    enforce: F,
    last_proposed: &Mutex<Option<Vec<String>>>,
) -> anyhow::Result<Option<(StorageQuotaEnforceOutput, Vec<String>)>>
where
    F: FnOnce(QuotaConfig, bool) -> Fut,
    Fut: Future<Output = anyhow::Result<StorageQuotaEnforceOutput>>,
{
    if cfg.auto_apply() {
        *last_proposed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        enforce(cfg, false).await?;
        return Ok(None);
    }
    let out = enforce(cfg, true).await?;
    let plan = planned_items(&out);
    let mut last = last_proposed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let unchanged = last.as_ref() == Some(&plan);
    *last = (!plan.is_empty()).then(|| plan.clone());
    drop(last);
    if plan.is_empty() || unchanged {
        return Ok(None);
    }
    Ok(Some((out, plan)))
}

fn planned_items(out: &StorageQuotaEnforceOutput) -> Vec<String> {
    let mut items: Vec<String> = out
        .evictions
        .iter()
        .filter(|e| e.outcome == EvictionOutcome::Planned)
        .map(|e| e.path.clone())
        .collect();
    for b in &out.build_cache {
        let runtime = b.runtime.as_deref().unwrap_or("-");
        items.extend(b.items.iter().map(|i| format!("{runtime} build cache {i}")));
    }
    for d in &out.dangling_images {
        let runtime = d.runtime.as_deref().unwrap_or("-");
        items.extend(d.items.iter().map(|i| format!("{runtime} image {i}")));
    }
    items.sort();
    items
}

async fn propose(out: &StorageQuotaEnforceOutput, items: &[String]) {
    let host = sysinfo::System::host_name().unwrap_or_else(|| "this host".to_owned());
    let reclaimable = out.freed_bytes
        + out
            .build_cache
            .iter()
            .map(|b| b.reclaimed_bytes)
            .sum::<u64>()
        + out
            .dangling_images
            .iter()
            .map(|d| d.reclaimed_bytes)
            .sum::<u64>();
    let body = scrub::scrub_line(&format!(
        "Storage janitor on {host} proposes removing {} item(s), freeing about {} MiB; nothing was deleted. Review with `storage.quota.enforce --dry-run`, apply with `storage.quota.enforce`.",
        items.len(),
        reclaimable / 1_048_576,
    ))
    .into_owned();
    let event = Event::new(
        EventClass::Alert,
        Severity::Warn,
        format!("storage quota janitor proposes a cleanup on {host}"),
        "storage.quota.enforce",
    )
    .with_host(host)
    .with_body(body);
    for outcome in notifications::emit(&event).await {
        if let Err(e) = outcome.result {
            tracing::warn!(backend = %outcome.backend, error = %e, "storage quota proposal notification failed");
        }
    }
}

pub fn spawn_periodic(home: Option<PathBuf>) {
    use std::sync::OnceLock;
    static SPAWNED: OnceLock<()> = OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    drop(periodic::spawn(
        PeriodicSpec {
            name: "storage.quota.janitor",
            initial_delay: Duration::from_mins(6),
            interval: TICK_INTERVAL,
        },
        periodic::boxed(move || janitor_tick(home.clone())),
    ));
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::*;
    use crate::storage_lease::own_store;
    use system::policy_scope::{LOCAL_WRITER, scope_write_check};

    const OPEN: FloorLimits = FloorLimits {
        floor_pct: 0,
        min_age_secs: 0,
        max_bytes: u64::MAX,
        max_units: u32::MAX,
    };

    fn scan_with_no_leases(cfg: &QuotaConfig, home: Option<&Path>, probe_locks: bool) -> Scan {
        let (_state, leases) = own_store();
        scan_honouring(cfg, home, probe_locks.then_some(&leases))
    }

    fn scan_honouring(cfg: &QuotaConfig, home: Option<&Path>, locks: Option<&LeaseStore>) -> Scan {
        let roomy = Volume {
            total: 1 << 40,
            avail: 1 << 40,
        };
        scan(cfg, home, locks, &mut |_| {
            Some(("test-volume".to_owned(), roomy))
        })
    }

    fn apply(
        scan: &Scan,
        plan: &[usize],
        used_after: &HashMap<usize, u64>,
        dry_run: bool,
    ) -> Vec<Eviction> {
        let (_state, leases) = own_store();
        super::apply(scan, plan, used_after, dry_run, &leases)
    }

    async fn enforce_with(
        cfg: QuotaConfig,
        home: Option<PathBuf>,
        dry_run: bool,
    ) -> anyhow::Result<StorageQuotaEnforceOutput> {
        let (state_dir, leases) = own_store();
        let state = EnforceState {
            lock_dir: state_dir.path().to_path_buf(),
            leases,
        };
        super::enforce_with(cfg, home, dry_run, state).await
    }

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![7u8; bytes]).unwrap();
    }

    fn set_mtime(path: &Path, unix: u64) {
        let t = UNIX_EPOCH + Duration::from_secs(unix);
        for e in std::iter::once(path.to_path_buf()).chain(
            std::fs::read_dir(path)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path()),
        ) {
            File::options()
                .write(true)
                .open(&e)
                .or_else(|_| File::open(&e))
                .and_then(|f| f.set_modified(t))
                .ok();
        }
    }

    fn tmp_base() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        (dir, base)
    }

    #[test]
    fn measure_counts_a_file_hardlinked_twice_once() {
        let (_d, base) = tmp_base();
        let unit = base.join("unit");
        write(&unit.join("a"), 64 * 1024);
        let alone = measure(&unit, None, &Mutex::default()).bytes;
        std::fs::hard_link(unit.join("a"), unit.join("b")).unwrap();
        assert_eq!(measure(&unit, None, &Mutex::default()).bytes, alone);
    }

    #[test]
    fn measure_counts_a_hardlink_shared_by_two_units_once() {
        let (_d, base) = tmp_base();
        write(&base.join("one/a"), 64 * 1024);
        std::fs::create_dir_all(base.join("two")).unwrap();
        std::fs::hard_link(base.join("one/a"), base.join("two/a")).unwrap();
        let seen = Mutex::default();
        let one = measure(&base.join("one"), None, &seen).bytes;
        let two = measure(&base.join("two"), None, &seen).bytes;
        let empty_dir = measure(&base.join("two"), None, &Mutex::default()).bytes
            - measure(&base.join("two/a"), None, &Mutex::default()).bytes;
        assert!(one >= 64 * 1024);
        assert_eq!(two, empty_dir);
    }

    #[cfg(unix)]
    #[test]
    fn removing_a_file_still_linked_elsewhere_frees_nothing() {
        let (_d, base) = tmp_base();
        let (_state, leases) = own_store();
        let unit = base.join("unit");
        write(&unit.join("a"), 64 * 1024);
        std::fs::hard_link(unit.join("a"), base.join("kept")).unwrap();
        let freed = fd_remove::remove_unit(
            fd_remove::UnitRef {
                root: &base,
                root_id: id_of(&base).unwrap(),
                name: std::ffi::OsStr::new("unit"),
                unit_id: id_of(&unit).unwrap(),
            },
            u64::MAX,
            || leases.hold_unleased(&unit, &[]),
        )
        .unwrap();
        assert_eq!(freed, 0);
        assert!(!unit.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_unit_that_cannot_be_held_unleased_is_kept_and_says_why() {
        let (_d, base) = tmp_base();
        let unit = base.join("unit");
        write(&unit.join("a"), 1024);
        let refusal = |hold: fn() -> anyhow::Result<crate::storage_lease::Hold>| {
            fd_remove::remove_unit(
                fd_remove::UnitRef {
                    root: &base,
                    root_id: id_of(&base).unwrap(),
                    name: std::ffi::OsStr::new("unit"),
                    unit_id: id_of(&unit).unwrap(),
                },
                u64::MAX,
                hold,
            )
            .unwrap_err()
        };
        let leased = refusal(|| Ok(crate::storage_lease::Hold::LeasedBy("job".into())));
        assert_eq!(leased.0, EvictionOutcome::SkippedLocked);
        assert_eq!(leased.1, "leased by job");
        let unreadable = refusal(|| Err(anyhow::anyhow!("lease file unreadable: /s/leases.json")));
        assert_eq!(unreadable.0, EvictionOutcome::SkippedLocked);
        assert_eq!(unreadable.1, "lease file unreadable: /s/leases.json");
        assert!(unit.join("a").exists());
    }

    fn cfg(base: &Path, class: PathClass, budget: u64, roots: Vec<String>) -> QuotaConfig {
        QuotaConfig {
            enabled: Some(true),
            bases: vec![base.display().to_string()],
            floor_pct: Some(0),
            budgets: vec![ClassBudget {
                class,
                budget_bytes: budget,
                roots,
                max_age_secs: None,
            }],
            ..QuotaConfig::default()
        }
    }

    fn target_with_profiles(base: &Path) -> PathBuf {
        let target = base.join("repo/target");
        write(&target.join("CACHEDIR.TAG"), 10);
        for (name, mtime) in [("debug", 3_000), ("release", 1_000), ("prepush", 2_000)] {
            write(&target.join(name).join("deps/blob"), 64 * 1024);
            set_mtime(&target.join(name).join("deps"), mtime);
            set_mtime(&target.join(name), mtime);
        }
        target
    }

    fn opted_in(root: &Path) {
        write(&root.join(OPT_IN_MARKER), 0);
    }

    fn names_of(s: &Scan) -> Vec<String> {
        s.units
            .iter()
            .map(|u| u.name.to_string_lossy().into_owned())
            .collect()
    }

    fn names(ev: &[Eviction]) -> Vec<String> {
        ev.iter()
            .map(|e| {
                Path::new(&e.path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    fn synthetic(units: Vec<Unit>, budget: u64, avail: u64) -> Scan {
        Scan {
            classes: vec![ClassScan {
                class: PathClass::Tmp,
                budget_bytes: budget,
                max_age_secs: None,
                roots: vec![],
                root_ids: vec![],
                refused: vec![],
            }],
            units,
            volumes: HashMap::from([(
                "/v".to_owned(),
                Volume {
                    total: 10_000,
                    avail,
                },
            )]),
            ..Scan::default()
        }
    }

    fn unit(name: &str, newest: u64, bytes: u64) -> Unit {
        Unit {
            path: PathBuf::from(format!("/b/r/{name}")),
            name: name.into(),
            id: None,
            root: PathBuf::from("/b/r"),
            root_id: None,
            class_idx: 0,
            volume: Some("/v".into()),
            bytes,
            newest_unix: newest,
            guards: UnitGuards::default(),
            rebuildable: true,
        }
    }

    #[test]
    fn budget_accounting_sums_every_unit_of_a_class() {
        let (_d, base) = tmp_base();
        target_with_profiles(&base);
        let c = cfg(
            &base,
            PathClass::CargoTarget,
            u64::MAX,
            vec![format!("{}/*/target", base.display())],
        );
        let s = scan_with_no_leases(&c, None, true);
        let r = report(&c, Vec::new(), Vec::new(), &s);
        assert_eq!(r.classes.len(), 1);
        assert_eq!(s.units.len(), 3);
        assert!(r.classes[0].used_bytes >= 3 * 64 * 1024);
        assert!(!r.classes[0].over_budget);
    }

    #[test]
    fn evicts_oldest_first_until_under_budget() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let c = cfg(
            &base,
            PathClass::CargoTarget,
            0,
            vec![target.display().to_string()],
        );
        let s = scan_with_no_leases(&c, None, true);
        let one = s.units[0].bytes;
        let mut c2 = c;
        c2.budgets[0].budget_bytes = one * 2;
        let s2 = scan_with_no_leases(&c2, None, true);
        let ev = apply(
            &s2,
            &plan_evictions(&s2, OPEN, 0).evict,
            &HashMap::new(),
            true,
        );
        assert_eq!(names(&ev), vec!["release"]);
        let ev = apply(
            &s,
            &plan_evictions(&s, OPEN, 0).evict,
            &HashMap::new(),
            true,
        );
        assert_eq!(names(&ev), vec!["release", "prepush", "debug"]);
    }

    #[test]
    fn dry_run_deletes_nothing_and_execute_deletes_planned() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let c = cfg(
            &base,
            PathClass::CargoTarget,
            0,
            vec![target.display().to_string()],
        );
        let s = scan_with_no_leases(&c, None, true);
        let plan = plan_evictions(&s, OPEN, 0).evict;
        let ev = apply(&s, &plan, &HashMap::new(), true);
        assert!(ev.iter().all(|e| e.outcome == EvictionOutcome::Planned));
        assert!(target.join("debug").exists());
        assert!(target.join("release").exists());
        let ev = apply(&s, &plan, &HashMap::new(), false);
        assert!(
            ev.iter().all(|e| e.outcome == EvictionOutcome::Deleted),
            "{ev:?}"
        );
        assert!(!target.join("debug").exists());
        assert!(target.join("CACHEDIR.TAG").exists());
    }

    #[test]
    fn floor_evicts_beyond_budget_until_free_space_recovers() {
        let s = synthetic(
            vec![unit("a", 30, 100), unit("b", 10, 100), unit("c", 20, 100)],
            1_000,
            1_350,
        );
        let at = |pct| FloorLimits {
            floor_pct: pct,
            ..OPEN
        };
        assert!(plan_evictions(&s, at(13), 100).evict.is_empty());
        assert_eq!(plan_evictions(&s, at(15), 100).evict, vec![1, 2]);
        assert_eq!(plan_evictions(&s, at(16), 100).evict, vec![1, 2, 0]);
    }

    #[test]
    fn floor_skips_recently_used_items() {
        let s = synthetic(
            vec![unit("a", 30, 100), unit("b", 10, 100), unit("c", 95, 100)],
            1_000,
            1_350,
        );
        let limits = FloorLimits {
            floor_pct: 15,
            min_age_secs: 10,
            ..OPEN
        };
        let plan = plan_evictions(&s, limits, 100);
        assert_eq!(plan.evict, vec![1, 0]);
        assert!(plan.shortfalls.is_empty());
    }

    #[test]
    fn floor_respects_per_run_caps() {
        let s = synthetic(
            vec![unit("a", 30, 100), unit("b", 10, 100), unit("c", 20, 100)],
            1_000,
            1_350,
        );
        let units_capped = FloorLimits {
            floor_pct: 15,
            max_units: 1,
            ..OPEN
        };
        let plan = plan_evictions(&s, units_capped, 100);
        assert!(plan.evict.is_empty());
        assert_eq!(plan.shortfalls.len(), 1);
        let bytes_capped = FloorLimits {
            floor_pct: 15,
            max_bytes: 150,
            ..OPEN
        };
        assert!(plan_evictions(&s, bytes_capped, 100).evict.is_empty());
    }

    #[test]
    fn unreachable_floor_deletes_nothing_and_reports_shortfall() {
        let s = synthetic(vec![unit("a", 30, 100), unit("b", 10, 100)], 1_000, 1_000);
        let plan = plan_evictions(
            &s,
            FloorLimits {
                floor_pct: 50,
                ..OPEN
            },
            100,
        );
        assert!(plan.evict.is_empty());
        assert_eq!(
            plan.shortfalls,
            vec![FloorShortfall {
                volume: "/v".into(),
                need_bytes: 5_000,
                reachable_bytes: 1_200,
            }]
        );
    }

    #[test]
    fn crossing_units_are_neither_counted_nor_evicted() {
        let mut big = unit("mnt", 1, 1_000_000);
        big.guards.crosses = true;
        let s = synthetic(vec![big, unit("a", 5, 100)], 500, 10_000);
        let plan = plan_evictions(&s, OPEN, 100);
        assert!(plan.evict.is_empty());
        let c = QuotaConfig::default();
        let r = report(&c, Vec::new(), Vec::new(), &s);
        assert_eq!(r.classes[0].used_bytes, 100);
        assert_eq!(r.classes[0].crossing, vec!["/b/r/mnt".to_owned()]);
    }

    #[test]
    fn a_lease_above_a_root_configured_after_it_locks_nothing() {
        let (_d, base) = tmp_base();
        let root = std::fs::canonicalize(&base).unwrap().join("ci");
        opted_in(&root);
        write(&root.join("unit/data"), 1024);
        let c = cfg(
            &base,
            PathClass::CiCache,
            0,
            vec![root.display().to_string()],
        );
        let (_state, leases) = own_store();
        leases.grant(&base, "test", 60, 60).unwrap();
        let s = scan_honouring(&c, None, Some(&leases));
        assert_eq!(names_of(&s), vec!["unit"]);
        assert!(s.units.iter().all(|u| !u.guards.locked));
    }

    #[test]
    fn a_lease_locks_a_unit_of_every_class_at_scan() {
        let (_d, base) = tmp_base();
        let disk = std::fs::canonicalize(&base).unwrap().join("vm/disk.img");
        write(&disk, 4096);
        let c = cfg(
            &base,
            PathClass::VmDisk,
            0,
            vec![disk.display().to_string()],
        );
        crate::storage_lease::refuse_covering(
            &disk,
            &janitor_roots_of(&c, &resolve_bases(&c.bases, None).0, None),
        )
        .unwrap();
        let (_state, leases) = own_store();
        leases.grant(&disk, "test", 60, 60).unwrap();
        let honoured = scan_honouring(&c, None, Some(&leases));
        assert!(!honoured.units.is_empty());
        assert!(honoured.units.iter().all(|u| u.guards.locked));
    }

    #[test]
    fn non_rebuildable_class_is_reported_never_evicted() {
        let (_d, base) = tmp_base();
        write(&base.join("vm/disk.img"), 4096);
        let c = cfg(
            &base,
            PathClass::VmDisk,
            0,
            vec![base.join("vm/disk.img").display().to_string()],
        );
        let s = scan_with_no_leases(&c, None, true);
        assert!(report(&c, Vec::new(), Vec::new(), &s).classes[0].over_budget);
        assert!(
            plan_evictions(
                &s,
                FloorLimits {
                    floor_pct: 90,
                    ..OPEN
                },
                0
            )
            .evict
            .is_empty()
        );
    }

    #[test]
    fn unsafe_roots_are_refused() {
        let (_d, base) = tmp_base();
        let home = base.join("home");
        let (_o, outside) = tmp_base();
        std::fs::create_dir_all(home.join("code/x")).unwrap();
        std::fs::create_dir_all(outside.join("t")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("t"), base.join("escape")).unwrap();
        let bases = vec![base.clone()];
        let patterns = vec![
            "/".to_owned(),
            home.display().to_string(),
            base.display().to_string(),
            outside.join("t").display().to_string(),
            base.join("escape").display().to_string(),
            home.join("code/x").display().to_string(),
        ];
        let (roots, refused) = resolve_roots(PathClass::VmDisk, &patterns, &bases, Some(&home));
        assert_eq!(roots, vec![home.join("code/x")]);
        #[cfg(unix)]
        assert_eq!(refused.len(), 5);
    }

    #[test]
    fn unsafe_bases_are_refused_and_their_roots_with_them() {
        let (_d, base) = tmp_base();
        let home = base.join("home");
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        opted_in(&home.join("Documents"));
        let c = QuotaConfig {
            bases: vec![
                home.display().to_string(),
                base.display().to_string(),
                "/".to_owned(),
                "/etc".to_owned(),
                "/usr".to_owned(),
            ],
            floor_pct: Some(0),
            budgets: vec![ClassBudget {
                class: PathClass::Tmp,
                budget_bytes: 0,
                roots: vec![home.join("Documents").display().to_string()],
                max_age_secs: None,
            }],
            ..QuotaConfig::default()
        };
        let s = scan_with_no_leases(&c, Some(&home), true);
        assert_eq!(s.refused_bases.len(), 5);
        assert!(s.classes[0].roots.is_empty());
        assert_eq!(
            s.classes[0].refused[0].reason,
            "outside every configured base"
        );
        assert!(s.units.is_empty());
        assert!(validate(&c, Some(&home), true).is_err());
        assert!(validate(&c, Some(&home), false).is_err());
        let mut ok = c;
        ok.bases = vec![
            home.join("Documents")
                .parent()
                .unwrap()
                .join("code")
                .display()
                .to_string(),
        ];
        std::fs::create_dir_all(home.join("code")).unwrap();
        assert!(validate(&ok, Some(&home), true).is_ok());
    }

    #[test]
    fn max_lease_secs_is_checked_at_write() {
        let with = |secs| QuotaConfig {
            max_lease_secs: Some(secs),
            ..QuotaConfig::default()
        };
        assert!(validate(&with(0), None, false).is_err());
        assert!(validate(&with(MAX_LEASE_SECS + 1), None, false).is_err());
        assert!(validate(&with(1), None, false).is_ok());
        assert!(validate(&with(MAX_LEASE_SECS), None, false).is_ok());
    }

    #[test]
    fn fleet_bases_are_checked_structurally_at_write() {
        let home = Path::new("/home/ann");
        let with = |base: &str| QuotaConfig {
            bases: vec![base.to_owned()],
            ..QuotaConfig::default()
        };
        for bad in ["relative/dir", "/srv/../etc", "/", "/home", "/etc", "/usr"] {
            assert!(validate(&with(bad), Some(home), false).is_err(), "{bad}");
        }
        for ok in ["/srv/runner", "/home/ann/code", "/does/not/exist/yet"] {
            assert!(validate(&with(ok), Some(home), false).is_ok(), "{ok}");
        }
    }

    #[test]
    fn bases_strictly_inside_a_var_home_are_allowed() {
        let home = Path::new("/var/lib/orca");
        let allowed = AllowedBases {
            inside: vec![home.to_path_buf()],
            exact: vec![],
        };
        assert!(check_base(&home.join(".cache/sccache"), Some(home), &[], &allowed).is_ok());
        for refused in ["/var", "/var/lib", "/var/lib/orca", "/var/lib/other"] {
            assert!(
                check_base(Path::new(refused), Some(home), &[], &allowed).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn runner_owned_dirs_are_exact_and_need_the_class_marker() {
        let (_d, base) = tmp_base();
        let home = base.join("home");
        let cache = base.join("actcache");
        let work = base.join("work");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let cfg_dir = home.join(crate::ci_runner::MACOS_CONFIG_DIR);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.yaml"),
            format!(
                "cache:\n  dir: {}\nhost:\n  workdir_parent: {}\ncontainer:\n  workdir_parent: /var/lib/docker/x\n",
                cache.display(),
                work.display()
            ),
        )
        .unwrap();
        assert!(runner_owned_dirs(Some(&home)).is_empty());
        std::fs::write(cfg_dir.join(".runner"), "{}").unwrap();
        let dirs = runner_owned_dirs(Some(&home));
        assert!(dirs.contains(&cache) && dirs.contains(&work), "{dirs:?}");
        assert!(!dirs.iter().any(|d| d.starts_with(DOCKER_DATA_ROOT)));

        let runner_cache = Path::new("/var/lib/act_runner/cache");
        let with = AllowedBases {
            inside: vec![],
            exact: vec![runner_cache.to_path_buf()],
        };
        assert!(check_base(runner_cache, None, &[], &with).is_ok());
        assert!(check_base(&runner_cache.join("x"), None, &[], &with).is_err());
        assert!(check_base(runner_cache, None, &[], &AllowedBases::default()).is_err());
    }

    fn over_budget_target(base: &Path) -> (PathBuf, QuotaConfig) {
        let target = target_with_profiles(base);
        let c = cfg(
            base,
            PathClass::CargoTarget,
            0,
            vec![target.display().to_string()],
        );
        (target, c)
    }

    #[tokio::test]
    async fn janitor_proposes_once_and_deletes_nothing_by_default() {
        let (_d, base) = tmp_base();
        let (target, c) = over_budget_target(&base);
        let last = Mutex::new(None);
        let run = |c| janitor_pass(c, |c, dry| enforce_with(c, None, dry), &last);

        let first = run(c.clone()).await.unwrap();
        assert!(first.is_some_and(|(out, _)| out.dry_run && !out.evictions.is_empty()));
        assert!(target.join("release").exists());
        assert!(run(c).await.unwrap().is_none());
        assert!(target.join("release").exists());
    }

    #[tokio::test]
    async fn janitor_with_auto_apply_evicts_without_proposing() {
        let (_d, base) = tmp_base();
        let (target, mut c) = over_budget_target(&base);
        c.auto_apply = Some(true);
        let last = Mutex::new(None);
        let proposal = janitor_pass(c, |c, dry| enforce_with(c, None, dry), &last)
            .await
            .unwrap();
        assert!(proposal.is_none());
        assert!(!target.join("release").exists());
    }

    #[tokio::test]
    async fn janitor_renotifies_when_the_plan_changes() {
        let (_d, base) = tmp_base();
        let (target, c) = over_budget_target(&base);
        let last = Mutex::new(None);
        let run = |c| janitor_pass(c, |c, dry| enforce_with(c, None, dry), &last);

        assert!(run(c.clone()).await.unwrap().is_some());
        write(&target.join("bench/deps/blob"), 64 * 1024);
        assert!(run(c).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn janitor_empty_plan_resets_the_dedupe() {
        let (_d, base) = tmp_base();
        let (_target, c) = over_budget_target(&base);
        let mut within_budget = c.clone();
        within_budget.budgets[0].budget_bytes = u64::MAX;
        let last = Mutex::new(None);
        let run = |c| janitor_pass(c, |c, dry| enforce_with(c, None, dry), &last);

        assert!(run(c.clone()).await.unwrap().is_some());
        assert!(run(within_budget).await.unwrap().is_none());
        assert!(run(c).await.unwrap().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn janitor_proposal_leaves_tombstones_and_expired_leases() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        let tomb = root.join(format!("{TOMBSTONE_PREFIX}{}", uuid::Uuid::now_v7()));
        write(&tomb.join("file"), 1024);
        let c = cfg(&base, PathClass::Tmp, 0, vec![root.display().to_string()]);
        let (state_dir, leases) = own_store();
        let expired = crate::storage_lease::Lease {
            id: utils::id::Id::mint(),
            path: root.display().to_string(),
            holder: "job".into(),
            expires_unix: now_unix().unwrap() - 1,
        };
        std::fs::write(
            state_dir.path().join("storage_leases.json"),
            serde_json::to_vec(&[&expired]).unwrap(),
        )
        .unwrap();
        let state = || EnforceState {
            lock_dir: state_dir.path().to_path_buf(),
            leases: leases.clone(),
        };
        let last = Mutex::new(None);

        janitor_pass(
            c,
            |c, dry| super::enforce_with(c, None, dry, state()),
            &last,
        )
        .await
        .unwrap();
        assert!(tomb.exists());
        assert!(leases.expired().unwrap().contains(&expired));
    }

    #[test]
    fn member_auto_apply_false_overrides_the_class() {
        let class = QuotaConfig {
            auto_apply: Some(true),
            ..QuotaConfig::default()
        };
        let member = QuotaConfig {
            auto_apply: Some(false),
            ..QuotaConfig::default()
        };
        let layers = vec![
            ("class:x".to_owned(), class),
            ("member:m".to_owned(), member),
        ];
        assert!(!merge_layers(&layers).unwrap().auto_apply());
    }

    #[tokio::test]
    async fn turning_auto_apply_off_proposes_the_same_plan_again() {
        let (_d, base) = tmp_base();
        let (_target, c) = over_budget_target(&base);
        let last = Mutex::new(None);
        let plan = janitor_pass(c.clone(), |c, dry| enforce_with(c, None, dry), &last)
            .await
            .unwrap()
            .unwrap()
            .1;

        let mut auto = c.clone();
        auto.auto_apply = Some(true);
        let deletes_nothing = |c, _| enforce_with(c, None, true);
        janitor_pass(auto, deletes_nothing, &last).await.unwrap();
        assert!(last.lock().unwrap().is_none());

        let again = janitor_pass(c, |c, dry| enforce_with(c, None, dry), &last)
            .await
            .unwrap();
        assert_eq!(again.map(|(_, items)| items), Some(plan));
    }

    #[tokio::test]
    async fn refused_base_is_reported_by_enforce() {
        let (_d, base) = tmp_base();
        let mut c = cfg(&base, PathClass::Tmp, 0, vec![]);
        c.bases.push("/etc".to_owned());
        let out = enforce_with(c, None, true).await.unwrap();
        assert_eq!(out.refused_bases.len(), 1);
        assert_eq!(out.refused_bases[0].path, "/etc");
    }

    #[tokio::test]
    async fn root_without_marker_is_reported_by_enforce() {
        let (_d, base) = tmp_base();
        let root = base.join("actcache/cache");
        write(&root.join("01/1"), 10);
        let c = cfg(
            &base,
            PathClass::CiCache,
            0,
            vec![root.display().to_string()],
        );
        let out = enforce_with(c, None, false).await.unwrap();
        assert!(out.evictions.is_empty());
        assert_eq!(
            out.refused_roots,
            vec![RefusedRoot {
                path: root.display().to_string(),
                reason: "missing the class marker file".to_owned(),
            }]
        );
    }

    #[tokio::test]
    async fn runner_cache_evicts_blob_shards_and_never_bolt_db() {
        let (_d, base) = tmp_base();
        let dir = base.join("actcache");
        let blobs = dir.join(ACT_CACHE_BLOBS);
        write(&dir.join("bolt.db"), 10);
        write(&blobs.join("bolt.db"), 10);
        write(&blobs.join("01/1"), 10);
        write(&blobs.join("02/2"), 10);
        opted_in(&blobs);
        let c = QuotaConfig {
            bases: vec![base.display().to_string()],
            floor_pct: Some(0),
            ..legacy_runner_cache_layer(&dir.display().to_string(), 0)
        };
        assert_eq!(
            names_of(&scan_with_no_leases(&c, None, false)),
            vec!["01", "02"]
        );
        enforce_with(c, None, false).await.unwrap();
        assert!(dir.join("bolt.db").is_file());
        assert!(blobs.join("bolt.db").is_file());
        assert!(!blobs.join("01").exists() && !blobs.join("02").exists());
    }

    #[tokio::test]
    async fn runner_cache_evicts_only_stale_uploads_and_never_the_upload_dir() {
        let (_d, base) = tmp_base();
        let dir = base.join("actcache");
        let blobs = dir.join(ACT_CACHE_BLOBS);
        let uploads = blobs.join(ACT_UPLOADS);
        write(&blobs.join("0a/1"), 10);
        write(&uploads.join("stale/0"), 10);
        write(&uploads.join("recent/0"), 10);
        set_mtime(
            &uploads.join("stale"),
            now_unix().unwrap() - STALE_UPLOAD_SECS - 60,
        );
        opted_in(&blobs);
        let c = QuotaConfig {
            bases: vec![base.display().to_string()],
            floor_pct: Some(0),
            ..legacy_runner_cache_layer(&dir.display().to_string(), 0)
        };
        assert_eq!(
            names_of(&scan_with_no_leases(&c, None, false)),
            vec!["0a", "stale"]
        );
        enforce_with(c, None, false).await.unwrap();
        assert!(!blobs.join("0a").exists());
        assert!(!uploads.join("stale").exists());
        assert!(uploads.join("recent/0").is_file());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn interrupted_upload_eviction_tombstone_is_removed_next_run() {
        let (_d, base) = tmp_base();
        let dir = base.join("actcache");
        let blobs = dir.join(ACT_CACHE_BLOBS);
        let uploads = blobs.join(ACT_UPLOADS);
        write(&uploads.join("stale/0"), 10);
        set_mtime(
            &uploads.join("stale"),
            now_unix().unwrap() - STALE_UPLOAD_SECS - 60,
        );
        let tomb = uploads.join(format!("{TOMBSTONE_PREFIX}{}", uuid::Uuid::now_v7()));
        write(&tomb.join("0"), 1024);
        opted_in(&blobs);
        let c = QuotaConfig {
            bases: vec![base.display().to_string()],
            floor_pct: Some(0),
            ..legacy_runner_cache_layer(&dir.display().to_string(), 0)
        };
        let out = enforce_with(c, None, false).await.unwrap();
        assert!(!tomb.exists());
        let reported = out
            .evictions
            .iter()
            .find(|e| e.path == tomb.display().to_string());
        assert_eq!(
            reported.map(|e| e.outcome),
            Some(EvictionOutcome::Deleted),
            "{:?}",
            out.evictions
        );
    }

    #[test]
    fn roots_without_class_marker_are_refused() {
        let (_d, base) = tmp_base();
        let target = base.join("repo/target");
        write(&target.join("debug/x"), 10);
        let tmp = base.join("scratch");
        write(&tmp.join("old"), 10);
        let bases = vec![base];
        let (roots, refused) = resolve_roots(
            PathClass::CargoTarget,
            &[target.display().to_string()],
            &bases,
            None,
        );
        assert!(roots.is_empty());
        assert_eq!(refused[0].reason, "missing the class marker file");
        let (roots, _) = resolve_roots(PathClass::Tmp, &[tmp.display().to_string()], &bases, None);
        assert!(roots.is_empty());
        opted_in(&tmp);
        let (roots, _) = resolve_roots(PathClass::Tmp, &[tmp.display().to_string()], &bases, None);
        assert_eq!(roots, vec![tmp]);
    }

    #[tokio::test]
    async fn a_pinned_run_evicts_only_its_unchanged_pins() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let c = cfg(
            &base,
            PathClass::CargoTarget,
            0,
            vec![target.display().to_string()],
        );
        let (state_dir, leases) = own_store();
        let state = EnforceState {
            lock_dir: state_dir.path().to_path_buf(),
            leases,
        };
        let mut pins = Pins::new();
        let path = |n: &str| target.join(n).display().to_string();
        pins.insert(path("release"), (PathClass::CargoTarget, 1_000));
        pins.insert(path("debug"), (PathClass::CargoTarget, 2_999));
        pins.insert(path("gone"), (PathClass::CargoTarget, 1));
        let out = enforce_scoped(c, None, false, state, Some(pins))
            .await
            .unwrap();
        let outcome = |n: &str| {
            out.evictions
                .iter()
                .find(|e| e.path == path(n))
                .map(|e| e.outcome)
        };
        assert_eq!(outcome("release"), Some(EvictionOutcome::Deleted));
        assert_eq!(outcome("debug"), Some(EvictionOutcome::SkippedUnsafe));
        assert_eq!(outcome("gone"), Some(EvictionOutcome::SkippedUnsafe));
        assert_eq!(outcome("prepush"), None);
        assert!(!target.join("release").exists());
        assert!(target.join("debug").exists());
        assert!(target.join("prepush").exists());
    }

    #[test]
    fn held_cargo_lock_skips_unit() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let lock_path = target.join("release/.cargo-lock");
        write(&lock_path, 0);
        let c = cfg(
            &base,
            PathClass::CargoTarget,
            0,
            vec![target.display().to_string()],
        );
        let holder = File::open(&lock_path).unwrap();
        holder.lock().unwrap();
        let s = scan_with_no_leases(&c, None, true);
        let ev = apply(
            &s,
            &plan_evictions(&s, OPEN, 0).evict,
            &HashMap::new(),
            false,
        );
        assert_eq!(names(&ev), vec!["prepush", "debug"]);
        assert!(target.join("release").exists());
        assert!(
            !scan_with_no_leases(&c, None, false)
                .units
                .iter()
                .any(|u| u.guards.locked)
        );
        drop(holder);
    }

    #[test]
    fn lock_taken_after_scan_skips_at_eviction() {
        let (_d, base) = tmp_base();
        let root = base.join("ci");
        opted_in(&root);
        write(&root.join("slot1/data"), 1024);
        write(&root.join("slot1/.lock"), 0);
        let c = cfg(
            &base,
            PathClass::CiCache,
            0,
            vec![root.display().to_string()],
        );
        let s = scan_with_no_leases(&c, None, true);
        let plan = plan_evictions(&s, OPEN, 0).evict;
        let holder = File::open(root.join("slot1/.lock")).unwrap();
        holder.lock().unwrap();
        let ev = apply(&s, &plan, &HashMap::new(), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedLocked);
        assert!(root.join("slot1/data").exists());
    }

    #[test]
    fn cross_build_lock_deep_in_a_unit_is_seen_at_scan_and_eviction() {
        let (_d, base) = tmp_base();
        let root = base.join("ci");
        opted_in(&root);
        let lock = root.join("ws/target/x86_64-unknown-linux-gnu/debug/.cargo-lock");
        write(&lock, 0);
        write(&root.join("ws/data"), 1024);
        let c = cfg(
            &base,
            PathClass::CiCache,
            0,
            vec![root.display().to_string()],
        );
        let unlocked = scan_with_no_leases(&c, None, true);
        let plan = plan_evictions(&unlocked, OPEN, 0).evict;
        let holder = File::open(&lock).unwrap();
        holder.lock().unwrap();
        assert!(
            scan_with_no_leases(&c, None, true)
                .units
                .iter()
                .all(|u| u.guards.locked)
        );
        let ev = apply(&unlocked, &plan, &HashMap::new(), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedLocked);
        assert!(root.join("ws/data").exists());
    }

    #[test]
    fn in_use_flock_and_storage_lease_each_keep_a_unit() {
        let (_d, base) = tmp_base();
        let root = std::fs::canonicalize(&base).unwrap().join("ci");
        opted_in(&root);
        write(&root.join("flocked/.orca-in-use"), 0);
        write(&root.join("leased/data"), 1024);
        let c = cfg(
            &base,
            PathClass::CiCache,
            0,
            vec![root.display().to_string()],
        );
        let holder = File::open(root.join("flocked/.orca-in-use")).unwrap();
        holder.lock().unwrap();
        let (_state, leases) = own_store();
        let unleased = scan_honouring(&c, None, Some(&leases));
        let plan = plan_evictions(&unleased, OPEN, 0).evict;
        assert_eq!(names_of(&unleased), vec!["flocked", "leased"]);
        assert!(unleased.units[0].guards.locked && !unleased.units[1].guards.locked);
        leases.grant(&root.join("leased"), "test", 60, 60).unwrap();
        let honoured = scan_honouring(&c, None, Some(&leases));
        assert!(honoured.units.iter().all(|u| u.guards.locked));
        let ev = super::apply(&unleased, &plan, &HashMap::new(), false, &leases);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedLocked, "{ev:?}");
        assert!(root.join("leased/data").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_units_are_never_followed_or_deleted() {
        let (_d, base) = tmp_base();
        let keep = base.join("keep/precious");
        write(&keep, 1024);
        let root = base.join("tmpdir");
        opted_in(&root);
        write(&root.join("old/file"), 1024);
        std::os::unix::fs::symlink(base.join("keep"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(base.join("keep"), root.join("old/inner")).unwrap();
        let c = cfg(&base, PathClass::Tmp, 0, vec![root.display().to_string()]);
        let s = scan_with_no_leases(&c, None, true);
        let ev = apply(
            &s,
            &plan_evictions(&s, OPEN, 0).evict,
            &HashMap::new(),
            false,
        );
        assert_eq!(names(&ev), vec!["old"]);
        assert_eq!(ev[0].outcome, EvictionOutcome::Deleted);
        assert!(keep.exists());
        assert!(root.join("link").exists());
    }

    fn planned_tmp_eviction() -> (tempfile::TempDir, PathBuf, PathBuf, Scan, Vec<usize>) {
        let (d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        write(&root.join("old/file"), 1024);
        let c = cfg(&base, PathClass::Tmp, 0, vec![root.display().to_string()]);
        let s = scan_with_no_leases(&c, None, true);
        let plan = plan_evictions(&s, OPEN, 0).evict;
        (d, base, root, s, plan)
    }

    #[cfg(unix)]
    #[test]
    fn swapped_root_or_unit_is_refused_at_eviction() {
        let (_d, base, root, s, plan) = planned_tmp_eviction();

        std::fs::rename(&root, base.join("moved")).unwrap();
        write(&root.join("old/file"), 1024);
        let ev = apply(&s, &plan, &HashMap::new(), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedUnsafe);
        assert!(root.join("old/file").exists());

        std::fs::remove_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(base.join("moved"), &root).unwrap();
        let ev = apply(&s, &plan, &HashMap::new(), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedUnsafe);
        assert!(base.join("moved/old/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn replaced_unit_is_refused_at_eviction() {
        let (_d, base, root, s, plan) = planned_tmp_eviction();
        std::fs::remove_dir_all(root.join("old")).unwrap();
        std::os::unix::fs::symlink(base.join("elsewhere"), root.join("old")).unwrap();
        let ev = apply(&s, &plan, &HashMap::new(), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedUnsafe);
        assert!(root.join("old").symlink_metadata().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn young_replacement_is_refused_at_floor_eviction() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        write(&root.join("old/file"), 1024);
        set_mtime(&root.join("old"), 1_000);
        let c = cfg(&base, PathClass::Tmp, 0, vec![root.display().to_string()]);
        let s = scan_with_no_leases(&c, None, true);
        std::fs::remove_dir_all(root.join("old")).unwrap();
        write(&root.join("old/new"), 10);
        let ev = apply(&s, &[0], &HashMap::from([(0, 2_000)]), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedUnsafe, "{ev:?}");
        assert!(root.join("old/new").exists());
    }

    fn aged_unit(base: &Path) -> (PathBuf, Scan) {
        let root = base.join("tmpdir");
        opted_in(&root);
        write(&root.join("old/sub/file"), 1024);
        write(&root.join("old/top"), 10);
        set_mtime(&root.join("old/sub"), 1_000);
        set_mtime(&root.join("old"), 1_000);
        let c = cfg(base, PathClass::Tmp, 0, vec![root.display().to_string()]);
        let s = scan_with_no_leases(&c, None, true);
        assert_eq!(s.units[0].newest_unix, 1_000);
        (root, s)
    }

    #[cfg(unix)]
    #[test]
    fn deep_rewrite_after_scan_is_refused_before_any_unlink() {
        let (_d, base) = tmp_base();
        let (root, s) = aged_unit(&base);
        std::fs::write(root.join("old/sub/file"), b"fresh").unwrap();
        let ev = apply(&s, &[0], &HashMap::from([(0, 2_000)]), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedUnsafe, "{ev:?}");
        assert_eq!(ev[0].error.as_deref(), Some("item was used since the scan"));
        assert_eq!(ev[0].freed_bytes, 0);
        assert!(root.join("old/top").exists());
        assert!(root.join("old/sub/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn top_dir_touched_after_scan_is_refused() {
        let (_d, base) = tmp_base();
        let (root, s) = aged_unit(&base);
        File::open(root.join("old"))
            .unwrap()
            .set_modified(SystemTime::now())
            .unwrap();
        let ev = apply(&s, &[0], &HashMap::from([(0, 2_000)]), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedUnsafe, "{ev:?}");
        assert_eq!(ev[0].error.as_deref(), Some("item was used since the scan"));
        assert!(root.join("old/top").exists());
    }

    #[cfg(unix)]
    #[test]
    fn aged_unit_within_cutoff_is_deleted() {
        let (_d, base) = tmp_base();
        let (root, s) = aged_unit(&base);
        let ev = apply(&s, &[0], &HashMap::from([(0, 2_000)]), false);
        assert_eq!(ev[0].outcome, EvictionOutcome::Deleted, "{ev:?}");
        assert!(!root.join("old").exists());
    }

    #[cfg(unix)]
    #[test]
    fn build_started_after_rename_lands_in_a_fresh_dir() {
        let (_d, base) = tmp_base();
        let (root, s) = aged_unit(&base);
        let unit = root.join("old");
        let hook_unit = unit.clone();
        fd_remove::AFTER_RENAME.with(|f| {
            *f.borrow_mut() = Some(Box::new(move || {
                write(&hook_unit.join(".cargo-lock"), 0);
                write(&hook_unit.join("built"), 64);
            }));
        });
        let ev = apply(&s, &[0], &HashMap::from([(0, 2_000)]), false);
        fd_remove::AFTER_RENAME.with(|f| *f.borrow_mut() = None);
        assert_eq!(ev[0].outcome, EvictionOutcome::Deleted, "{ev:?}");
        assert!(unit.join("built").exists());
        assert!(!unit.join("top").exists());
        let left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(TOMBSTONE_PREFIX)
            })
            .collect();
        assert!(left.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn leftover_tombstones_are_removed_and_never_scanned() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        let tomb = root.join(format!("{TOMBSTONE_PREFIX}{}", uuid::Uuid::now_v7()));
        write(&tomb.join("sub/file"), 1024);
        write(&root.join("keep/file"), 10);
        let c = cfg(
            &base,
            PathClass::Tmp,
            u64::MAX,
            vec![root.display().to_string()],
        );
        assert_eq!(names_of(&scan_with_no_leases(&c, None, true)), vec!["keep"]);
        let dry = enforce_with(c.clone(), None, true).await.unwrap();
        assert!(dry.evictions.is_empty());
        assert!(tomb.exists());
        let out = enforce_with(c, None, false).await.unwrap();
        assert!(!tomb.exists());
        assert!(root.join("keep/file").exists());
        assert_eq!(out.evictions.len(), 1, "{:?}", out.evictions);
        assert_eq!(out.evictions[0].outcome, EvictionOutcome::Deleted);
        assert_eq!(out.evictions[0].path, tomb.display().to_string());
        assert!(out.freed_bytes >= 1024);
    }

    #[cfg(unix)]
    #[test]
    fn tombstones_kept_when_root_swapped_after_scan() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        let c = cfg(
            &base,
            PathClass::Tmp,
            u64::MAX,
            vec![root.display().to_string()],
        );
        let s = scan_with_no_leases(&c, None, true);
        let elsewhere = base.join("elsewhere");
        let tomb = elsewhere.join(format!("{TOMBSTONE_PREFIX}{}", uuid::Uuid::now_v7()));
        write(&tomb.join("file"), 1024);
        std::fs::rename(&root, base.join("moved")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &root).unwrap();
        let reported = remove_tombstones(&s);
        assert!(tomb.join("file").exists());
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].outcome, EvictionOutcome::SkippedUnsafe);
        assert_eq!(reported[0].path, root.display().to_string());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn non_uuid_tombstone_lookalike_is_scanned_and_kept() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        let notes = root.join(format!("{TOMBSTONE_PREFIX}notes"));
        write(&notes.join("file"), 10);
        let c = cfg(
            &base,
            PathClass::Tmp,
            u64::MAX,
            vec![root.display().to_string()],
        );
        assert_eq!(
            names_of(&scan_with_no_leases(&c, None, true)),
            vec![format!("{TOMBSTONE_PREFIX}notes")]
        );
        enforce_with(c, None, false).await.unwrap();
        assert!(notes.join("file").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn locked_tombstone_is_skipped() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        let tomb = root.join(format!("{TOMBSTONE_PREFIX}{}", uuid::Uuid::now_v7()));
        write(&tomb.join(".cargo-lock"), 0);
        write(&tomb.join("file"), 10);
        let c = cfg(
            &base,
            PathClass::Tmp,
            u64::MAX,
            vec![root.display().to_string()],
        );
        let holder = File::open(tomb.join(".cargo-lock")).unwrap();
        holder.lock().unwrap();
        let out = enforce_with(c, None, false).await.unwrap();
        assert!(tomb.join("file").exists());
        assert_eq!(out.evictions.len(), 1, "{:?}", out.evictions);
        assert_eq!(out.evictions[0].outcome, EvictionOutcome::SkippedLocked);
        assert_eq!(out.evictions[0].path, tomb.display().to_string());
        assert_eq!(out.freed_bytes, 0);
    }

    #[cfg(unix)]
    #[test]
    fn budget_eviction_skips_unit_touched_after_scan() {
        let (_d, base) = tmp_base();
        let (root, s) = aged_unit(&base);
        let plan = plan_evictions(&s, OPEN, 0);
        assert_eq!(plan.used_after.get(&0), Some(&1_000));
        std::fs::write(root.join("old/sub/file"), b"fresh").unwrap();
        let ev = apply(&s, &plan.evict, &plan.used_after, false);
        assert_eq!(ev[0].outcome, EvictionOutcome::SkippedUnsafe, "{ev:?}");
        assert!(root.join("old/sub/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn scan_and_removal_compute_the_same_identity() {
        let (_d, base) = tmp_base();
        write(&base.join("fresh"), 10);
        std::fs::create_dir(base.join("dir")).unwrap();
        let dir = fd_remove::open_dir(rustix::fs::CWD, base.as_path()).unwrap();
        for n in [c"fresh", c"dir"] {
            let p = base.join(n.to_str().unwrap());
            let (_, fid) = fd_remove::stat_at(&dir, n).unwrap();
            assert_eq!(id_of(&p), Some(fid));
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[serial_test::serial(list_cache)]
    async fn concurrent_enforce_runs_serially() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let c = cfg(
            &base,
            PathClass::CargoTarget,
            0,
            vec![target.display().to_string()],
        );
        let (a, b) = tokio::join!(
            enforce_with(c.clone(), None, false),
            enforce_with(c.clone(), None, false),
        );
        let all: Vec<Eviction> = a
            .unwrap()
            .evictions
            .into_iter()
            .chain(b.unwrap().evictions)
            .collect();
        assert_eq!(all.len(), 3, "{all:?}");
        assert!(all.iter().all(|e| e.outcome == EvictionOutcome::Deleted));
    }

    #[cfg(unix)]
    fn deep_tree(parent: &Path, depth: usize) {
        use rustix::fs::{Mode, OFlags, mkdirat, openat};
        std::fs::create_dir_all(parent).unwrap();
        let mut fd = openat(
            rustix::fs::CWD,
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY,
            Mode::empty(),
        )
        .unwrap();
        for _ in 0..depth {
            mkdirat(&fd, "d", Mode::from_raw_mode(0o755)).unwrap();
            fd = openat(&fd, "d", OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
        }
        std::fs::write(parent.join("top"), b"x").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn overly_deep_tree_is_refused_and_bounded_tree_is_removed() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        deep_tree(&root.join("deep"), 520);
        deep_tree(&root.join("ok"), 60);
        let c = cfg(&base, PathClass::Tmp, 0, vec![root.display().to_string()]);
        let s = scan_with_no_leases(&c, None, true);
        let ev = apply(
            &s,
            &plan_evictions(&s, OPEN, 0).evict,
            &HashMap::new(),
            false,
        );
        let by_name: HashMap<String, &Eviction> = names(&ev).into_iter().zip(ev.iter()).collect();
        assert_eq!(by_name["deep"].outcome, EvictionOutcome::SkippedUnsafe);
        assert_eq!(
            by_name["deep"].error.as_deref(),
            Some("directory tree is too deep")
        );
        assert_eq!(by_name["ok"].outcome, EvictionOutcome::Deleted);
        assert!(!root.join("ok").exists());
    }

    #[cfg(unix)]
    #[test]
    fn fifo_and_symlinked_lock_files_are_not_locks() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let made_fifo = utils::command::new("mkfifo")
            .args(["-m", "644"])
            .arg(target.join("debug/.cargo-lock"))
            .status()
            .unwrap();
        assert!(made_fifo.success());
        let held = base.join("held.lock");
        write(&held, 0);
        let holder = File::open(&held).unwrap();
        holder.lock().unwrap();
        std::os::unix::fs::symlink(&held, target.join("release/.cargo-lock")).unwrap();
        let c = cfg(
            &base,
            PathClass::CargoTarget,
            0,
            vec![target.display().to_string()],
        );
        let s = scan_with_no_leases(&c, None, true);
        assert!(s.units.iter().all(|u| !u.guards.locked));
        let ev = apply(
            &s,
            &plan_evictions(&s, OPEN, 0).evict,
            &HashMap::new(),
            false,
        );
        assert!(
            ev.iter().all(|e| e.outcome == EvictionOutcome::Deleted),
            "{ev:?}"
        );
        assert!(held.exists());
    }

    #[cfg(unix)]
    #[test]
    fn failed_removal_reports_partial_freed_bytes() {
        let (_d, base) = tmp_base();
        let root = base.join("tmpdir");
        opted_in(&root);
        write(&root.join("item/a"), 64 * 1024);
        write(&root.join("item/z/f"), 10);
        let c = cfg(&base, PathClass::Tmp, 0, vec![root.display().to_string()]);
        let s = scan_with_no_leases(&c, None, true);
        fd_remove::FAIL_UNLINK.with(|f| *f.borrow_mut() = Some(c"f".to_owned()));
        let ev = apply(
            &s,
            &plan_evictions(&s, OPEN, 0).evict,
            &HashMap::new(),
            false,
        );
        fd_remove::FAIL_UNLINK.with(|f| *f.borrow_mut() = None);
        assert_eq!(ev[0].outcome, EvictionOutcome::Failed, "{ev:?}");
        assert!(ev[0].partial);
        assert!(ev[0].freed_bytes >= 64 * 1024);
        assert!(!root.join("item/a").exists());
    }

    #[test]
    fn max_age_evicts_stale_units_regardless_of_budget() {
        let mut s = synthetic(
            vec![unit("a", 100, 10), unit("b", 500, 10), unit("c", 900, 10)],
            u64::MAX,
            10_000,
        );
        s.classes[0].max_age_secs = Some(300);
        let plan = plan_evictions(&s, OPEN, 1_000);
        let picked: Vec<&str> = plan
            .evict
            .iter()
            .map(|&i| s.units[i].name.to_str().unwrap())
            .collect();
        assert_eq!(picked, vec!["a", "b"]);
        assert!(plan.evict.iter().all(|i| plan.used_after[i] == 700));
    }

    #[test]
    fn max_age_then_budget_never_double_counts() {
        let mut s = synthetic(
            vec![unit("a", 100, 10), unit("b", 800, 10), unit("c", 900, 10)],
            15,
            10_000,
        );
        s.classes[0].max_age_secs = Some(300);
        let plan = plan_evictions(&s, OPEN, 1_000);
        let picked: Vec<&str> = plan
            .evict
            .iter()
            .map(|&i| s.units[i].name.to_str().unwrap())
            .collect();
        assert_eq!(picked, vec!["a", "b"]);
    }

    #[test]
    fn max_age_skips_locked_and_crossing_units() {
        let mut locked = unit("locked", 100, 10);
        locked.guards.locked = true;
        let mut crossing = unit("crossing", 100, 10);
        crossing.guards.crosses = true;
        let mut s = synthetic(
            vec![locked, crossing, unit("free", 100, 10)],
            u64::MAX,
            10_000,
        );
        s.classes[0].max_age_secs = Some(1);
        let plan = plan_evictions(&s, OPEN, 1_000);
        assert_eq!(plan.evict.len(), 1);
        assert_eq!(s.units[plan.evict[0]].name, "free");
    }

    #[test]
    fn max_age_dry_run_deletes_nothing_and_execute_removes_only_stale() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let mut c = cfg(
            &base,
            PathClass::CargoTarget,
            u64::MAX,
            vec![target.display().to_string()],
        );
        c.budgets[0].max_age_secs = Some(1_000);
        let s = scan_with_no_leases(&c, None, true);
        let plan = plan_evictions(&s, OPEN, 3_500);
        let ev = apply(&s, &plan.evict, &plan.used_after, true);
        assert_eq!(names(&ev), vec!["release", "prepush"]);
        assert!(ev.iter().all(|e| e.outcome == EvictionOutcome::Planned));
        assert!(target.join("release").exists());
        let ev = apply(&s, &plan.evict, &plan.used_after, false);
        assert!(
            ev.iter().all(|e| e.outcome == EvictionOutcome::Deleted),
            "{ev:?}"
        );
        assert!(!target.join("release").exists());
        assert!(!target.join("prepush").exists());
        assert!(target.join("debug").exists());
    }

    #[test]
    fn max_age_skips_a_unit_whose_lock_is_held() {
        let (_d, base) = tmp_base();
        let target = target_with_profiles(&base);
        let lock_path = target.join("release/.cargo-lock");
        write(&lock_path, 0);
        let mut c = cfg(
            &base,
            PathClass::CargoTarget,
            u64::MAX,
            vec![target.display().to_string()],
        );
        c.budgets[0].max_age_secs = Some(1);
        let holder = File::open(&lock_path).unwrap();
        holder.lock().unwrap();
        let s = scan_with_no_leases(&c, None, true);
        let plan = plan_evictions(&s, OPEN, 10_000);
        let ev = apply(&s, &plan.evict, &plan.used_after, false);
        assert_eq!(names(&ev), vec!["prepush", "debug"]);
        assert!(target.join("release").exists());
        drop(holder);
    }

    #[test]
    fn max_age_never_follows_a_symlinked_unit() {
        let (_d, base) = tmp_base();
        let outside = base.join("outside");
        write(&outside.join("keep.bin"), 64);
        set_mtime(&outside, 1);
        let root = base.join("cache");
        write(&root.join(OPT_IN_MARKER), 0);
        write(&root.join("0/blob"), 64);
        set_mtime(&root.join("0"), 1);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("1")).unwrap();
        let mut c = cfg(
            &base,
            PathClass::CiCache,
            u64::MAX,
            vec![root.display().to_string()],
        );
        c.budgets[0].max_age_secs = Some(1);
        let s = scan_with_no_leases(&c, None, true);
        let plan = plan_evictions(&s, OPEN, 10_000);
        let ev = apply(&s, &plan.evict, &plan.used_after, false);
        assert_eq!(names(&ev), vec!["0"]);
        assert!(outside.join("keep.bin").exists());
        assert!(root.exists());
    }

    #[test]
    fn sccache_root_needs_an_sccache_dir_name() {
        let (_d, base) = tmp_base();
        write(&base.join("sccache/0/b/0b1"), 64);
        write(&base.join("other/0/b/0b1"), 64);
        let c = cfg(
            &base,
            PathClass::Sccache,
            0,
            vec![
                base.join("sccache").display().to_string(),
                base.join("other").display().to_string(),
            ],
        );
        let s = scan_with_no_leases(&c, None, false);
        assert_eq!(s.classes[0].roots, vec![base.join("sccache")]);
        assert_eq!(s.classes[0].refused.len(), 1);
    }

    fn sccache_roots(base: &Path, root: &Path) -> (Vec<PathBuf>, usize) {
        let c = cfg(
            base,
            PathClass::Sccache,
            0,
            vec![root.display().to_string()],
        );
        let s = scan_with_no_leases(&c, None, false);
        (s.classes[0].roots.clone(), s.classes[0].refused.len())
    }

    #[test]
    fn sccache_layout_is_accepted() {
        let (_d, base) = tmp_base();
        let root = base.join("sccache");
        write(&root.join("3/f/3f00"), 64);
        write(&root.join("a/0/a0ff"), 64);
        write(&root.join("CACHEDIR.TAG"), 8);
        write(&root.join(".sccachetmpXYZ"), 8);
        write(&root.join("preprocessor/1/2/12ab"), 8);
        assert_eq!(sccache_roots(&base, &root), (vec![root.clone()], 0));
    }

    #[test]
    fn sccache_named_source_clone_is_refused() {
        let (_d, base) = tmp_base();
        let root = base.join("sccache");
        write(&root.join("3/f/3f00"), 64);
        write(&root.join(".git/HEAD"), 8);
        assert_eq!(sccache_roots(&base, &root), (vec![], 1));
    }

    #[test]
    fn sccache_with_stray_files_is_refused() {
        let (_d, base) = tmp_base();
        let root = base.join("sccache");
        write(&root.join("3/f/3f00"), 64);
        write(&root.join("Cargo.toml"), 8);
        assert_eq!(sccache_roots(&base, &root), (vec![], 1));
        let root2 = base.join("Mozilla.sccache");
        write(&root2.join("3/notes.txt"), 8);
        assert_eq!(sccache_roots(&base, &root2), (vec![], 1));
    }

    #[test]
    fn empty_sccache_dir_is_refused() {
        let (_d, base) = tmp_base();
        let root = base.join("sccache");
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(sccache_roots(&base, &root), (vec![], 1));
    }

    fn stored(pairs: &[(&str, &QuotaConfig)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), serde_json::to_string(v).unwrap()))
            .collect()
    }

    fn budget(class: PathClass, bytes: u64) -> ClassBudget {
        ClassBudget {
            class,
            budget_bytes: bytes,
            roots: vec!["~/x".into()],
            max_age_secs: None,
        }
    }

    #[test]
    fn scope_parses_and_round_trips() {
        for t in ["fleet", "class:ci-runner", "member:abc"] {
            assert_eq!(Scope::parse(t).unwrap().token(), t);
        }
        for bad in ["", "class:", "member: ", "host:x", "fleet:x"] {
            assert!(Scope::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn most_specific_layer_wins_per_field_and_per_class() {
        let fleet = QuotaConfig {
            enabled: Some(true),
            bases: vec!["~/a".into()],
            floor_pct: Some(10),
            floor_max_units: Some(5),
            budgets: vec![budget(PathClass::CargoTarget, 1), budget(PathClass::Tmp, 2)],
            ..QuotaConfig::default()
        };
        let member = QuotaConfig {
            bases: vec!["~/b".into()],
            floor_pct: Some(20),
            budgets: vec![budget(PathClass::CargoTarget, 9)],
            ..QuotaConfig::default()
        };
        let st = stored(&[("fleet", &fleet), ("member:m", &member)]);
        let layers = layers_for(
            &st,
            None,
            None,
            &LocalMember {
                id: "m",
                classes: &[],
                home: None,
            },
        )
        .0;
        let names: Vec<&str> = layers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["fleet", "member:m"]);
        let c = merge_layers(&layers).unwrap();
        assert!(c.enabled());
        assert_eq!(c.bases, vec!["~/b".to_owned()]);
        assert_eq!(c.floor_pct, Some(20));
        assert_eq!(c.floor_max_units, Some(5));
        let mut b: Vec<(PathClass, u64)> = c
            .budgets
            .iter()
            .map(|b| (b.class, b.budget_bytes))
            .collect();
        b.sort_by_key(|(_, n)| *n);
        assert_eq!(b, vec![(PathClass::Tmp, 2), (PathClass::CargoTarget, 9)]);
    }

    #[test]
    fn bases_come_from_the_most_specific_layer_that_sets_them() {
        let fleet = QuotaConfig {
            bases: vec!["~/a".into(), "~/b".into()],
            ..QuotaConfig::default()
        };
        let class = QuotaConfig {
            floor_pct: Some(20),
            ..QuotaConfig::default()
        };
        let member = QuotaConfig {
            bases: vec!["~/a".into()],
            ..QuotaConfig::default()
        };
        let st = stored(&[("fleet", &fleet), ("class:x", &class)]);
        let classes = vec!["x".to_owned()];
        let c = merge_layers(
            &layers_for(
                &st,
                None,
                None,
                &LocalMember {
                    id: "m",
                    classes: &classes,
                    home: None,
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(c.bases, vec!["~/a".to_owned(), "~/b".to_owned()]);
        let st = stored(&[
            ("fleet", &fleet),
            ("class:x", &class),
            ("member:m", &member),
        ]);
        let c = merge_layers(
            &layers_for(
                &st,
                None,
                None,
                &LocalMember {
                    id: "m",
                    classes: &classes,
                    home: None,
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(c.bases, vec!["~/a".to_owned()]);
    }

    #[test]
    fn legacy_budget_member_applies_only_to_that_member() {
        let raw = r#"{"bases":["~/x"],"budgets":[
            {"class":"tmp","budgetBytes":1,"roots":["~/x/t"],"member":"m"},
            {"class":"sccache","budgetBytes":1,"roots":["~/x/s"],"member":"other"},
            {"class":"cargo-target","budgetBytes":1,"roots":["~/x/c"]}]}"#;
        let st = HashMap::from([("fleet".to_owned(), raw.to_owned())]);
        let c = merge_layers(
            &layers_for(
                &st,
                None,
                None,
                &LocalMember {
                    id: "m",
                    classes: &[],
                    home: None,
                },
            )
            .0,
        )
        .unwrap();
        let classes: Vec<PathClass> = c.budgets.iter().map(|b| b.class).collect();
        assert_eq!(classes, vec![PathClass::Tmp, PathClass::CargoTarget]);
        assert!(!serde_json::to_string(&c).unwrap().contains("member"));
    }

    #[test]
    fn another_members_row_does_not_apply_here() {
        let other = QuotaConfig {
            enabled: Some(true),
            ..QuotaConfig::default()
        };
        let st = stored(&[("member:other", &other)]);
        assert!(
            layers_for(
                &st,
                None,
                None,
                &LocalMember {
                    id: "m",
                    classes: &[],
                    home: None
                }
            )
            .0
            .is_empty()
        );
    }

    #[test]
    fn ci_runner_class_gets_the_default_until_a_class_row_exists() {
        let classes = vec![CI_RUNNER_CLASS.to_owned()];
        let layers = layers_for(
            &HashMap::new(),
            None,
            None,
            &LocalMember {
                id: "m",
                classes: &classes,
                home: Some(Path::new("/home/runner")),
            },
        )
        .0;
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].0, "class:ci-runner (default)");
        let c = merge_layers(&layers).unwrap();
        assert!(c.enabled());
        assert!(c.build_cache_keep_bytes.is_some());
        assert_eq!(c.prune_dangling_images, Some(true));
        assert!(c.budgets.iter().all(|b| b.max_age_secs.is_some()));
        assert!(c.budgets.iter().any(|b| b.class == PathClass::Sccache));
        validate(&c, None, false).unwrap();

        let custom = QuotaConfig {
            enabled: Some(false),
            ..QuotaConfig::default()
        };
        let st = stored(&[("class:ci-runner", &custom)]);
        let layers = layers_for(
            &st,
            None,
            None,
            &LocalMember {
                id: "m",
                classes: &classes,
                home: None,
            },
        )
        .0;
        assert_eq!(layers[0].0, "class:ci-runner");
        assert!(!merge_layers(&layers).unwrap().enabled());
        assert!(
            layers_for(
                &HashMap::new(),
                None,
                None,
                &LocalMember {
                    id: "m",
                    classes: &[],
                    home: None
                }
            )
            .0
            .is_empty()
        );
    }

    #[test]
    fn ci_runner_default_auto_applies_unless_the_member_opts_out() {
        let classes = vec![CI_RUNNER_CLASS.to_owned()];
        let layers = layers_for(
            &HashMap::new(),
            None,
            None,
            &LocalMember {
                id: "m",
                classes: &classes,
                home: None,
            },
        )
        .0;
        assert!(merge_layers(&layers).unwrap().auto_apply());

        let member = QuotaConfig {
            auto_apply: Some(false),
            ..QuotaConfig::default()
        };
        let st = stored(&[("member:m", &member)]);
        let layers = layers_for(
            &st,
            None,
            None,
            &LocalMember {
                id: "m",
                classes: &classes,
                home: None,
            },
        )
        .0;
        assert!(!merge_layers(&layers).unwrap().auto_apply());
    }

    #[test]
    fn ci_runner_default_roots_come_from_the_runner_config_and_env() {
        let (_d, base) = tmp_base();
        let orca_home = base.join("orca");
        let runner_home = base.join("runner");
        let cfg_dir = orca_home.join(crate::ci_runner::MACOS_CONFIG_DIR);
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(cfg_dir.join(".runner"), "{}").unwrap();
        std::fs::write(
            cfg_dir.join("config.yaml"),
            "runner:\n  envs:\n    SCCACHE_LOCAL_DIR: /srv/ci/sccache\n",
        )
        .unwrap();
        let paths = RunnerPaths::derive(Some(&orca_home), Some(&runner_home));
        assert_eq!(paths.sccache, Some(PathBuf::from("/srv/ci/sccache")));
        let c = ci_runner_default(&paths);
        let sccache = c
            .budgets
            .iter()
            .find(|b| b.class == PathClass::Sccache)
            .unwrap();
        assert_eq!(sccache.roots, vec!["/srv/ci/sccache".to_owned()]);
        assert!(c.bases.contains(&"/srv/ci".to_owned()));
        let slot = runner_home.join(crate::ci_runner::MACOS_SLOT_SUBPATH);
        let cargo: Vec<_> = c
            .budgets
            .iter()
            .filter(|b| b.class == PathClass::CargoTarget)
            .collect();
        if cfg!(target_os = "macos") {
            assert_eq!(cargo.len(), 1);
            assert_eq!(
                cargo[0].roots,
                vec![slot.join("*/*/*").display().to_string()]
            );
            assert!(c.bases.contains(&slot.display().to_string()));
        } else {
            assert!(cargo.is_empty());
        }
        validate(&c, None, false).unwrap();
    }

    #[test]
    fn ci_runner_default_never_reaches_into_dev_checkouts() {
        let home = Path::new("/home/dev");
        let c = ci_runner_default(&RunnerPaths::derive(None, Some(home)));
        let code = home.join("code");
        assert!(
            !c.bases
                .iter()
                .any(|b| Path::new(b).starts_with(&code) || b.contains("~/code"))
        );
        assert!(
            c.budgets
                .iter()
                .flat_map(|b| &b.roots)
                .all(|r| !r.contains("/code/") && !r.contains("~/code"))
        );
    }

    #[test]
    fn legacy_setting_applies_only_without_a_member_row() {
        let legacy = serde_json::to_string(&QuotaConfig {
            floor_pct: Some(33),
            ..QuotaConfig::default()
        })
        .unwrap();
        let layers = layers_for(
            &HashMap::new(),
            Some(&legacy),
            None,
            &LocalMember {
                id: "m",
                classes: &[],
                home: None,
            },
        )
        .0;
        assert_eq!(layers[0].0, CONFIG_KEY);
        let member = QuotaConfig {
            floor_pct: Some(44),
            ..QuotaConfig::default()
        };
        let st = stored(&[("member:m", &member)]);
        let layers = layers_for(
            &st,
            Some(&legacy),
            None,
            &LocalMember {
                id: "m",
                classes: &[],
                home: None,
            },
        )
        .0;
        assert_eq!(layers.len(), 1);
        assert_eq!(merge_layers(&layers).unwrap().floor_pct, Some(44));
    }

    #[test]
    fn legacy_runner_cache_dir_adds_to_class_bases_and_member_bases_replace() {
        let class = QuotaConfig {
            enabled: Some(true),
            bases: vec!["/srv/slots".into(), "/srv/ci".into()],
            budgets: vec![ClassBudget {
                class: PathClass::Sccache,
                budget_bytes: GIB,
                roots: vec!["/srv/ci/sccache".into()],
                max_age_secs: None,
            }],
            ..QuotaConfig::default()
        };
        let token = Scope::Class(CI_RUNNER_CLASS.to_owned()).token();
        let st = stored(&[(token.as_str(), &class)]);
        let classes = [CI_RUNNER_CLASS.to_owned()];
        let layers = layers_for(
            &st,
            None,
            Some(("/srv/runner/actcache", 7)),
            &LocalMember {
                id: "m",
                classes: &classes,
                home: None,
            },
        )
        .0;
        let c = merge_layers(&layers).unwrap();
        assert_eq!(
            c.bases,
            vec![
                "/srv/slots".to_owned(),
                "/srv/ci".to_owned(),
                "/srv/runner".to_owned()
            ]
        );
        assert!(c.budgets.iter().any(|b| b.class == PathClass::Sccache));
        assert!(c.budgets.iter().any(|b| b.class == PathClass::CiCache));

        let member = QuotaConfig {
            bases: vec!["/srv/only".into()],
            ..QuotaConfig::default()
        };
        let st = stored(&[(token.as_str(), &class), ("member:m", &member)]);
        let layers = layers_for(
            &st,
            None,
            Some(("/srv/runner/actcache", 7)),
            &LocalMember {
                id: "m",
                classes: &classes,
                home: None,
            },
        )
        .0;
        assert_eq!(
            merge_layers(&layers).unwrap().bases,
            vec!["/srv/only".to_owned()]
        );
    }

    #[test]
    fn legacy_runner_cache_dir_becomes_a_size_only_ci_cache_budget() {
        let layers = layers_for(
            &HashMap::new(),
            None,
            Some(("/srv/runner/actcache", 7)),
            &LocalMember {
                id: "m",
                classes: &[],
                home: None,
            },
        )
        .0;
        assert_eq!(layers[0].0, LEGACY_RUNNER_CACHE_DIR_KEY);
        let c = merge_layers(&layers).unwrap();
        assert!(c.enabled());
        assert_eq!(c.bases, vec!["/srv/runner".to_owned()]);
        assert_eq!(c.budgets.len(), 1);
        let b = &c.budgets[0];
        assert_eq!(b.class, PathClass::CiCache);
        assert_eq!(b.budget_bytes, 7 * GIB);
        assert_eq!(b.roots, vec!["/srv/runner/actcache/cache".to_owned()]);
        assert_eq!(b.max_age_secs, None);
        assert!(
            layers_for(
                &HashMap::new(),
                None,
                None,
                &LocalMember {
                    id: "m",
                    classes: &[],
                    home: None
                }
            )
            .0
            .is_empty()
        );
    }

    #[test]
    fn enforce_title_claims_freed_bytes_only_when_something_was_freed() {
        let out = StorageQuotaEnforceOutput {
            dry_run: false,
            evictions: Vec::new(),
            freed_bytes: 0,
            floor_shortfalls: Vec::new(),
            build_cache: Vec::new(),
            dangling_images: Vec::new(),
            refused_bases: vec![RefusedRoot {
                path: "/etc".to_owned(),
                reason: "is or contains a system directory".to_owned(),
            }],
            refused_roots: Vec::new(),
            expired_leases: Vec::new(),
        };
        let title = enforce_title(&out, "h");
        assert!(!title.contains("freed"), "{title}");
        let freed = StorageQuotaEnforceOutput {
            freed_bytes: 3 * 1_048_576,
            ..out
        };
        assert_eq!(
            enforce_title(&freed, "h"),
            "storage quota janitor freed 3 MiB on h"
        );
    }

    #[test]
    fn unparseable_layer_is_skipped_and_reported() {
        let member = QuotaConfig {
            floor_pct: Some(30),
            ..QuotaConfig::default()
        };
        let mut st = stored(&[("member:m", &member)]);
        st.insert("fleet".to_owned(), "{not json".to_owned());
        let (layers, unparseable) = layers_for(
            &st,
            None,
            None,
            &LocalMember {
                id: "m",
                classes: &[],
                home: None,
            },
        );
        assert_eq!(unparseable, vec!["fleet: unparseable".to_owned()]);
        assert_eq!(layers.len(), 1);
        assert_eq!(merge_layers(&layers).unwrap().floor_pct, Some(30));
    }

    fn quota_row(
        owner: &str,
        name: &str,
        by: &str,
        at: &str,
        json: &str,
    ) -> db::config_store::ConfigRow {
        db::config_store::ConfigRow {
            id: utils::id::new(),
            host_owner: owner.into(),
            noun: CONFIG_NOUN.into(),
            name: name.into(),
            json: json.into(),
            is_replica: owner != "a",
            updated_at: at.into(),
            updated_by: by.into(),
        }
    }

    #[test]
    fn newest_trusted_local_row_wins() {
        let (best, ignored) = trusted_by_name(
            vec![
                quota_row("a", "fleet", "admin", "2026-12-01T00:00:00Z", "old"),
                quota_row("a", "fleet", "admin", "2026-12-02T00:00:00Z", "new"),
            ],
            "a",
            |w| w == "admin",
        );
        assert_eq!(best["fleet"], "new");
        assert!(ignored.is_empty());
    }

    #[test]
    fn a_newer_replica_from_another_owner_is_ignored() {
        let (best, ignored) = trusted_by_name(
            vec![
                quota_row("a", "fleet", "admin", "2026-12-01T00:00:00Z", "mine"),
                quota_row("b", "fleet", "admin", "2026-12-02T00:00:00Z", "theirs"),
            ],
            "a",
            |_| true,
        );
        assert_eq!(best["fleet"], "mine");
        assert_eq!(ignored, vec!["fleet@b".to_owned()]);
    }

    #[test]
    fn a_member_row_owned_by_another_member_is_ignored() {
        let (best, ignored) = trusted_by_name(
            vec![
                quota_row("b", "member:a", "admin", "2026-12-01T00:00:00Z", "x"),
                quota_row("a", "member:b", "admin", "2026-12-01T00:00:00Z", "y"),
            ],
            "a",
            |_| true,
        );
        assert!(best.is_empty());
        assert_eq!(
            ignored,
            vec!["member:a@b".to_owned(), "member:b@a".to_owned()]
        );
    }

    #[test]
    fn fleet_and_class_rows_need_an_admin_writer() {
        let (best, ignored) = trusted_by_name(
            vec![
                quota_row("a", "fleet", "u-bob", "2026-12-01T00:00:00Z", "x"),
                quota_row("a", "class:ci-runner", "u-bob", "2026-12-01T00:00:00Z", "y"),
                quota_row("a", "member:a", "u-bob", "2026-12-01T00:00:00Z", "z"),
            ],
            "a",
            |w| w == "admin",
        );
        assert_eq!(best.len(), 1);
        assert_eq!(best["member:a"], "z");
        assert_eq!(ignored.len(), 2);
    }

    #[test]
    fn writer_is_admin_checks_the_users_role() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("quota.db"), || {
            let conn = db::open_default().unwrap();
            identities::users::insert(
                &conn,
                &identities::users::NewUser {
                    id: "u-ann",
                    username: "ann",
                    password_hash: "x",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            identities::users::insert(
                &conn,
                &identities::users::NewUser {
                    id: "u-bob",
                    username: "bob",
                    password_hash: "x",
                    role: "member",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            assert!(writer_is_admin(&conn, "u-ann"));
            assert!(writer_is_admin(&conn, LOCAL_WRITER));
            assert!(!writer_is_admin(&conn, "u-bob"));
            assert!(!writer_is_admin(&conn, "u-ghost"));
        });
    }

    struct PruneMock {
        kind: container_runtime::RuntimeKind,
        supports: bool,
        calls: Mutex<Vec<(u64, bool)>>,
        image_calls: Mutex<Vec<bool>>,
    }

    #[derive::orca_async]
    impl container_runtime::RuntimeAdapter for PruneMock {
        fn kind(&self) -> container_runtime::RuntimeKind {
            self.kind
        }
        async fn list(
            &self,
            _f: &container_runtime::ListFilter,
        ) -> Result<Vec<container_runtime::Container>, container_runtime::AdapterError> {
            Ok(Vec::new())
        }
        async fn inspect(
            &self,
            id: &str,
        ) -> Result<container_runtime::Container, container_runtime::AdapterError> {
            Err(container_runtime::AdapterError::NotFound(id.into()))
        }
        async fn start(&self, _id: &str) -> Result<(), container_runtime::AdapterError> {
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), container_runtime::AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), container_runtime::AdapterError> {
            Ok(())
        }
        async fn logs(
            &self,
            _id: &str,
            _t: container_runtime::LogTail,
        ) -> Result<String, container_runtime::AdapterError> {
            Ok(String::new())
        }
        fn supports_build_cache_prune(&self) -> bool {
            self.supports
        }
        async fn prune_build_cache(
            &self,
            keep_bytes: u64,
            dry_run: bool,
        ) -> Result<container_runtime::PruneReport, container_runtime::AdapterError> {
            self.calls.lock().unwrap().push((keep_bytes, dry_run));
            Ok(container_runtime::PruneReport {
                reclaimed_bytes: 42,
                items: vec!["c1".into()],
            })
        }
        fn supports_dangling_image_prune(&self) -> bool {
            self.supports
        }
        async fn prune_dangling_images(
            &self,
            dry_run: bool,
        ) -> Result<container_runtime::PruneReport, container_runtime::AdapterError> {
            self.image_calls.lock().unwrap().push(dry_run);
            Ok(container_runtime::PruneReport {
                reclaimed_bytes: 64,
                items: vec!["sha256:d1".into()],
            })
        }
    }

    fn prune_mock(
        kind: container_runtime::RuntimeKind,
        supports: bool,
    ) -> std::sync::Arc<PruneMock> {
        std::sync::Arc::new(PruneMock {
            kind,
            supports,
            calls: Mutex::new(Vec::new()),
            image_calls: Mutex::new(Vec::new()),
        })
    }

    type Adapters = Vec<std::sync::Arc<dyn container_runtime::RuntimeAdapter>>;

    fn docker_and_lxc() -> (
        std::sync::Arc<PruneMock>,
        std::sync::Arc<PruneMock>,
        Adapters,
    ) {
        let docker = prune_mock(container_runtime::RuntimeKind::Docker, true);
        let lxc = prune_mock(container_runtime::RuntimeKind::Lxc, false);
        let adapters: Adapters = vec![
            std::sync::Arc::<PruneMock>::clone(&docker),
            std::sync::Arc::<PruneMock>::clone(&lxc),
        ];
        (docker, lxc, adapters)
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn build_cache_prune_calls_the_runtime_seam_with_keep_and_execute() {
        let (docker, lxc, adapters) = docker_and_lxc();
        let out = block_on(prune_build_caches(&adapters, 7, false));
        assert_eq!(*docker.calls.lock().unwrap(), vec![(7, false)]);
        assert!(lxc.calls.lock().unwrap().is_empty());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].runtime.as_deref(), Some("docker"));
        assert_eq!(out[0].items, vec!["c1".to_owned()]);
        assert_eq!(out[0].reclaimed_bytes, 42);
        assert!(out[0].pruned);
        assert!(out[0].error.is_none());
    }

    #[test]
    fn build_cache_dry_run_only_plans() {
        let docker = prune_mock(container_runtime::RuntimeKind::Docker, true);
        let adapters: Vec<std::sync::Arc<dyn container_runtime::RuntimeAdapter>> =
            vec![std::sync::Arc::<PruneMock>::clone(&docker)];
        let out = block_on(prune_build_caches(&adapters, 9, true));
        assert_eq!(*docker.calls.lock().unwrap(), vec![(9, true)]);
        assert!(!out[0].pruned);
        assert_eq!(out[0].items, vec!["c1".to_owned()]);
    }

    #[test]
    fn build_cache_without_a_supporting_runtime_is_reported() {
        let lxc = prune_mock(container_runtime::RuntimeKind::Lxc, false);
        let adapters: Vec<std::sync::Arc<dyn container_runtime::RuntimeAdapter>> = vec![lxc];
        let out = block_on(prune_build_caches(&adapters, 1, false));
        assert_eq!(out.len(), 1);
        assert!(out[0].runtime.is_none());
        assert!(!out[0].pruned);
        assert_eq!(out[0].error.as_deref(), Some(NO_BUILD_CACHE_RUNTIME));
        assert_eq!(
            block_on(prune_build_caches(&[], 1, true))[0]
                .error
                .as_deref(),
            Some(NO_BUILD_CACHE_RUNTIME)
        );
    }

    #[test]
    fn dangling_image_prune_calls_the_runtime_seam_and_executes() {
        let (docker, lxc, adapters) = docker_and_lxc();
        let out = block_on(prune_dangling_images(&adapters, false));
        assert_eq!(*docker.image_calls.lock().unwrap(), vec![false]);
        assert!(lxc.image_calls.lock().unwrap().is_empty());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].runtime.as_deref(), Some("docker"));
        assert_eq!(out[0].items, vec!["sha256:d1".to_owned()]);
        assert_eq!(out[0].reclaimed_bytes, 64);
        assert!(out[0].pruned);
        assert!(out[0].error.is_none());
    }

    #[test]
    fn dangling_image_dry_run_only_plans() {
        let docker = prune_mock(container_runtime::RuntimeKind::Docker, true);
        let adapters: Vec<std::sync::Arc<dyn container_runtime::RuntimeAdapter>> =
            vec![std::sync::Arc::<PruneMock>::clone(&docker)];
        let out = block_on(prune_dangling_images(&adapters, true));
        assert_eq!(*docker.image_calls.lock().unwrap(), vec![true]);
        assert!(!out[0].pruned);
        assert_eq!(out[0].items, vec!["sha256:d1".to_owned()]);
    }

    #[test]
    fn dangling_image_without_a_supporting_runtime_is_reported() {
        let lxc = prune_mock(container_runtime::RuntimeKind::Lxc, false);
        let adapters: Vec<std::sync::Arc<dyn container_runtime::RuntimeAdapter>> = vec![lxc];
        let out = block_on(prune_dangling_images(&adapters, false));
        assert_eq!(out.len(), 1);
        assert!(out[0].runtime.is_none());
        assert!(!out[0].pruned);
        assert_eq!(out[0].error.as_deref(), Some(NO_DANGLING_IMAGE_RUNTIME));
        assert_eq!(
            block_on(prune_dangling_images(&[], true))[0]
                .error
                .as_deref(),
            Some(NO_DANGLING_IMAGE_RUNTIME)
        );
    }

    #[test]
    fn prune_dangling_images_is_off_unless_set() {
        assert!(QuotaConfig::default().prune_dangling_images.is_none());
        let c: QuotaConfig = serde_json::from_str(r#"{"pruneDanglingImages":true}"#).unwrap();
        assert_eq!(c.prune_dangling_images, Some(true));
    }

    #[test]
    fn build_cache_keep_bytes_reads_the_earlier_docker_key() {
        let c: QuotaConfig = serde_json::from_str(r#"{"dockerBuildCacheKeepBytes":3}"#).unwrap();
        assert_eq!(c.build_cache_keep_bytes, Some(3));
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["buildCacheKeepBytes"], 3);
        assert!(v.get("dockerBuildCacheKeepBytes").is_none());
    }

    #[test]
    #[serial_test::serial(list_cache)]
    fn admin_upsert_is_loaded_and_a_planted_fleet_row_is_ignored() {
        use contract::config::{Config, Model};
        let dir = tempfile::tempdir().unwrap();
        system::host_identity::init(dir.path()).ok();
        db::with_thread_db_path(&dir.path().join("quota.db"), || {
            let conn = db::open_default().unwrap();
            identities::users::insert(
                &conn,
                &identities::users::NewUser {
                    id: "u-ann",
                    username: "ann",
                    password_hash: "x",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            let local = system::host_identity::machine_id().to_owned();
            db::config_store::set(
                &conn,
                &local,
                db::config_store::RowKey {
                    host_owner: &local,
                    noun: CONFIG_NOUN,
                    name: "class:x",
                },
                "{}",
                "u-bob",
            )
            .unwrap();
            let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(Config {
                anthropic_api_key: None,
                lmstudio_url: String::new(),
                ollama_url: String::new(),
                default_model: Model::LMStudio {
                    id: String::new(),
                    url: String::new(),
                },
                app_dir: dir.path().to_path_buf(),
                memory_root: dir.path().to_path_buf(),
                db_path: dir.path().join("ctx.db"),
                ports: contract::config::Ports::default(),
                env: contract::config::OrcaEnv::default(),
                dev_mode: contract::config::DevMode::Off,
            }));
            ctx.set_verified_caller(Some(contract::CallerIdentity {
                user_id: "u-ann".into(),
                username: "ann".into(),
                role: "admin".into(),
                can_mutate: true,
            }));
            let out = storage_quota_config_upsert(
                StorageQuotaConfigUpsertArgs {
                    scope: Some("fleet".into()),
                    config: QuotaConfig {
                        enabled: Some(false),
                        ..QuotaConfig::default()
                    },
                },
                &ctx,
            )
            .unwrap();
            assert!(out.warning.is_some_and(|w| w.contains("#1249")));
            let (loaded, ignored) = load_config(None).unwrap();
            assert!(loaded.unwrap().layers.contains(&"fleet".to_owned()));
            assert_eq!(ignored, vec![format!("class:x@{local}")]);
        });
    }

    #[test]
    fn scope_write_check_refuses_other_members_and_warns_on_shared_layers() {
        let err = scope_write_check(&Scope::Member("other".into()), "me").unwrap_err();
        assert!(err.to_string().contains("must name this member"), "{err}");
        assert_eq!(
            scope_write_check(&Scope::Member("me".into()), "me").unwrap(),
            None
        );
        for s in [Scope::Fleet, Scope::Class("ci-runner".into())] {
            let w = scope_write_check(&s, "me").unwrap().unwrap();
            assert!(w.contains(&s.token()) && w.contains("#1249"), "{w}");
        }
    }

    #[test]
    fn upsert_args_flatten_the_config_beside_the_scope() {
        let a: StorageQuotaConfigUpsertArgs = serde_json::from_str(
            r#"{"scope":"class:ci-runner","enabled":true,"buildCacheKeepBytes":5,
                "budgets":[{"class":"sccache","budgetBytes":1,"roots":["~/.cache/sccache"],"maxAgeSecs":60}]}"#,
        )
        .unwrap();
        assert_eq!(a.scope.as_deref(), Some("class:ci-runner"));
        assert_eq!(a.config.enabled, Some(true));
        assert_eq!(a.config.build_cache_keep_bytes, Some(5));
        assert_eq!(a.config.budgets[0].class, PathClass::Sccache);
        assert_eq!(a.config.budgets[0].max_age_secs, Some(60));
    }

    #[test]
    fn non_admin_list_keeps_usage_and_drops_policy() {
        let refused = || RefusedRoot {
            path: "/srv/x".into(),
            reason: "outside every base".into(),
        };
        let out = without_policy(StorageQuotaListOutput {
            configured: true,
            enabled: true,
            layers: vec!["fleet".into()],
            ignored_layers: vec!["member:m@x".into()],
            floor_pct: DEFAULT_FLOOR_PCT,
            refused_bases: vec![refused()],
            classes: vec![ClassReport {
                class: PathClass::Tmp,
                budget_bytes: 10,
                used_bytes: 20,
                over_budget: true,
                roots: vec!["/srv/tmp".into()],
                refused: vec![refused()],
                crossing: vec!["/srv/tmp/mnt".into()],
            }],
            volumes: vec![VolumeReport {
                mount: "/srv".into(),
                total_bytes: 100,
                avail_bytes: 5,
                floor_bytes: 10,
                below_floor: true,
            }],
        });
        assert!(!out.configured && !out.enabled && out.floor_pct == 0);
        assert!(out.layers.is_empty() && out.ignored_layers.is_empty());
        assert!(out.refused_bases.is_empty());
        let class = &out.classes[0];
        assert_eq!((class.class, class.used_bytes), (PathClass::Tmp, 20));
        assert_eq!((class.budget_bytes, class.over_budget), (0, false));
        assert!(class.roots.is_empty() && class.refused.is_empty() && class.crossing.is_empty());
        let volume = &out.volumes[0];
        assert_eq!(
            (
                volume.mount.as_str(),
                volume.total_bytes,
                volume.avail_bytes
            ),
            ("/srv", 100, 5)
        );
        assert_eq!((volume.floor_bytes, volume.below_floor), (0, false));
    }

    #[test]
    #[serial_test::serial(list_cache)]
    fn list_store_is_dropped_after_invalidation() {
        let out = StorageQuotaListOutput {
            configured: true,
            enabled: true,
            layers: Vec::new(),
            ignored_layers: Vec::new(),
            floor_pct: DEFAULT_FLOOR_PCT,
            refused_bases: Vec::new(),
            classes: Vec::new(),
            volumes: Vec::new(),
        };
        let key = "list-generation-test".to_owned();
        let stale = LIST_GENERATION.load(Ordering::SeqCst);
        invalidate_list_cache();
        store_list(stale, key.clone(), &out);
        assert!(cached_list(&key).is_none());
        let fresh = LIST_GENERATION.load(Ordering::SeqCst);
        store_list(fresh, key.clone(), &out);
        assert!(cached_list(&key).is_some());
        invalidate_list_cache();
    }
}

#[cfg(test)]
mod mesh_relay_tests {
    use std::sync::Arc;

    fn viewer() -> contract::CallerIdentity {
        contract::CallerIdentity {
            user_id: "u_vic".into(),
            username: "vic".into(),
            role: "viewer".into(),
            can_mutate: true,
        }
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn a_relayed_viewer_gets_no_quota_policy() {
        let home = tempfile::tempdir().unwrap();
        let _home = system::test_env::fresh_home();
        system::host_identity::init(home.path()).ok();
        dispatch::init().expect("core-verb key claimable in this test process");
        mesh::dispatcher::install(Arc::new(system::test_caller::ctx_as(home.path(), "admin")));
        let out = mesh::dispatcher::dispatch(
            "storage.quota.list",
            serde_json::json!({}),
            None,
            Some(viewer()),
            "peer",
        )
        .await
        .unwrap();
        assert_eq!(out["floorPct"], serde_json::json!(0), "{out}");
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn the_host_operator_keeps_quota_policy_off_the_mesh() {
        let home = tempfile::tempdir().unwrap();
        let _home = system::test_env::fresh_home();
        system::host_identity::init(home.path()).ok();
        let host = system::test_caller::ctx_as(home.path(), "admin");
        let out = dispatch::dispatch("storage.quota.list", serde_json::json!({}), &host)
            .await
            .unwrap();
        assert_ne!(out["floorPct"], serde_json::json!(0), "{out}");
    }
}
