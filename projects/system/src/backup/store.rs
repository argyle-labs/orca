//! Generic, location-agnostic backup store.
//!
//! One filesystem tree beneath a target-supplied `root`, laid out as:
//!
//! ```text
//! <root>/<collection…>/<id>/
//!     manifest.json   — the typed `BackupRecord` (written last, on commit)
//!     payload/…       — provider-written backup files
//! ```
//!
//! `<collection…>` is the provider-declared labeled layout (e.g.
//! `hosts/thor`). The store treats it as an opaque relative path, so it
//! organizes backups identically beneath any target root. `id` is a sortable
//! compact UTC stamp (`YYYYMMDD-HHMMSS`), suffixed on a shared store with the
//! writer's id tag (`YYYYMMDD-HHMMSS-<tag>`, see [`BackupWriter::id_tag`]) so
//! hosts sharing one pool never mint the same id. A backup's identity
//! (`kind`+`instance`) lives in its manifest; listing and selection filter on
//! that manifest identity, so a provider may file backups under any layout. The
//! store owns dating, listing, selection, and retention pruning
//! ([[service-backup-restore-location-agnostic]]).
//!
//! A slot dir with a `manifest.json` is a complete backup; one without is
//! in-progress and is skipped by `list`/`resolve`. A manifest's slot and payload
//! dirs are always derived from where the manifest was found, never from its
//! contents, and its `id` must equal its slot dir's name: on a shared pool a
//! manifest may come from another host or be crafted, and prune deletes the
//! slot. Entries named `.orca-*` belong to the store or the target plugin (lock,
//! staging, trash) and are never walked.
//!
//! Listing tolerates manifests it cannot use (warned and skipped). Selection is
//! strict: [`BackupStore::resolve`] and [`BackupStore::index`] refuse to pick
//! when a skipped manifest could be the one being picked.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use contract::backup::{
    BackupRecord, BackupSelector, BackupWriter, Retention, STAGE_LOCK_FILE, STAGE_LOCK_TIMEOUT,
};
use utils::time::Timestamp;

/// One backup a prune selected for removal but could not remove.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PruneFailure {
    pub id: String,
    pub path: String,
    pub error: String,
}
/// What a prune INTENDED versus what it achieved.
///
/// A prune that selects 107 snapshots and removes none is a total failure, but
/// reported as a count of warnings it is indistinguishable from partial success
/// — that is exactly how a fleet-wide retention policy looked applied for weeks
/// while every snapshot stayed on disk (#610). Carrying both numbers makes the
/// difference impossible to lose: `selected` is the intent, `removed` is the
/// outcome, and anything short of equality is a failure, never a warning.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PruneReport {
    /// How many backups the retention policy chose to remove.
    pub selected: usize,
    /// The backups actually gone from the store.
    pub removed: Vec<BackupRecord>,
    /// Per-backup reasons for every removal that did not happen.
    pub failures: Vec<PruneFailure>,
}

impl PruneReport {
    /// True only when every selected backup was actually removed.
    pub fn is_complete(&self) -> bool {
        self.failures.is_empty() && self.removed.len() == self.selected
    }

    /// `selected N, removed M` — the reconciliation the issue asks for, in the
    /// one line an operator reads.
    pub fn summary(&self) -> String {
        format!("selected {}, removed {}", self.selected, self.removed.len())
    }
}

const MANIFEST: &str = "manifest.json";
const PAYLOAD: &str = "payload";
/// Entries with this prefix are store/plugin bookkeeping, never backups.
const RESERVED_PREFIX: &str = ".orca-";
const MANIFEST_TMP: &str = ".orca-manifest.json.tmp";
/// Prefix of a slot staged for deletion by [`remove_slot`].
const REMOVING_PREFIX: &str = ".orca-removing-";
/// Matches the smb target's manifest cap.
const MAX_MANIFEST_BYTES: u64 = 1 << 20;
/// An in-progress slot untouched this long is abandoned, not being written.
const ABANDONED_SLOT_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const LOCK_POLL: Duration = Duration::from_millis(250);

/// A filesystem-backed store of dated backups.
#[derive(Debug, Clone)]
pub struct BackupStore {
    root: PathBuf,
    shared: bool,
}

/// A complete backup and the slot dir its manifest was found in.
struct Located {
    rec: BackupRecord,
    slot: PathBuf,
}

/// A manifest or directory the walk could not use.
#[derive(Debug, Clone)]
pub struct Skipped {
    pub path: PathBuf,
    /// The `(kind, instance)` the manifest claimed, when it parsed that far.
    pub identity: Option<(String, String)>,
    pub error: String,
}

impl Skipped {
    /// Whether this skip could be a backup of `kind` (and `instance`, if given).
    fn may_hide(&self, kind: &str, instance: Option<&str>) -> bool {
        self.identity
            .as_ref()
            .is_none_or(|(k, i)| k == kind && instance.is_none_or(|want| want == i))
    }
}

/// Everything one walk of the tree found.
struct Walk {
    located: Vec<Located>,
    skipped: Vec<Skipped>,
}

/// One kind's backups in a store, by instance, from a single walk.
#[derive(Debug)]
pub struct KindIndex {
    kind: String,
    /// Newest first within each instance.
    by_instance: BTreeMap<String, Vec<BackupRecord>>,
    skipped: Vec<Skipped>,
}

impl KindIndex {
    /// Every instance with at least one backup.
    pub fn instances(&self) -> impl Iterator<Item = &String> {
        self.by_instance.keys()
    }

    /// `instance`'s backups, newest first. Errors when a manifest the walk
    /// skipped could belong to it, since the newest might be the one missing.
    pub fn records(&self, instance: &str) -> Result<&[BackupRecord]> {
        refuse_hidden(&self.skipped, &self.kind, Some(instance))?;
        Ok(self
            .by_instance
            .get(instance)
            .map(Vec::as_slice)
            .unwrap_or_default())
    }
}

/// An exclusive hold on a store's [`STAGE_LOCK_FILE`]; released on drop.
#[derive(Debug)]
pub struct StageLock {
    _file: fs::File,
}

enum LockFailure {
    TimedOut,
    Io(std::io::Error),
}

impl BackupStore {
    /// A store rooted at `root`. The directory is created lazily on first write.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            shared: false,
        }
    }

    /// Mark the store as a pool several hosts write: new slot ids carry this
    /// host's id tag so concurrent writers never collide on an id.
    pub fn shared(mut self, shared: bool) -> Self {
        self.shared = shared;
        self
    }

    /// Whether several hosts write this store.
    pub fn is_shared(&self) -> bool {
        self.shared
    }

    /// The default store: `<orca state dir>/backups` (`~/.orca/backups`).
    pub fn default_store() -> Result<Self> {
        let root = contract::config::state_dir()
            .context("resolve orca state dir for default backup store")?
            .join("backups");
        Ok(Self::new(root))
    }

    /// The store's root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Take the exclusive stage lock, waiting up to [`STAGE_LOCK_TIMEOUT`].
    /// Hold it for the whole of any mutation of the tree: a target plugin
    /// reconciling the same root with its remote takes it too.
    pub fn lock(&self) -> Result<StageLock> {
        self.lock_within(STAGE_LOCK_TIMEOUT)
    }

    /// [`lock`](Self::lock) off the async runtime's worker threads.
    pub async fn lock_async(&self) -> Result<StageLock> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.lock())
            .await
            .map_err(|e| anyhow!("stage lock task panicked: {e}"))?
    }

    /// The stage lock for a read such as a restore. A missing root is not
    /// created, and a store that cannot be locked (read-only, no permission, no
    /// lock support) is read unlocked: `None` in both cases.
    pub fn lock_for_read(&self) -> Result<Option<StageLock>> {
        self.read_lock_within(STAGE_LOCK_TIMEOUT)
    }

    /// [`lock_for_read`](Self::lock_for_read) off the async worker threads.
    pub async fn lock_for_read_async(&self) -> Result<Option<StageLock>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.lock_for_read())
            .await
            .map_err(|e| anyhow!("stage lock task panicked: {e}"))?
    }

    fn lock_within(&self, timeout: Duration) -> Result<StageLock> {
        self.ensure_root()?;
        let path = self.root.join(STAGE_LOCK_FILE);
        acquire(&path, timeout).map_err(|f| lock_error(f, &path, timeout))
    }

    fn read_lock_within(&self, timeout: Duration) -> Result<Option<StageLock>> {
        if !self.root.is_dir() {
            return Ok(None);
        }
        let path = self.root.join(STAGE_LOCK_FILE);
        match acquire(&path, timeout) {
            Ok(lock) => Ok(Some(lock)),
            Err(LockFailure::Io(e)) if lock_unavailable(&e) => {
                tracing::warn!(
                    "[backup] cannot lock {} ({e}); reading unlocked",
                    path.display()
                );
                Ok(None)
            }
            Err(f) => Err(lock_error(f, &path, timeout)),
        }
    }

    /// Create the root itself, never its parents: a missing parent is usually
    /// an unmounted share, and creating it would put backups on the local disk
    /// beneath the mountpoint.
    fn ensure_root(&self) -> Result<()> {
        match fs::create_dir(&self.root) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
                "backup store root {} has no parent directory; is its mount up?",
                self.root.display()
            ),
            Err(e) => {
                Err(e).with_context(|| format!("create backup store root {}", self.root.display()))
            }
        }
    }

    /// The directory a backup's slots live under: the target root joined with the
    /// provider-declared `collection` layout segments (e.g. `hosts/thor`).
    /// Each segment is sanitized so a provider can't escape the root, and a
    /// segment that would name store bookkeeping or a payload is refused.
    fn collection_dir(&self, collection: &[String]) -> Result<PathBuf> {
        let mut dir = self.root.clone();
        for seg in collection {
            let seg = sanitize_segment(seg);
            if seg.starts_with(RESERVED_PREFIX) || seg == PAYLOAD {
                bail!("layout segment `{seg}` is reserved by the backup store");
            }
            dir.push(seg);
        }
        Ok(dir)
    }

    /// Allocate a fresh, empty slot for a new backup written under `collection`
    /// (the provider's labeled layout, e.g. `["hosts","thor"]`). `kind`
    /// and `instance` are recorded in the manifest as the backup's IDENTITY —
    /// independent of where it physically lands, so listing/selection filter by
    /// identity, not directory names.
    ///
    /// Creates `<root>/<collection…>/<id>/payload/`; the provider writes its files
    /// under [`BackupSlot::payload_dir`], then calls [`BackupSlot::commit`] (or
    /// [`BackupSlot::abort`] on failure). The `id` is the current UTC compact
    /// stamp (plus this host's id tag on a shared store), disambiguated with a
    /// `-N` suffix if that slot already exists so ids stay unique and sortable.
    pub fn new_slot(
        &self,
        collection: &[String],
        kind: &str,
        instance: &str,
    ) -> Result<BackupSlot> {
        let now = utils::time::now();
        let created_ms = now.unix_millis();
        let writer = local_writer();
        let base = if self.shared {
            format!("{}-{}", now.compact(), writer.id_tag())
        } else {
            now.compact()
        };
        let coll_dir = self.collection_dir(collection)?;
        self.ensure_root()?;

        // Disambiguate collisions within the same second.
        let mut id = base.clone();
        let mut n = 1u32;
        while coll_dir.join(&id).exists() {
            id = format!("{base}-{n}");
            n += 1;
        }

        let dir = coll_dir.join(&id);
        let payload = dir.join(PAYLOAD);
        fs::create_dir_all(&payload)
            .with_context(|| format!("create backup slot {}", payload.display()))?;

        Ok(BackupSlot {
            id,
            domain: kind.to_string(),
            instance: instance.to_string(),
            dir,
            payload,
            created_ms,
            writer,
            shared: self.shared,
        })
    }

    /// List backups, newest first. `domain` (kind) / `instance` match against the
    /// manifest identity, so a backup filed under any layout
    /// (`hosts/thor`) is found by `list(Some("host"), Some("thor"))`.
    /// `None` matches any value on that axis. In-progress slots (no manifest) and
    /// invalid manifests are skipped; a missing tree lists as empty.
    pub fn list(&self, domain: Option<&str>, instance: Option<&str>) -> Result<Vec<BackupRecord>> {
        Ok(self
            .located(domain, instance)?
            .into_iter()
            .map(|l| l.rec)
            .collect())
    }

    /// Matching complete backups with their slot dirs, newest first.
    fn located(&self, domain: Option<&str>, instance: Option<&str>) -> Result<Vec<Located>> {
        Ok(matching(self.walk()?.located, domain, instance))
    }

    /// Every backup of `kind`, indexed by instance, from one walk of the tree.
    pub fn index(&self, kind: &str) -> Result<KindIndex> {
        let walk = self.walk()?;
        let mut by_instance: BTreeMap<String, Vec<BackupRecord>> = BTreeMap::new();
        for l in matching(walk.located, Some(kind), None) {
            by_instance
                .entry(l.rec.instance.clone())
                .or_default()
                .push(l.rec);
        }
        Ok(KindIndex {
            kind: kind.to_string(),
            by_instance,
            skipped: walk.skipped,
        })
    }

    /// Every complete backup in the store, in arbitrary order, walking the whole
    /// tree for `manifest.json` files so any provider layout is matched. A dir
    /// holding a manifest is a slot and is not descended further. An unreadable
    /// root is an error; any other unreadable entry or invalid manifest is
    /// skipped with a warning and reported in [`Walk::skipped`].
    fn walk(&self) -> Result<Walk> {
        let mut out = Walk {
            located: Vec::new(),
            skipped: Vec::new(),
        };
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let rd = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) if dir == self.root => {
                    return Err(anyhow!("read dir {}: {e}", dir.display()));
                }
                Err(e) => {
                    tracing::warn!("[backup] skipping unreadable {}: {e}", dir.display());
                    out.skipped.push(Skipped {
                        path: dir.clone(),
                        identity: None,
                        error: e.to_string(),
                    });
                    continue;
                }
            };
            let mut subdirs = Vec::new();
            let mut manifest = None;
            for entry in rd {
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) => {
                        tracing::warn!("[backup] skipping entry in {}: {e}", dir.display());
                        out.skipped.push(Skipped {
                            path: dir.clone(),
                            identity: None,
                            error: e.to_string(),
                        });
                        continue;
                    }
                };
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(RESERVED_PREFIX) {
                    continue;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                // DirEntry::file_type does not follow symlinks, so a link can
                // never lead the walk (or a prune) outside the root.
                if ft.is_dir() {
                    if name != PAYLOAD {
                        subdirs.push(entry.path());
                    }
                } else if ft.is_file() && name == MANIFEST {
                    manifest = Some(entry.path());
                }
            }
            match manifest {
                Some(path) if dir != self.root => match load_manifest(&path, self.shared) {
                    Ok(l) => out.located.push(l),
                    Err((identity, e)) => {
                        tracing::warn!("[backup] skipping {}: {e:#}", path.display());
                        out.skipped.push(Skipped {
                            path,
                            identity,
                            error: format!("{e:#}"),
                        });
                    }
                },
                // A manifest at the root would make the root itself a slot.
                Some(path) => {
                    tracing::warn!(
                        "[backup] ignoring manifest at store root {}",
                        path.display()
                    );
                    stack.extend(subdirs);
                }
                None => stack.extend(subdirs),
            }
        }
        Ok(out)
    }

    /// Resolve a selector to a concrete record for `(domain, instance)`.
    /// Refuses when a manifest the walk skipped could be the selected backup.
    pub fn resolve(
        &self,
        domain: &str,
        instance: &str,
        sel: &BackupSelector,
    ) -> Result<BackupRecord> {
        let walk = self.walk()?;
        let mut records = matching(walk.located, Some(domain), Some(instance))
            .into_iter()
            .map(|l| l.rec);
        match sel {
            BackupSelector::Latest => {
                refuse_hidden(&walk.skipped, domain, Some(instance))?;
                records
                    .next()
                    .ok_or_else(|| anyhow!("no backups exist for {domain}/{instance}"))
            }
            BackupSelector::Id(id) => match records.find(|r| &r.id == id) {
                Some(r) => Ok(r),
                None => {
                    refuse_hidden(&walk.skipped, domain, Some(instance))?;
                    Err(anyhow!("no backup `{id}` for {domain}/{instance}"))
                }
            },
        }
    }

    /// Delete the backup identified by `rec` (its whole slot dir). The slot is
    /// re-located in this store by identity; `rec.path` is never trusted.
    pub fn remove(&self, rec: &BackupRecord) -> Result<()> {
        let found = self
            .located(Some(&rec.kind), Some(&rec.instance))?
            .into_iter()
            .find(|l| l.rec.id == rec.id && l.rec.writer == rec.writer);
        match found {
            Some(l) => remove_slot(&l.slot, &l.rec.id),
            None => Ok(()),
        }
    }

    /// Remove what interrupted store operations left behind: `.orca-removing-*`
    /// dirs from a prune whose delete failed, and in-progress slots (a payload
    /// with no manifest, perhaps a manifest temp file) untouched for a day.
    /// Hold the stage lock while calling it. Returns how many were removed.
    pub fn sweep(&self) -> Result<usize> {
        let mut removed = 0;
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let rd = match fs::read_dir(&dir) {
                Ok(rd) => rd,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    tracing::warn!("[backup] sweep: cannot read {}: {e}", dir.display());
                    continue;
                }
            };
            let mut subdirs = Vec::new();
            let (mut has_manifest, mut has_payload) = (false, false);
            for entry in rd.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_dir() && name.starts_with(REMOVING_PREFIX) {
                    match fs::remove_dir_all(entry.path()) {
                        Ok(()) => removed += 1,
                        Err(e) => {
                            tracing::warn!("[backup] sweep: remove {}: {e}", entry.path().display())
                        }
                    }
                } else if name.starts_with(RESERVED_PREFIX) {
                    continue;
                } else if ft.is_dir() && name == PAYLOAD {
                    has_payload = true;
                } else if ft.is_dir() {
                    subdirs.push(entry.path());
                } else if ft.is_file() && name == MANIFEST {
                    has_manifest = true;
                }
            }
            if dir == self.root || has_manifest {
                if dir == self.root {
                    stack.extend(subdirs);
                }
                continue;
            }
            if has_payload && subdirs.is_empty() {
                if is_older_than(&dir, ABANDONED_SLOT_AGE) {
                    let id = dir
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    match remove_slot(&dir, &id) {
                        Ok(()) => removed += 1,
                        Err(e) => tracing::warn!("[backup] sweep: {e:#}"),
                    }
                }
                continue;
            }
            stack.extend(subdirs);
        }
        Ok(removed)
    }

    /// Can this store actually delete from `dir`?
    ///
    /// The real fault was an identity mismatch — PBS running as `uid=34(backup)`
    /// against files owned `99:100` on the NAS — which surfaced only as a
    /// per-snapshot failure at prune time, long after the datastore was
    /// configured and trusted. Probing is a create-then-rename-then-delete in
    /// the directory itself, because that is exactly the permission a prune
    /// needs and the only way to know is to try it.
    ///
    /// `Ok(())` means a prune here can succeed; the error names the directory
    /// and the reason, suitable to fail a configure with.
    pub fn check_prunable(dir: &Path) -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        let probe = dir.join(".orca-prune-probe");
        let staged = dir.join(".orca-prune-probe-staged");
        drop(fs::remove_dir_all(&probe));
        drop(fs::remove_dir_all(&staged));
        fs::create_dir(&probe).with_context(|| {
            format!(
                "cannot create in {} — a prune here will fail",
                dir.display()
            )
        })?;
        let renamed = fs::rename(&probe, &staged);
        let target = if renamed.is_ok() { &staged } else { &probe };
        let removed = fs::remove_dir_all(target);
        renamed.with_context(|| {
            format!(
                "cannot rename within {} — a prune here will fail",
                dir.display()
            )
        })?;
        removed.with_context(|| {
            format!(
                "cannot delete in {} — a prune here will fail",
                dir.display()
            )
        })
    }

    /// Apply `retention` to `(domain, instance)`, deleting the backups that fall
    /// outside the policy. Returns intent AND outcome — see [`PruneReport`].
    ///
    /// The full PBS/vzdump `prune-backups` model: every set axis independently
    /// selects survivors, and a backup kept by ANY axis survives (union) —
    /// `keep_last` keeps the N newest overall; each calendar axis
    /// (`keep_hourly`/`daily`/`weekly`/`monthly`/`yearly`) keeps the newest one
    /// backup in each of its most-recent N periods. An unbounded policy (no axis
    /// set) prunes nothing.
    ///
    /// On a shared store the policy covers every writer's backups of the
    /// instance, so the pool has one policy: the strictest any writer applies.
    pub fn prune(
        &self,
        domain: &str,
        instance: &str,
        retention: &Retention,
    ) -> Result<PruneReport> {
        if retention.is_unbounded() {
            return Ok(PruneReport::default());
        }
        let located = self.located(Some(domain), Some(instance))?; // newest first
        let records: Vec<&BackupRecord> = located.iter().map(|l| &l.rec).collect();
        let keep = retained(&records, retention);

        let mut report = PruneReport::default();
        for (i, l) in located.iter().enumerate() {
            if keep.contains(&i) {
                continue;
            }
            report.selected += 1;
            // Preflight once, on the first selection: an identity that cannot
            // unlink here fails every backup for one reason, and saying it once
            // in the store's own terms beats N identical per-snapshot errors.
            if let Some(parent) = l.slot.parent()
                && report.removed.is_empty()
                && report.failures.is_empty()
                && let Err(e) = Self::check_prunable(parent)
            {
                report.failures.push(PruneFailure {
                    id: l.rec.id.clone(),
                    path: l.rec.path.clone(),
                    error: format!("{e:#}"),
                });
                continue;
            }
            // Attempt every selected record, so one slot that cannot be
            // removed does not hide how many others could be.
            match remove_slot(&l.slot, &l.rec.id) {
                Ok(()) => report.removed.push(l.rec.clone()),
                Err(e) => report.failures.push(PruneFailure {
                    id: l.rec.id.clone(),
                    path: l.rec.path.clone(),
                    error: format!("{e:#}"),
                }),
            }
        }
        Ok(report)
    }
}

/// `located` narrowed to a kind/instance, newest first.
fn matching(
    mut located: Vec<Located>,
    domain: Option<&str>,
    instance: Option<&str>,
) -> Vec<Located> {
    located.retain(|l| {
        domain.is_none_or(|k| l.rec.kind == k) && instance.is_none_or(|i| l.rec.instance == i)
    });
    // Ids order by their writer's clock. Across writers on a shared pool that
    // is only as good as the clocks agree, so sync tracks the last foreign id
    // it saw instead of trusting this order alone.
    located.sort_by(|a, b| b.rec.id.cmp(&a.rec.id));
    located
}

/// Err when any of `skipped` could be a backup of `kind`/`instance`.
fn refuse_hidden(skipped: &[Skipped], kind: &str, instance: Option<&str>) -> Result<()> {
    let hidden: Vec<String> = skipped
        .iter()
        .filter(|s| s.may_hide(kind, instance))
        .map(|s| format!("{}: {}", s.path.display(), s.error))
        .collect();
    if hidden.is_empty() {
        return Ok(());
    }
    bail!(
        "{} unreadable backup manifest(s) could be {kind}/{}; refusing to choose \
         without them: {}",
        hidden.len(),
        instance.unwrap_or("*"),
        hidden.join("; ")
    )
}

fn acquire(path: &Path, timeout: Duration) -> Result<StageLock, LockFailure> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(LockFailure::Io)?;
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(StageLock { _file: file }),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(LOCK_POLL);
            }
            Err(fs::TryLockError::WouldBlock) => return Err(LockFailure::TimedOut),
            Err(fs::TryLockError::Error(e)) => return Err(LockFailure::Io(e)),
        }
    }
}

fn lock_error(f: LockFailure, path: &Path, timeout: Duration) -> anyhow::Error {
    match f {
        LockFailure::TimedOut => anyhow!(
            "timed out after {}s waiting for stage lock {}",
            timeout.as_secs(),
            path.display()
        ),
        LockFailure::Io(e) => anyhow!("lock {}: {e}", path.display()),
    }
}

/// A lock failure that means this store cannot be locked at all, as opposed to
/// someone else holding it.
fn lock_unavailable(e: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        e.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem | ErrorKind::Unsupported
    ) || e.raw_os_error() == Some(libc::ENOLCK)
}

fn is_older_than(dir: &Path, age: Duration) -> bool {
    let newest = [dir.to_path_buf(), dir.join(PAYLOAD)]
        .iter()
        .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .max();
    newest
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|d| d >= age)
}

/// Remove one slot dir: rename it out of the store, then delete it.
///
/// `remove_dir_all` deletes top-down, so where the parent dir refuses the final
/// unlink it would destroy the manifest and payload and only then fail, leaving
/// a lost backup reported as not removed. The rename needs the same parent-dir
/// permission, so a store that cannot be pruned fails here untouched. A delete
/// that fails after the rename leaves a `.orca-removing-*` dir for
/// [`BackupStore::sweep`].
fn remove_slot(dir: &Path, id: &str) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let staged = dir.with_file_name(format!("{REMOVING_PREFIX}{id}"));
    fs::rename(dir, &staged)
        .with_context(|| format!("stage backup {} for removal", dir.display()))?;
    fs::remove_dir_all(&staged)
        .with_context(|| format!("remove staged backup {}", staged.display()))?;
    Ok(())
}

/// The writer identity stamped on every backup this host commits.
pub(crate) fn local_writer() -> BackupWriter {
    BackupWriter::new(
        crate::host_identity::hostname(),
        crate::host_identity::try_machine_id().unwrap_or_default(),
    )
}

/// A slot id must be one plain path component that cannot name a reserved or
/// traversal entry.
fn validate_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 255 {
        bail!("invalid backup id length");
    }
    if id.starts_with('.') || id.chars().any(|c| std::path::is_separator(c) || c == '\0') {
        bail!("invalid backup id `{id}`");
    }
    Ok(())
}

/// A manifest's `kind`/`instance` reach providers (a restore target, a layout
/// segment), so one from another host must be a plain, printable name.
fn validate_name(field: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 255 {
        bail!("invalid backup {field} length");
    }
    if value.starts_with('.')
        || value
            .chars()
            .any(|c| std::path::is_separator(c) || c.is_control())
    {
        bail!("invalid backup {field} `{}`", value.escape_debug());
    }
    Ok(())
}

/// Make one layout segment safe as a single path component: strip path
/// separators and `.`/`..` traversal so a provider-declared layout can never
/// escape the store root. Empty/degenerate segments collapse to `_`.
fn sanitize_segment(seg: &str) -> String {
    let cleaned: String = seg
        .trim()
        .chars()
        .map(|c| if std::path::is_separator(c) { '_' } else { c })
        .collect();
    match cleaned.as_str() {
        "" | "." | ".." => "_".to_string(),
        _ => cleaned,
    }
}

/// A reserved, in-progress backup slot. The provider fills [`payload_dir`] then
/// [`commit`]s (or [`abort`]s). Dropping without either leaves an incomplete
/// (manifest-less) slot that `list`/`resolve` ignore.
///
/// [`payload_dir`]: BackupSlot::payload_dir
/// [`commit`]: BackupSlot::commit
/// [`abort`]: BackupSlot::abort
#[derive(Debug)]
pub struct BackupSlot {
    pub id: String,
    pub domain: String,
    pub instance: String,
    dir: PathBuf,
    payload: PathBuf,
    created_ms: i64,
    writer: BackupWriter,
    shared: bool,
}

impl BackupSlot {
    /// The directory the provider writes payload files into.
    pub fn payload_dir(&self) -> &Path {
        &self.payload
    }

    /// Finalize: measure the payload, atomically write `manifest.json`, and
    /// return the record. `checksum`/`note` are provider-supplied metadata.
    pub fn commit(self, checksum: Option<String>, note: Option<String>) -> Result<BackupRecord> {
        let (size_bytes, file_count) = dir_size(&self.payload)?;
        let absolute = self.payload.to_string_lossy().into_owned();
        let mut rec = BackupRecord {
            system: String::new(),
            id: self.id,
            kind: self.domain,
            instance: self.instance,
            created_ms: self.created_ms,
            // A pool's absolute path differs per host, so it stores the
            // relative one; other stores keep the absolute path older readers
            // use.
            path: if self.shared {
                PAYLOAD.to_string()
            } else {
                absolute.clone()
            },
            size_bytes,
            file_count,
            checksum,
            note,
            writer: Some(self.writer),
        };
        let json = serde_json::to_string_pretty(&rec).context("serialize backup manifest")?;
        write_atomic(&self.dir, &json)?;
        rec.path = absolute;
        Ok(rec)
    }

    /// Discard the slot (e.g. the provider's snapshot failed): remove its dir so
    /// no half-written backup lingers.
    pub fn abort(self) -> Result<()> {
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir)
                .with_context(|| format!("abort backup slot {}", self.dir.display()))?;
        }
        Ok(())
    }
}

/// Write `<dir>/manifest.json` so a reader (or a concurrent reconcile) sees
/// either no manifest or the whole one: temp file, fsync, rename, fsync dir.
fn write_atomic(dir: &Path, json: &str) -> Result<()> {
    let tmp = dir.join(MANIFEST_TMP);
    let manifest = dir.join(MANIFEST);
    let mut f =
        fs::File::create(&tmp).with_context(|| format!("create manifest {}", tmp.display()))?;
    f.write_all(json.as_bytes())
        .and_then(|()| f.sync_all())
        .with_context(|| format!("write manifest {}", tmp.display()))?;
    drop(f);
    fs::rename(&tmp, &manifest)
        .with_context(|| format!("commit manifest {}", manifest.display()))?;
    // Network filesystems may refuse a directory fsync; the rename is already
    // visible, this only hardens it against a local crash.
    if let Ok(d) = fs::File::open(dir) {
        drop(d.sync_all());
    }
    Ok(())
}

/// The record indices `retention` keeps, given `records` newest-first. The
/// count and calendar axes union — a record kept by ANY of them survives — and
/// `max_total_bytes` then caps the result, trimming oldest until it fits. When
/// the size cap is the only bound, it keeps the newest backups that fit.
fn retained(records: &[&BackupRecord], retention: &Retention) -> HashSet<usize> {
    let has_count_axis = retention.keep_last.is_some()
        || retention.keep_hourly.is_some()
        || retention.keep_daily.is_some()
        || retention.keep_weekly.is_some()
        || retention.keep_monthly.is_some()
        || retention.keep_yearly.is_some();

    let mut keep = HashSet::new();
    if has_count_axis {
        // keep_last: the N newest overall, regardless of period.
        if let Some(n) = retention.keep_last {
            keep.extend(0..records.len().min(n as usize));
        }
        // Calendar axes: the newest backup in each of the N most-recent periods.
        keep_per_bucket(
            records,
            retention.keep_hourly,
            Timestamp::hour_bucket,
            &mut keep,
        );
        keep_per_bucket(records, retention.keep_daily, Timestamp::date, &mut keep);
        keep_per_bucket(
            records,
            retention.keep_weekly,
            Timestamp::iso_week_bucket,
            &mut keep,
        );
        keep_per_bucket(
            records,
            retention.keep_monthly,
            Timestamp::month_bucket,
            &mut keep,
        );
        keep_per_bucket(
            records,
            retention.keep_yearly,
            Timestamp::year_bucket,
            &mut keep,
        );
    } else {
        // Size cap alone: every backup is a candidate; the cap below trims it.
        keep.extend(0..records.len());
    }

    // Size cap: walk the kept records newest-first and drop the oldest that push
    // the total past the budget. The newest kept backup always survives.
    if let Some(cap) = retention.max_total_bytes {
        let mut total: u64 = 0;
        let mut first = true;
        for (i, rec) in records.iter().enumerate() {
            if !keep.contains(&i) {
                continue;
            }
            let next = total.saturating_add(rec.size_bytes);
            if first || next <= cap {
                total = next;
                first = false;
            } else {
                keep.remove(&i);
            }
        }
    }
    keep
}

/// For one calendar axis: keep the newest record in each of the `n` most-recent
/// distinct periods (period key from `bucket`). `records` MUST be newest-first,
/// so the first record seen for a period is that period's newest.
fn keep_per_bucket(
    records: &[&BackupRecord],
    n: Option<u32>,
    bucket: impl Fn(&Timestamp) -> String,
    keep: &mut HashSet<usize>,
) {
    let Some(n) = n else { return };
    if n == 0 {
        return;
    }
    let mut periods: Vec<String> = Vec::new(); // distinct periods, newest-first
    for (i, rec) in records.iter().enumerate() {
        let Some(ts) = Timestamp::from_unix_millis(rec.created_ms) else {
            continue;
        };
        let key = bucket(&ts);
        if periods.contains(&key) {
            continue; // an older backup in a period we already kept the newest of
        }
        if periods.len() >= n as usize {
            break; // the N most-recent periods are full; everything else is older
        }
        periods.push(key);
        keep.insert(i);
    }
}

/// Load a manifest found at `path`. The slot is the manifest's dir and the
/// payload dir is derived from it; the record's own `path` is discarded. On a
/// `shared` store a manifest without a writer gets the one its id names. An
/// error carries the `(kind, instance)` the manifest claimed, when it parsed.
fn load_manifest(
    path: &Path,
    shared: bool,
) -> Result<Located, (Option<(String, String)>, anyhow::Error)> {
    let slot = path
        .parent()
        .ok_or_else(|| (None, anyhow!("manifest has no parent dir")))?
        .to_path_buf();
    let len = fs::metadata(path)
        .map_err(|e| (None, anyhow!("stat manifest: {e}")))?
        .len();
    if len > MAX_MANIFEST_BYTES {
        return Err((
            None,
            anyhow!("manifest is {len} bytes, over the {MAX_MANIFEST_BYTES}-byte cap"),
        ));
    }
    let raw = fs::read_to_string(path).map_err(|e| (None, anyhow!("read manifest: {e}")))?;
    let mut rec: BackupRecord =
        serde_json::from_str(&raw).map_err(|e| (None, anyhow!("parse manifest: {e}")))?;
    let identity = Some((rec.kind.clone(), rec.instance.clone()));
    let check = || -> Result<()> {
        let slot_name = slot
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow!("slot dir name is not UTF-8"))?;
        validate_id(&rec.id)?;
        validate_name("kind", &rec.kind)?;
        validate_name("instance", &rec.instance)?;
        if rec.id != slot_name {
            bail!(
                "manifest id `{}` does not match its slot `{slot_name}`",
                rec.id
            );
        }
        let payload = fs::symlink_metadata(slot.join(PAYLOAD))
            .with_context(|| format!("slot `{slot_name}` has no payload"))?;
        if !payload.is_dir() {
            bail!("slot `{slot_name}` payload is not a directory");
        }
        Ok(())
    };
    check().map_err(|e| (identity, e))?;
    rec.path = slot.join(PAYLOAD).to_string_lossy().into_owned();
    if shared && rec.writer.is_none() {
        rec.writer = BackupWriter::from_slot_id(&rec.id);
    }
    Ok(Located { rec, slot })
}

/// Total byte size and file count under `dir`, walked recursively. Symlinks are
/// counted by their own metadata (not followed) so a link can't inflate or loop.
fn dir_size(dir: &Path) -> Result<(u64, u64)> {
    let mut bytes = 0u64;
    let mut count = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).with_context(|| format!("walk {}", d.display()))? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_dir() {
                stack.push(entry.path());
            } else {
                bytes += entry.metadata()?.len();
                count += 1;
            }
        }
    }
    Ok((bytes, count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn store() -> (tempfile::TempDir, BackupStore) {
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("backups"));
        (tmp, store)
    }

    /// The default `[kind, instance]` collection layout used by most tests.
    fn coll(domain: &str, instance: &str) -> Vec<String> {
        vec![domain.to_string(), instance.to_string()]
    }

    /// Write one backup with `body` as the payload's `data.txt`, return its record.
    fn write_backup(store: &BackupStore, domain: &str, instance: &str, body: &str) -> BackupRecord {
        let slot = store
            .new_slot(&coll(domain, instance), domain, instance)
            .unwrap();
        fs::write(slot.payload_dir().join("data.txt"), body).unwrap();
        slot.commit(None, Some("test".into())).unwrap()
    }

    #[test]
    fn list_is_layout_agnostic_filtering_by_manifest_identity() {
        // File a backup under a rich taxonomy layout, but with identity
        // (kind=host, instance=thor) that differs from the directory names.
        let (_tmp, store) = store();
        let layout = vec![
            "hosts".to_string(),
            "labeled".to_string(),
            "thor".to_string(),
        ];
        let slot = store.new_slot(&layout, "host", "thor").unwrap();
        fs::write(slot.payload_dir().join("d.txt"), "x").unwrap();
        let rec = slot.commit(None, None).unwrap();

        // Physically filed under the layout…
        assert!(
            store
                .root()
                .join("hosts/labeled/thor")
                .join(&rec.id)
                .join(MANIFEST)
                .exists()
        );
        // …yet found by IDENTITY, not directory names.
        let by_identity = store.list(Some("host"), Some("thor")).unwrap();
        assert_eq!(by_identity.len(), 1);
        assert_eq!(by_identity[0].id, rec.id);
        // A directory-name segment is not an identity: listing by it finds nothing.
        assert!(
            store
                .list(Some("host"), Some("labeled"))
                .unwrap()
                .is_empty()
        );

        // resolve + prune also work off identity/record path.
        assert_eq!(
            store
                .resolve("host", "thor", &BackupSelector::Latest)
                .unwrap()
                .id,
            rec.id
        );
        let removed = store
            .prune("host", "thor", &Retention::keep_last(0))
            .unwrap();
        assert_eq!(removed.removed.len(), 1);
        assert!(removed.is_complete(), "every selected backup was removed");
        assert!(store.list(Some("host"), Some("thor")).unwrap().is_empty());
    }

    /// Write a raw manifest file into `<root>/<rel>/manifest.json`.
    fn plant(store: &BackupStore, rel: &str, json: &str) -> PathBuf {
        let dir = store.root().join(rel);
        fs::create_dir_all(dir.join(PAYLOAD)).unwrap();
        fs::write(dir.join(MANIFEST), json).unwrap();
        dir
    }

    fn manifest_json(id: &str, path: &str) -> String {
        format!(
            r#"{{"id":"{id}","kind":"host","instance":"default","createdMs":1,"path":"{path}"}}"#
        )
    }

    #[test]
    fn a_manifest_path_is_never_trusted_for_prune() {
        let (tmp, store) = store();
        let victim = tmp.path().join("victim");
        fs::create_dir_all(&victim).unwrap();
        fs::write(victim.join("precious"), "x").unwrap();
        let slot = plant(
            &store,
            "host/default/20260101-000000",
            &manifest_json("20260101-000000", &victim.join("payload").to_string_lossy()),
        );

        let listed = store.list(Some("host"), Some("default")).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            Path::new(&listed[0].path),
            slot.join(PAYLOAD),
            "path is derived from where the manifest was found"
        );

        let report = store
            .prune("host", "default", &Retention::keep_last(0))
            .unwrap();
        assert!(report.is_complete());
        assert!(!slot.exists(), "the slot that held the manifest is removed");
        assert!(
            victim.join("precious").exists(),
            "the claimed path is untouched"
        );

        // `remove` likewise re-locates by identity instead of using rec.path.
        let slot = plant(
            &store,
            "host/default/20260102-000000",
            &manifest_json("20260102-000000", "/"),
        );
        let mut rec = store.list(Some("host"), Some("default")).unwrap().remove(0);
        rec.path = victim.join("payload").to_string_lossy().into_owned();
        store.remove(&rec).unwrap();
        assert!(!slot.exists());
        assert!(victim.join("precious").exists());
    }

    #[test]
    fn invalid_manifests_are_skipped_without_failing_the_listing() {
        let (_tmp, store) = store();
        let good = write_backup(&store, "host", "default", "ok");
        // id does not match its slot dir.
        plant(
            &store,
            "host/default/20260101-000000",
            &manifest_json("20260101-000001", ""),
        );
        // id with a separator / traversal.
        plant(&store, "host/default/x", &manifest_json("../x", ""));
        // unparsable.
        plant(&store, "host/default/20260103-000000", "{not json");
        // manifest at the root would make the root a slot.
        fs::write(store.root().join(MANIFEST), manifest_json("backups", "")).unwrap();

        let listed = store.list(None, None).unwrap();
        assert_eq!(listed.len(), 1, "only the valid backup lists: {listed:?}");
        assert_eq!(listed[0].id, good.id);
        let report = store
            .prune("host", "default", &Retention::keep_last(0))
            .unwrap();
        assert_eq!(report.removed.len(), 1);
        assert!(
            store.root().exists(),
            "a root manifest never makes the root prunable"
        );
    }

    #[test]
    fn reserved_entries_are_never_walked() {
        let (_tmp, store) = store();
        for reserved in [
            ".orca-incoming",
            ".orca-trash",
            ".orca-removing-20260101-000000",
        ] {
            plant(
                &store,
                &format!("{reserved}/host/default/20260101-000000"),
                &manifest_json("20260101-000000", ""),
            );
        }
        fs::write(store.root().join(".orca-smb-stage"), "").unwrap();
        let _lock = store.lock().unwrap();
        assert!(store.list(None, None).unwrap().is_empty());
    }

    fn on_disk(store: &BackupStore, rec: &BackupRecord) -> BackupRecord {
        let dir = store
            .root()
            .join(&rec.kind)
            .join(&rec.instance)
            .join(&rec.id);
        assert!(
            !dir.join(MANIFEST_TMP).exists(),
            "no temp file is left behind"
        );
        serde_json::from_str(&fs::read_to_string(dir.join(MANIFEST)).unwrap()).unwrap()
    }

    #[test]
    fn commit_is_atomic_and_stamps_the_writer() {
        let (_tmp, store) = store();
        let rec = write_backup(&store, "host", "default", "x");
        let stored = on_disk(&store, &rec);
        assert_eq!(
            stored.path, rec.path,
            "a non-shared manifest keeps the absolute path older readers use"
        );
        let writer = rec.writer.expect("writer stamped");
        assert_eq!(writer.host, crate::host_identity::hostname());
        assert_eq!(stored.writer, Some(writer));
        assert!(Path::new(&rec.path).is_absolute());

        let (_tmp, pool) = self::store();
        let pool = pool.shared(true);
        let rec = write_backup(&pool, "game-saves", "elden", "x");
        assert_eq!(
            on_disk(&pool, &rec).path,
            PAYLOAD,
            "a pool stores it relative"
        );
        assert!(Path::new(&rec.path).is_absolute());
    }

    #[test]
    fn shared_ids_carry_the_writer_tag_and_sort_chronologically() {
        let (_tmp, store) = store();
        let store = store.shared(true);
        let rec = write_backup(&store, "game-saves", "elden", "x");
        let tag = local_writer().id_tag();
        assert!(
            rec.id.ends_with(&format!("-{tag}")),
            "id {} carries {tag}",
            rec.id
        );
        assert!(
            BackupWriter::from_slot_id(&rec.id)
                .unwrap()
                .same_host(&local_writer()),
            "the tag parses back to this writer"
        );
        assert_eq!(rec.date().len(), 10, "the date still derives from the id");

        let mut ids = vec![
            "20260101-000000-zeta".to_string(),
            "20260102-000000-alpha".to_string(),
            "20260101-120000".to_string(),
        ];
        ids.sort();
        assert_eq!(
            ids,
            [
                "20260101-000000-zeta",
                "20260101-120000",
                "20260102-000000-alpha"
            ],
            "the stamp prefix orders writers chronologically"
        );
        assert!(validate_id(&rec.id).is_ok());
    }

    #[test]
    fn a_shared_manifest_without_a_writer_gets_the_one_its_id_names() {
        let (_tmp, store) = store();
        let json = |id: &str| {
            format!(r#"{{"id":"{id}","kind":"game-saves","instance":"elden","createdMs":1}}"#)
        };
        plant(
            &store,
            "game-saves/elden/20260101-000000-4f2a9c1d",
            &json("20260101-000000-4f2a9c1d"),
        );
        let plain = store.list(None, None).unwrap();
        assert!(
            plain[0].writer.is_none(),
            "a non-shared store infers nothing"
        );

        let pool = store.clone().shared(true);
        let listed = pool.list(None, None).unwrap();
        let w = listed[0].writer.as_ref().expect("writer inferred");
        assert!(w.same_host(&BackupWriter::new("bragi", "4f2a9c1d-0000")));
        assert!(!w.same_host(&BackupWriter::new("hemlock", "0000")));
    }

    #[test]
    fn foreign_manifests_with_unsafe_names_or_payloads_are_skipped() {
        let (_tmp, store) = store();
        let named = |id: &str, instance: &str| {
            format!(r#"{{"id":"{id}","kind":"host","instance":"{instance}","createdMs":1}}"#)
        };
        plant(
            &store,
            "a/20260101-000001",
            &named("20260101-000001", "../etc"),
        );
        plant(
            &store,
            "a/20260101-000002",
            &named("20260101-000002", ".hidden"),
        );
        plant(
            &store,
            "a/20260101-000003",
            &named("20260101-000003", "ok\\u0007"),
        );
        plant(&store, "a/20260101-000004", &named("20260101-000004", ""));

        // A payload that is a symlink, not a directory.
        let slot = store.root().join("a/20260101-000005");
        fs::create_dir_all(&slot).unwrap();
        fs::write(slot.join(MANIFEST), named("20260101-000005", "ok")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/", slot.join(PAYLOAD)).unwrap();

        // An oversized manifest.
        let big = store.root().join("a/20260101-000006");
        fs::create_dir_all(big.join(PAYLOAD)).unwrap();
        let mut body = named("20260101-000006", "ok");
        body.insert_str(
            1,
            &format!(r#""pad":"{}","#, "x".repeat(MAX_MANIFEST_BYTES as usize)),
        );
        fs::write(big.join(MANIFEST), body).unwrap();

        plant(&store, "a/20260101-000007", &named("20260101-000007", "ok"));
        let listed = store.list(None, None).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].id, "20260101-000007");
    }

    #[test]
    fn selection_refuses_when_a_skipped_manifest_could_be_the_pick() {
        let (_tmp, store) = store();
        plant(
            &store,
            "host/default/20260101-000000",
            &manifest_json("20260101-000000", ""),
        );
        // Unparsable: its identity is unknown, so it could be any instance.
        plant(&store, "host/default/20260102-000000", "{not json");
        assert_eq!(
            store.list(None, None).unwrap().len(),
            1,
            "list tolerates it"
        );
        let err = store
            .resolve("host", "default", &BackupSelector::Latest)
            .unwrap_err();
        assert!(format!("{err:#}").contains("refusing"), "{err:#}");
        assert!(
            store
                .resolve(
                    "host",
                    "default",
                    &BackupSelector::Id("20260101-000000".into())
                )
                .is_ok(),
            "a backup named by id is found regardless"
        );
        let index = store.index("host").unwrap();
        assert!(index.records("default").is_err());

        // A skip that parsed and names another instance does not block this one.
        fs::remove_dir_all(store.root().join("host/default/20260102-000000")).unwrap();
        plant(
            &store,
            "host/other/20260103-000000",
            &r#"{"id":"mismatch","kind":"host","instance":"other","createdMs":1}"#.to_string(),
        );
        assert_eq!(
            store
                .resolve("host", "default", &BackupSelector::Latest)
                .unwrap()
                .id,
            "20260101-000000"
        );
        let index = store.index("host").unwrap();
        assert_eq!(index.records("default").unwrap().len(), 1);
        assert!(index.records("other").is_err());
        assert_eq!(index.instances().collect::<Vec<_>>(), vec!["default"]);
    }

    #[test]
    fn reserved_layout_segments_are_refused() {
        let (_tmp, store) = store();
        for bad in [".orca-trash", "payload"] {
            let err = store
                .new_slot(&["host".into(), bad.into()], "host", "default")
                .unwrap_err();
            assert!(format!("{err:#}").contains("reserved"), "{bad}: {err:#}");
        }
    }

    #[test]
    fn sweep_removes_leftovers_but_never_backups_or_fresh_slots() {
        let (_tmp, store) = store();
        let kept = write_backup(&store, "host", "default", "x");
        let cdir = store.root().join("host/default");
        fs::create_dir_all(cdir.join(".orca-removing-20250101-000000/payload")).unwrap();
        fs::create_dir_all(store.root().join(".orca-trash/x")).unwrap();
        let fresh = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
        let fresh_dir = cdir.join(&fresh.id);
        let old = cdir.join("20200101-000000");
        fs::create_dir_all(old.join(PAYLOAD)).unwrap();
        fs::write(old.join(MANIFEST_TMP), "{").unwrap();
        let past = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        for d in [old.clone(), old.join(PAYLOAD)] {
            fs::File::open(&d).unwrap().set_modified(past).unwrap();
        }

        let _lock = store.lock().unwrap();
        assert_eq!(store.sweep().unwrap(), 2);
        assert!(!cdir.join(".orca-removing-20250101-000000").exists());
        assert!(!old.exists(), "an abandoned slot is removed");
        assert!(
            fresh_dir.exists(),
            "a recent in-progress slot is left alone"
        );
        assert!(
            store.root().join(".orca-trash/x").exists(),
            "plugin bookkeeping is untouched"
        );
        assert_eq!(store.list(None, None).unwrap()[0].id, kept.id);
        assert!(store.root().join(STAGE_LOCK_FILE).exists());
    }

    #[test]
    fn the_lock_is_never_created_under_a_missing_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("unmounted/backups"));
        let err = store.lock_within(Duration::from_millis(50)).unwrap_err();
        assert!(format!("{err:#}").contains("mount"), "{err:#}");
        assert!(!tmp.path().join("unmounted").exists());
        assert!(store.new_slot(&["a".into()], "host", "default").is_err());
        assert!(!tmp.path().join("unmounted").exists());
        assert!(
            store.lock_for_read().unwrap().is_none(),
            "a read of a missing root takes no lock and creates nothing"
        );
        assert!(!tmp.path().join("unmounted").exists());
    }

    #[test]
    fn a_read_lock_waits_for_a_writer_then_holds() {
        let (_tmp, store) = store();
        let held = store.lock().unwrap();
        let err = store
            .read_lock_within(Duration::from_millis(300))
            .unwrap_err();
        assert!(format!("{err:#}").contains("timed out"), "{err:#}");
        drop(held);
        let read = store.read_lock_within(Duration::from_millis(300)).unwrap();
        assert!(read.is_some());
        assert!(store.lock_within(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn a_store_that_cannot_be_locked_is_read_unlocked() {
        if !denial_is_enforceable() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let (_tmp, store) = store();
            write_backup(&store, "host", "default", "x");
            fs::remove_file(store.root().join(STAGE_LOCK_FILE)).ok();
            let mut p = fs::metadata(store.root()).unwrap().permissions();
            p.set_mode(0o500);
            fs::set_permissions(store.root(), p.clone()).unwrap();
            let got = store.lock_for_read();
            let write = store.lock_within(Duration::from_millis(50));
            p.set_mode(0o700);
            fs::set_permissions(store.root(), p).unwrap();
            assert!(got.unwrap().is_none(), "read proceeds unlocked");
            assert!(write.is_err(), "a writer still refuses");
        }
    }

    #[test]
    fn lock_unavailable_matches_only_cannot_lock_errors() {
        use std::io::{Error, ErrorKind};
        assert!(lock_unavailable(&Error::from(ErrorKind::PermissionDenied)));
        assert!(lock_unavailable(&Error::from(
            ErrorKind::ReadOnlyFilesystem
        )));
        assert!(lock_unavailable(&Error::from_raw_os_error(libc::ENOLCK)));
        assert!(!lock_unavailable(&Error::from(ErrorKind::NotFound)));
        assert!(!lock_unavailable(&Error::from(ErrorKind::Interrupted)));
    }

    #[test]
    fn the_stage_lock_is_exclusive_until_dropped() {
        let (_tmp, store) = store();
        let held = store.lock().unwrap();
        assert!(store.root().join(STAGE_LOCK_FILE).exists());
        let err = store.lock_within(Duration::from_millis(300)).unwrap_err();
        assert!(format!("{err:#}").contains("timed out"), "{err:#}");
        drop(held);
        let again = store.lock_within(Duration::from_millis(300));
        assert!(again.is_ok());
        drop(again);
        assert!(
            store.root().join(STAGE_LOCK_FILE).exists(),
            "the lock file is never deleted"
        );
    }

    #[test]
    fn sanitize_segment_blocks_traversal_and_separators() {
        assert_eq!(sanitize_segment("thor"), "thor");
        assert_eq!(sanitize_segment(".."), "_");
        assert_eq!(sanitize_segment("."), "_");
        assert_eq!(sanitize_segment(""), "_");
        assert_eq!(sanitize_segment("a/b"), "a_b");
        // A malicious layout segment cannot escape the store root.
        let (_tmp, store) = store();
        let evil = vec!["..".to_string(), "..".to_string(), "etc".to_string()];
        let slot = store.new_slot(&evil, "host", "default").unwrap();
        assert!(
            slot.payload_dir().starts_with(store.root()),
            "slot stays under root: {}",
            slot.payload_dir().display()
        );
    }

    #[test]
    fn slot_commit_writes_manifest_and_measures_payload() {
        let (_tmp, store) = store();
        let slot = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
        fs::write(slot.payload_dir().join("a.txt"), "hello").unwrap();
        fs::write(slot.payload_dir().join("b.txt"), "world!").unwrap();
        let rec = slot
            .commit(Some("sha256:x".into()), Some("n".into()))
            .unwrap();

        assert_eq!(rec.kind, "host");
        assert_eq!(rec.instance, "default");
        assert_eq!(rec.file_count, 2);
        assert_eq!(rec.size_bytes, 11); // "hello" + "world!"
        assert_eq!(rec.checksum.as_deref(), Some("sha256:x"));
        assert!(Path::new(&rec.path).join("a.txt").exists());
        assert!(
            store
                .root()
                .join("host/default")
                .join(&rec.id)
                .join(MANIFEST)
                .exists()
        );
    }

    #[test]
    fn abort_removes_the_slot() {
        let (_tmp, store) = store();
        let slot = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
        let dir = store.root().join("host/default").join(&slot.id);
        fs::write(slot.payload_dir().join("x"), "y").unwrap();
        assert!(dir.exists());
        slot.abort().unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn list_is_newest_first_and_skips_incomplete() {
        let (_tmp, store) = store();
        let r1 = write_backup(&store, "host", "default", "one");
        // Force distinct, later ids so ordering is deterministic regardless of clock.
        let r2 = BackupRecord {
            system: String::new(),
            id: "29990101-000000".into(),
            ..write_backup(&store, "host", "default", "two")
        };
        // Re-commit r2 under the forced id by moving the dir.
        let old = store
            .root()
            .join("host/default")
            .join(&store.list(Some("host"), Some("default")).unwrap()[0].id);
        let newdir = store.root().join("host/default").join(&r2.id);
        fs::rename(&old, &newdir).unwrap();
        // Fix the manifest's id to match its new location.
        let mut rec: BackupRecord =
            serde_json::from_str(&fs::read_to_string(newdir.join(MANIFEST)).unwrap()).unwrap();
        rec.id = r2.id.clone();
        fs::write(newdir.join(MANIFEST), serde_json::to_string(&rec).unwrap()).unwrap();

        // An incomplete slot (no manifest) must be invisible.
        let incomplete = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
        fs::write(incomplete.payload_dir().join("z"), "z").unwrap();
        // (do not commit)

        let listed = store.list(Some("host"), Some("default")).unwrap();
        assert_eq!(listed.len(), 2, "incomplete slot excluded");
        assert_eq!(listed[0].id, "29990101-000000", "newest first");
        assert_eq!(listed[1].id, r1.id);
    }

    #[test]
    fn list_across_domains_and_instances() {
        let (_tmp, store) = store();
        write_backup(&store, "host", "default", "h");
        write_backup(&store, "sonarr", "main", "s1");
        write_backup(&store, "sonarr", "second", "s2");

        assert_eq!(store.list(None, None).unwrap().len(), 3);
        assert_eq!(store.list(Some("sonarr"), None).unwrap().len(), 2);
        assert_eq!(store.list(Some("sonarr"), Some("main")).unwrap().len(), 1);
        assert_eq!(store.list(Some("nope"), None).unwrap().len(), 0);
    }

    #[test]
    fn resolve_latest_and_by_id() {
        let (_tmp, store) = store();
        let r1 = write_backup(&store, "host", "default", "one");
        let newer = store.root().join("host/default").join("29990101-000000");
        fs::create_dir_all(newer.join(PAYLOAD)).unwrap();
        let rec = BackupRecord {
            system: String::new(),
            id: "29990101-000000".into(),
            kind: "host".into(),
            instance: "default".into(),
            created_ms: 99,
            path: newer.join(PAYLOAD).to_string_lossy().into_owned(),
            size_bytes: 0,
            file_count: 0,
            checksum: None,
            note: None,
            writer: None,
        };
        fs::write(newer.join(MANIFEST), serde_json::to_string(&rec).unwrap()).unwrap();

        let latest = store
            .resolve("host", "default", &BackupSelector::Latest)
            .unwrap();
        assert_eq!(latest.id, "29990101-000000");

        let by_id = store
            .resolve("host", "default", &BackupSelector::Id(r1.id.clone()))
            .unwrap();
        assert_eq!(by_id.id, r1.id);

        assert!(
            store
                .resolve("host", "default", &BackupSelector::Id("missing".into()))
                .is_err()
        );
        assert!(
            store
                .resolve("host", "empty", &BackupSelector::Latest)
                .is_err()
        );
    }

    #[test]
    fn prune_keep_last_removes_oldest() {
        let (_tmp, store) = store();
        // Create 5 backups with forced ascending ids.
        for i in 0..5 {
            let dir = store
                .root()
                .join("host/default")
                .join(format!("2026010{i}-000000"));
            fs::create_dir_all(dir.join(PAYLOAD)).unwrap();
            let rec = BackupRecord {
                system: String::new(),
                id: format!("2026010{i}-000000"),
                kind: "host".into(),
                instance: "default".into(),
                created_ms: i,
                path: dir.join(PAYLOAD).to_string_lossy().into_owned(),
                size_bytes: 0,
                file_count: 0,
                checksum: None,
                note: None,
                writer: None,
            };
            fs::write(dir.join(MANIFEST), serde_json::to_string(&rec).unwrap()).unwrap();
        }
        let removed = store
            .prune("host", "default", &Retention::keep_last(2))
            .unwrap();
        assert_eq!(removed.removed.len(), 3);
        assert!(removed.is_complete());
        let kept = store.list(Some("host"), Some("default")).unwrap();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].id, "20260104-000000");
        assert_eq!(kept[1].id, "20260103-000000");
    }

    fn sample_record(id: &str) -> BackupRecord {
        BackupRecord {
            system: String::new(),
            id: id.into(),
            kind: "host".into(),
            instance: "default".into(),
            created_ms: 0,
            path: format!("/store/host/{id}/payload"),
            size_bytes: 0,
            file_count: 0,
            checksum: None,
            note: None,
            writer: None,
        }
    }

    /// Can this environment actually deny THIS process an unlink via mode bits?
    ///
    /// Measured, not inferred: make a directory unwritable and try to create in
    /// it. Root ignores mode bits entirely — which is how both permission tests
    /// below passed locally and failed in CI, where the suite runs as root — and
    /// some filesystems do not enforce them either. Asking the filesystem covers
    /// every such case without encoding a guess about the runner.
    fn denial_is_enforceable() -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let Ok(probe) = tempfile::tempdir() else {
                return false;
            };
            let locked = probe.path().join("locked");
            if std::fs::create_dir(&locked).is_err() {
                return false;
            }
            let mut perms = match std::fs::metadata(&locked) {
                Ok(m) => m.permissions(),
                Err(_) => return false,
            };
            perms.set_mode(0o500);
            if std::fs::set_permissions(&locked, perms).is_err() {
                return false;
            }
            let denied = std::fs::write(locked.join("probe"), b"x").is_err();
            let mut restore = std::fs::Permissions::from_mode(0o700);
            restore.set_mode(0o700);
            drop(std::fs::set_permissions(&locked, restore));
            if !denied {
                eprintln!(
                    "skipped: mode bits do not deny this process (root, or a \
                     filesystem that ignores them)"
                );
            }
            denied
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    // #610, as pure logic: the property that makes a no-op prune visible is that
    // intent and outcome are carried separately and compared. This holds on every
    // platform and every uid, so the invariant stays covered where the
    // permission-based tests below cannot run.
    #[test]
    fn a_prune_report_is_complete_only_when_outcome_matches_intent() {
        let mut report = PruneReport::default();
        assert!(report.is_complete(), "nothing selected, nothing to do");

        report.selected = 2;
        assert!(
            !report.is_complete(),
            "selected but not removed is the #610 shape and must never read as done"
        );
        assert_eq!(report.summary(), "selected 2, removed 0");

        report.failures.push(PruneFailure {
            id: "20260101-000000".into(),
            path: "/store/host/20260101-000000/manifest.json".into(),
            error: "Permission denied (os error 13)".into(),
        });
        assert!(!report.is_complete());

        // Even with the count satisfied, a recorded failure keeps it incomplete —
        // a partial success must not round up to success.
        report.failures.clear();
        report.removed = vec![
            sample_record("20260101-000000"),
            sample_record("20260102-000000"),
        ];
        assert!(report.is_complete());
        assert_eq!(report.summary(), "selected 2, removed 2");
        report.failures.push(PruneFailure {
            id: "20260103-000000".into(),
            path: "p".into(),
            error: "boom".into(),
        });
        assert!(!report.is_complete());
    }

    // #610: a prune that selects work and removes nothing must be a failure, not
    // a warning. The live shape was 107 snapshots selected, 0 removed, reported
    // as "WARNINGS: 9" — indistinguishable from partial success.
    #[test]
    fn a_prune_that_cannot_remove_reports_failure_not_success() {
        if !denial_is_enforceable() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let store = BackupStore::new(dir.path());
        for _ in 0..3 {
            let slot = store.new_slot(&["host".into()], "host", "default").unwrap();
            std::fs::write(slot.payload_dir().join("f"), b"x").unwrap();
            slot.commit(None, None).unwrap();
            // Ids are second-granular; keep them distinct.
            std::thread::sleep(std::time::Duration::from_millis(1100));
        }

        // Make the collection undeletable the way the real fault did: the
        // snapshot dirs are selected, but the unlink is refused.
        let coll = dir.path().join("host");
        let mut perms = std::fs::metadata(&coll).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o500); // r-x: entries readable, none removable
        }
        std::fs::set_permissions(&coll, perms.clone()).unwrap();

        let report = store
            .prune("host", "default", &Retention::keep_last(1))
            .unwrap();

        // Restore permissions before asserting so a failure still cleans up.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut p = perms;
            p.set_mode(0o700);
            std::fs::set_permissions(&coll, p).unwrap();
        }

        assert_eq!(report.selected, 2, "two backups fall outside keep_last(1)");
        assert!(
            report.removed.is_empty(),
            "nothing could actually be removed"
        );
        assert!(!report.is_complete(), "this must not read as success");
        assert_eq!(
            report.failures.len(),
            2,
            "EVERY selected backup is attempted and reported, not just the first"
        );
        assert_eq!(report.summary(), "selected 2, removed 0");
        assert_eq!(
            store.list(Some("host"), Some("default")).unwrap().len(),
            3,
            "a prune that could not remove must not have destroyed them either"
        );
    }

    // #610 ask 3: know at configure time, not at prune time.
    #[test]
    fn prunability_is_knowable_before_a_prune_is_attempted() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("writable");
        std::fs::create_dir(&good).unwrap();
        assert!(
            BackupStore::check_prunable(&good).is_ok(),
            "a writable datastore probes clean"
        );

        // A directory that cannot be written is exactly the NAS-identity fault.
        // Only meaningful where mode bits actually deny the caller.
        #[cfg(unix)]
        if denial_is_enforceable() {
            use std::os::unix::fs::PermissionsExt;
            let bad = dir.path().join("readonly");
            std::fs::create_dir(&bad).unwrap();
            let mut p = std::fs::metadata(&bad).unwrap().permissions();
            p.set_mode(0o500);
            std::fs::set_permissions(&bad, p.clone()).unwrap();

            let err = BackupStore::check_prunable(&bad).unwrap_err();
            let msg = format!("{err:#}");

            p.set_mode(0o700);
            std::fs::set_permissions(&bad, p).unwrap();

            assert!(
                msg.contains("a prune here will fail"),
                "the error says what it means for retention: {msg}"
            );
            assert!(msg.contains("readonly"), "and names the directory: {msg}");
        }

        // A store that does not exist yet is not a failure — nothing to prune.
        assert!(BackupStore::check_prunable(&dir.path().join("absent")).is_ok());
    }

    #[test]
    fn prune_unbounded_removes_nothing() {
        let (_tmp, store) = store();
        write_backup(&store, "host", "default", "a");
        write_backup(&store, "host", "default", "b");
        let unbounded = Retention {
            keep_last: None,
            ..Retention::default()
        };
        assert!(
            store
                .prune("host", "default", &unbounded)
                .unwrap()
                .removed
                .is_empty()
        );
    }

    #[test]
    fn new_slot_disambiguates_same_second() {
        let (_tmp, store) = store();
        // Two slots in quick succession: ids must differ.
        let a = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
        // Pre-create the base id dir to force the suffix path deterministically.
        let base = utils::time::now().compact();
        let forced = store.root().join("host/default").join(&base);
        if !forced.exists() {
            fs::create_dir_all(&forced).unwrap();
        }
        let b = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
        assert_ne!(a.id, b.id);
    }

    /// Seed a committed backup at a specific wall-clock time (its id + created_ms
    /// both derive from `rfc3339`), so calendar-bucketed prune is deterministic.
    fn seed_at(store: &BackupStore, rfc3339: &str) -> String {
        seed_bytes(store, rfc3339, 0)
    }

    fn seed_bytes(store: &BackupStore, rfc3339: &str, size_bytes: u64) -> String {
        let ts = Timestamp::parse_rfc3339(rfc3339).unwrap();
        let id = ts.compact();
        let dir = store.root().join("host/default").join(&id);
        fs::create_dir_all(dir.join(PAYLOAD)).unwrap();
        let rec = BackupRecord {
            system: String::new(),
            id: id.clone(),
            kind: "host".into(),
            instance: "default".into(),
            created_ms: ts.unix_millis(),
            path: dir.join(PAYLOAD).to_string_lossy().into_owned(),
            size_bytes,
            file_count: 0,
            checksum: None,
            note: None,
            writer: None,
        };
        fs::write(dir.join(MANIFEST), serde_json::to_string(&rec).unwrap()).unwrap();
        id
    }

    #[test]
    fn prune_unions_keep_last_and_keep_daily() {
        let (_tmp, store) = store();
        // Two backups on day A, one each on days B and C (newest-first: C,B,A2,A1).
        let a1 = seed_at(&store, "2026-01-01T01:00:00Z");
        let a2 = seed_at(&store, "2026-01-01T02:00:00Z");
        let b1 = seed_at(&store, "2026-01-02T01:00:00Z");
        let c1 = seed_at(&store, "2026-01-03T01:00:00Z");

        // keep_last=1 → {C}; keep_daily=2 → newest of the 2 most-recent days {C,B}.
        // Union keeps {C,B}; both day-A backups are pruned.
        let retention = Retention {
            keep_last: Some(1),
            keep_daily: Some(2),
            keep_hourly: None,
            keep_weekly: None,
            keep_monthly: None,
            keep_yearly: None,
            max_total_bytes: None,
        };
        let removed = store.prune("host", "default", &retention).unwrap();
        let removed_ids: HashSet<&String> = removed.removed.iter().map(|r| &r.id).collect();
        assert_eq!(removed.removed.len(), 2, "both day-A backups pruned");
        assert!(removed_ids.contains(&a1));
        assert!(removed_ids.contains(&a2));

        let kept: HashSet<String> = store
            .list(Some("host"), Some("default"))
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(kept, HashSet::from([b1, c1]));
    }

    #[test]
    fn prune_keep_hourly_keeps_newest_per_hour() {
        let (_tmp, store) = store();
        // Two backups in hour 01, one in hour 02, one in hour 03 of the same day.
        let h1a = seed_at(&store, "2026-01-01T01:10:00Z");
        let h1b = seed_at(&store, "2026-01-01T01:50:00Z");
        let h2 = seed_at(&store, "2026-01-01T02:30:00Z");
        let h3 = seed_at(&store, "2026-01-01T03:30:00Z");

        // keep_hourly=2 → newest of the 2 most-recent hours (03,02) = {h3,h2}.
        let retention = Retention {
            keep_last: None,
            keep_hourly: Some(2),
            keep_daily: None,
            keep_weekly: None,
            keep_monthly: None,
            keep_yearly: None,
            max_total_bytes: None,
        };
        let removed = store.prune("host", "default", &retention).unwrap();
        let removed_ids: HashSet<&String> = removed.removed.iter().map(|r| &r.id).collect();
        // hour 01 entirely dropped (older than the 2 kept hours).
        assert!(removed_ids.contains(&h1a));
        assert!(removed_ids.contains(&h1b));
        let kept: HashSet<String> = store
            .list(Some("host"), Some("default"))
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(kept, HashSet::from([h2, h3]));
    }

    #[test]
    fn prune_size_cap_keeps_newest_that_fit() {
        let (_tmp, store) = store();
        // Four 10-byte backups, oldest→newest; cap at 25 bytes → newest 2 fit.
        let o1 = seed_bytes(&store, "2026-01-01T01:00:00Z", 10);
        let o2 = seed_bytes(&store, "2026-01-01T02:00:00Z", 10);
        let o3 = seed_bytes(&store, "2026-01-01T03:00:00Z", 10);
        let o4 = seed_bytes(&store, "2026-01-01T04:00:00Z", 10);

        let retention = Retention {
            keep_last: None,
            keep_hourly: None,
            keep_daily: None,
            keep_weekly: None,
            keep_monthly: None,
            keep_yearly: None,
            max_total_bytes: Some(25),
        };
        let removed = store.prune("host", "default", &retention).unwrap();
        let removed_ids: HashSet<&String> = removed.removed.iter().map(|r| &r.id).collect();
        assert_eq!(
            removed.removed.len(),
            2,
            "two oldest dropped to fit the 25-byte cap"
        );
        assert!(removed_ids.contains(&o1));
        assert!(removed_ids.contains(&o2));
        let kept: HashSet<String> = store
            .list(Some("host"), Some("default"))
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(kept, HashSet::from([o3, o4]));
    }
}
