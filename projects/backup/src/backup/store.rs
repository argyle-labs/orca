use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use contract::backup::{BackupRecord, BackupSelector, BackupWriter, Retention, STAGE_LOCK_FILE};
use utils::time::Timestamp;

#[derive::orca_struct(
    description = "One backup a prune selected for removal but could not remove."
)]
pub struct PruneFailure {
    pub id: String,
    pub path: String,
    pub error: String,
}
#[derive::orca_struct(
    default,
    description = "What a prune INTENDED versus what it achieved.\n\nA prune that selects 107 snapshots and removes none is a total failure, but reported as a count of warnings it is indistinguishable from partial success — that is exactly how a fleet-wide retention policy looked applied for weeks while every snapshot stayed on disk (#610). Carrying both numbers makes the difference impossible to lose: `selected` is the intent, `removed` is the outcome, and anything short of equality is a failure, never a warning."
)]
pub struct PruneReport {
    #[orca(description = "How many backups the retention policy chose to remove.")]
    pub selected: usize,
    #[orca(description = "The backups actually gone from the store.")]
    pub removed: Vec<BackupRecord>,
    #[orca(description = "Per-backup reasons for every removal that did not happen.")]
    pub failures: Vec<PruneFailure>,
}

impl PruneReport {
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.failures.is_empty() && self.removed.len() == self.selected
    }

    #[must_use]
    pub fn summary(&self) -> String {
        format!("selected {}, removed {}", self.selected, self.removed.len())
    }
}

const MANIFEST: &str = "manifest.json";
const PAYLOAD: &str = "payload";
const RESERVED_PREFIX: &str = ".orca-";
const MANIFEST_TMP: &str = ".orca-manifest.json.tmp";
const VERIFICATION: &str = ".orca-verification.json";
const LOCK_TIMEOUT: Duration = Duration::from_mins(10);
const LOCK_POLL: Duration = Duration::from_millis(250);

#[derive::orca_struct(
    eq,
    description = "Result of the last test restore of one backup: its payload was copied into scratch and the copy's digest compared with the `payload_digest` recorded at commit."
)]
pub struct BackupVerification {
    pub id: String,
    pub verified_ms: i64,
    pub passed: bool,
    #[orca(optional)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BackupStore {
    root: PathBuf,
    shared: bool,
}

struct Located {
    rec: BackupRecord,
    slot: PathBuf,
}

#[derive(Debug)]
pub struct StageLock {
    _file: fs::File,
}

impl BackupStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            shared: false,
        }
    }

    #[must_use]
    pub const fn shared(mut self, shared: bool) -> Self {
        self.shared = shared;
        self
    }

    pub fn default_store() -> Result<Self> {
        let root = contract::config::state_dir()
            .context("resolve orca state dir for default backup store")?
            .join("backups");
        Ok(Self::new(root))
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub const fn is_shared(&self) -> bool {
        self.shared
    }

    pub fn verify_latest(
        &self,
        domain: &str,
        instance: &str,
        scratch: &Path,
    ) -> Result<BackupVerification> {
        let latest = self
            .located(Some(domain), Some(instance))?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("no backups exist for {domain}/{instance}"))?;
        let verification = verify_into(&latest.rec, scratch);
        if let Err(e) = fs::remove_dir_all(scratch)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("[backup] scratch cleanup {}: {e}", scratch.display());
        }
        let json = serde_json::to_string_pretty(&verification).context("serialize verification")?;
        fs::write(latest.slot.join(VERIFICATION), json)
            .with_context(|| format!("record verification in {}", latest.slot.display()))?;
        Ok(verification)
    }

    pub fn last_verification(
        &self,
        domain: &str,
        instance: &str,
    ) -> Result<Option<BackupVerification>> {
        for l in self.located(Some(domain), Some(instance))? {
            match fs::read_to_string(l.slot.join(VERIFICATION)) {
                Ok(raw) => return Ok(serde_json::from_str(&raw).ok()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).context("read verification"),
            }
        }
        Ok(None)
    }

    pub async fn lock_async(&self) -> Result<StageLock> {
        self.lock_within(LOCK_TIMEOUT).await
    }

    async fn lock_within(&self, timeout: Duration) -> Result<StageLock> {
        let root = self.root.clone();
        let path = self.root.join(STAGE_LOCK_FILE);
        let lock_path = path.clone();
        let file = tokio::task::spawn_blocking(move || open_stage_lock(&root, &lock_path))
            .await
            .context("stage lock open task")??;
        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(StageLock { _file: file }),
                Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    tokio::time::sleep(LOCK_POLL).await;
                }
                Err(fs::TryLockError::WouldBlock) => bail!(
                    "timed out after {}s waiting for stage lock {}",
                    timeout.as_secs(),
                    path.display()
                ),
                Err(fs::TryLockError::Error(e)) => {
                    return Err(e).with_context(|| format!("lock {}", path.display()));
                }
            }
        }
    }

    fn collection_dir(&self, collection: &[String]) -> PathBuf {
        let mut dir = self.root.clone();
        for seg in collection {
            dir.push(sanitize_segment(seg));
        }
        dir
    }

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
            format!("{}-{}", now.compact(), id_host_segment(&writer.host))
        } else {
            now.compact()
        };
        let coll_dir = self.collection_dir(collection);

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
            domain: kind.to_owned(),
            instance: instance.to_owned(),
            dir,
            payload,
            created_ms,
            writer,
        })
    }

    pub fn list(&self, domain: Option<&str>, instance: Option<&str>) -> Result<Vec<BackupRecord>> {
        Ok(self
            .located(domain, instance)?
            .into_iter()
            .map(|l| l.rec)
            .collect())
    }

    fn located(&self, domain: Option<&str>, instance: Option<&str>) -> Result<Vec<Located>> {
        let mut out = self.all_located()?;
        out.retain(|l| {
            domain.is_none_or(|k| l.rec.kind == k) && instance.is_none_or(|i| l.rec.instance == i)
        });
        out.sort_by(|a, b| b.rec.id.cmp(&a.rec.id));
        Ok(out)
    }

    fn all_located(&self) -> Result<Vec<Located>> {
        let mut out = Vec::new();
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
                if ft.is_dir() && name != PAYLOAD {
                    subdirs.push(entry.path());
                } else if ft.is_file() && name == MANIFEST {
                    manifest = Some(entry.path());
                }
            }
            match manifest {
                Some(path) if dir != self.root => match load_manifest(&path) {
                    Ok(l) => out.push(l),
                    Err(e) => tracing::warn!("[backup] skipping {}: {e:#}", path.display()),
                },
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

    pub fn resolve(
        &self,
        domain: &str,
        instance: &str,
        sel: &BackupSelector,
    ) -> Result<BackupRecord> {
        let records = self.list(Some(domain), Some(instance))?;
        match sel {
            BackupSelector::Latest => records
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("no backups exist for {domain}/{instance}")),
            BackupSelector::Id(id) => records
                .into_iter()
                .find(|r| &r.id == id)
                .ok_or_else(|| anyhow!("no backup `{id}` for {domain}/{instance}")),
        }
    }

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

    pub fn prune(
        &self,
        domain: &str,
        instance: &str,
        retention: &Retention,
    ) -> Result<PruneReport> {
        if retention.is_unbounded() {
            return Ok(PruneReport::default());
        }
        let located = self.located(Some(domain), Some(instance))?;
        let records: Vec<&BackupRecord> = located.iter().map(|l| &l.rec).collect();
        let keep = retained(&records, retention);

        let mut report = PruneReport::default();
        for (i, l) in located.iter().enumerate() {
            if keep.contains(&i) {
                continue;
            }
            report.selected += 1;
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

fn open_stage_lock(root: &Path, path: &Path) -> Result<fs::File> {
    fs::create_dir_all(root)
        .with_context(|| format!("create backup store root {}", root.display()))?;
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("open stage lock {}", path.display()))
}

fn remove_slot(dir: &Path, id: &str) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let staged = dir.with_file_name(format!("{RESERVED_PREFIX}removing-{id}"));
    fs::rename(dir, &staged)
        .with_context(|| format!("stage backup {} for removal", dir.display()))?;
    fs::remove_dir_all(&staged)
        .with_context(|| format!("remove staged backup {}", staged.display()))?;
    Ok(())
}

pub(crate) fn local_writer() -> BackupWriter {
    BackupWriter {
        host: system::host_identity::hostname().to_owned(),
        machine_id: system::host_identity::try_machine_id()
            .unwrap_or_default()
            .to_owned(),
    }
}

fn id_host_segment(host: &str) -> String {
    let mut out = String::new();
    for c in host.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "host".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn validate_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 255 {
        bail!("invalid backup id length");
    }
    if id.starts_with('.') || id.chars().any(|c| std::path::is_separator(c) || c == '\0') {
        bail!("invalid backup id `{id}`");
    }
    Ok(())
}

fn sanitize_segment(seg: &str) -> String {
    let cleaned: String = seg
        .trim()
        .chars()
        .map(|c| if std::path::is_separator(c) { '_' } else { c })
        .collect();
    match cleaned.as_str() {
        "" | "." | ".." => "_".to_owned(),
        _ => cleaned,
    }
}

#[derive(Debug)]
pub struct BackupSlot {
    pub id: String,
    pub domain: String,
    pub instance: String,
    dir: PathBuf,
    payload: PathBuf,
    created_ms: i64,
    writer: BackupWriter,
}

impl BackupSlot {
    #[must_use]
    pub fn payload_dir(&self) -> &Path {
        &self.payload
    }

    pub fn commit(self, checksum: Option<String>, note: Option<String>) -> Result<BackupRecord> {
        let (size_bytes, file_count) = dir_size(&self.payload)?;
        let payload_digest = Some(digest_tree(&self.payload)?);
        let mut rec = BackupRecord {
            system: String::new(),
            id: self.id,
            kind: self.domain,
            instance: self.instance,
            created_ms: self.created_ms,
            path: PAYLOAD.to_owned(),
            size_bytes,
            file_count,
            checksum,
            payload_digest,
            note,
            writer: Some(self.writer),
        };
        let json = serde_json::to_string_pretty(&rec).context("serialize backup manifest")?;
        write_atomic(&self.dir, &json)?;
        rec.path = self.payload.to_string_lossy().into_owned();
        Ok(rec)
    }

    pub fn abort(self) -> Result<()> {
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir)
                .with_context(|| format!("abort backup slot {}", self.dir.display()))?;
        }
        Ok(())
    }
}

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
    if let Ok(d) = fs::File::open(dir) {
        drop(d.sync_all());
    }
    Ok(())
}

fn retained(records: &[&BackupRecord], retention: &Retention) -> HashSet<usize> {
    let has_count_axis = retention.keep_last.is_some()
        || retention.keep_hourly.is_some()
        || retention.keep_daily.is_some()
        || retention.keep_weekly.is_some()
        || retention.keep_monthly.is_some()
        || retention.keep_yearly.is_some();

    let mut keep = HashSet::new();
    if has_count_axis {
        if let Some(n) = retention.keep_last {
            keep.extend(0..records.len().min(usize::try_from(n).unwrap_or(usize::MAX)));
        }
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
        keep.extend(0..records.len());
    }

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
    let mut periods: Vec<String> = Vec::new();
    for (i, rec) in records.iter().enumerate() {
        let Some(ts) = Timestamp::from_unix_millis(rec.created_ms) else {
            continue;
        };
        let key = bucket(&ts);
        if periods.contains(&key) {
            continue;
        }
        if periods.len() >= usize::try_from(n).unwrap_or(usize::MAX) {
            break;
        }
        periods.push(key);
        keep.insert(i);
    }
}

fn load_manifest(path: &Path) -> Result<Located> {
    let slot = path
        .parent()
        .ok_or_else(|| anyhow!("manifest has no parent dir"))?
        .to_path_buf();
    let slot_name = slot
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("slot dir name is not UTF-8"))?;
    let raw = fs::read_to_string(path).context("read manifest")?;
    let mut rec: BackupRecord = serde_json::from_str(&raw).context("parse manifest")?;
    validate_id(&rec.id)?;
    if rec.id != slot_name {
        bail!(
            "manifest id `{}` does not match its slot `{slot_name}`",
            rec.id
        );
    }
    rec.path = slot.join(PAYLOAD).to_string_lossy().into_owned();
    Ok(Located { rec, slot })
}

fn verify_into(rec: &BackupRecord, scratch: &Path) -> BackupVerification {
    let restored = copy_tree(Path::new(&rec.path), scratch).and_then(|()| digest_tree(scratch));
    let (passed, detail) = match (restored, rec.payload_digest.as_deref()) {
        (Err(e), _) => (false, Some(format!("test restore failed: {e:#}"))),
        (Ok(_), None) => (
            false,
            Some("no payload digest recorded at commit".to_owned()),
        ),
        (Ok(got), Some(want)) if got == want => (true, None),
        (Ok(got), Some(want)) => (false, Some(format!("digest {got} != recorded {want}"))),
    };
    BackupVerification {
        id: rec.id.clone(),
        verified_ms: utils::time::now().unix_millis(),
        passed,
        detail,
    }
}

enum Visit {
    Dir,
    File,
    Link(PathBuf),
}

fn walk(dir: &Path, mut visit: impl FnMut(&Path, Visit) -> Result<()>) -> Result<()> {
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for entry in
            fs::read_dir(dir.join(&rel)).with_context(|| format!("walk {}", rel.display()))?
        {
            let entry = entry?;
            let child = rel.join(entry.file_name());
            let ft = entry.file_type()?;
            let kind = if ft.is_symlink() {
                Visit::Link(fs::read_link(entry.path())?)
            } else if ft.is_dir() {
                stack.push(child.clone());
                Visit::Dir
            } else {
                Visit::File
            };
            visit(&child, kind)?;
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).with_context(|| format!("create {}", dst.display()))?;
    walk(src, |rel, kind| {
        let to = dst.join(rel);
        match kind {
            Visit::Dir => fs::create_dir_all(&to),
            Visit::File => fs::copy(src.join(rel), &to).map(|_| ()),
            Visit::Link(link) => link_to(&link, &to),
        }
        .with_context(|| format!("copy {}", rel.display()))
    })
}

#[cfg(unix)]
fn link_to(link: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(link, to)
}

#[cfg(not(unix))]
fn link_to(link: &Path, _to: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other(format!(
        "cannot restore symlink to {}",
        link.display()
    )))
}

fn digest_tree(dir: &Path) -> Result<String> {
    let mut lines = Vec::new();
    walk(dir, |rel, kind| {
        let digest = match kind {
            Visit::Dir => return Ok(()),
            Visit::File => utils::hash::sha256_file(&dir.join(rel))?,
            Visit::Link(link) => format!("link:{}", link.to_string_lossy()),
        };
        lines.push(format!("{}\t{digest}\n", rel.to_string_lossy()));
        Ok(())
    })?;
    lines.sort();
    Ok(format!(
        "sha256:{}",
        utils::hash::sha256_hex(lines.concat().as_bytes())
    ))
}

fn dir_size(dir: &Path) -> Result<(u64, u64)> {
    let (mut bytes, mut count) = (0u64, 0u64);
    walk(dir, |rel, kind| {
        if !matches!(kind, Visit::Dir) {
            bytes += fs::symlink_metadata(dir.join(rel))?.len();
            count += 1;
        }
        Ok(())
    })?;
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

    fn coll(domain: &str, instance: &str) -> Vec<String> {
        vec![domain.to_owned(), instance.to_owned()]
    }

    fn write_backup(store: &BackupStore, domain: &str, instance: &str, body: &str) -> BackupRecord {
        let slot = store
            .new_slot(&coll(domain, instance), domain, instance)
            .unwrap();
        fs::write(slot.payload_dir().join("data.txt"), body).unwrap();
        slot.commit(None, Some("test".into())).unwrap()
    }

    #[test]
    fn verify_latest_restores_into_scratch_and_matches_the_digest() {
        let (tmp, store) = store();
        let rec = write_backup(&store, "host", "default", "payload");
        assert!(
            rec.payload_digest
                .as_deref()
                .is_some_and(|d| d.starts_with("sha256:"))
        );
        let scratch = tmp.path().join("scratch");
        let v = store.verify_latest("host", "default", &scratch).unwrap();
        assert!(v.passed, "{:?}", v.detail);
        assert_eq!(v.id, rec.id);
        assert!(
            !scratch.exists(),
            "scratch is removed after the test restore"
        );
        assert_eq!(store.last_verification("host", "default").unwrap(), Some(v));
    }

    #[test]
    fn verify_latest_fails_when_the_payload_changed() {
        let (tmp, store) = store();
        let rec = write_backup(&store, "host", "default", "payload");
        fs::write(Path::new(&rec.path).join("data.txt"), "tampered").unwrap();
        let v = store
            .verify_latest("host", "default", &tmp.path().join("scratch"))
            .unwrap();
        assert!(!v.passed);
        assert!(v.detail.unwrap().contains("!= recorded"));
    }

    #[cfg(unix)]
    #[test]
    fn payload_symlinks_commit_and_verify_without_being_followed() {
        let (tmp, store) = store();
        let slot = store
            .new_slot(
                &["host".to_owned(), "default".to_owned()],
                "host",
                "default",
            )
            .unwrap();
        fs::write(slot.payload_dir().join("data.txt"), "x").unwrap();
        std::os::unix::fs::symlink("/nonexistent/target", slot.payload_dir().join("dangling"))
            .unwrap();
        slot.commit(None, None).unwrap();
        let v = store
            .verify_latest("host", "default", &tmp.path().join("scratch"))
            .unwrap();
        assert!(v.passed, "{:?}", v.detail);
    }

    #[test]
    fn last_verification_is_none_before_any_test_restore() {
        let (_tmp, store) = store();
        write_backup(&store, "host", "default", "payload");
        assert_eq!(store.last_verification("host", "default").unwrap(), None);
    }

    #[test]
    fn list_is_layout_agnostic_filtering_by_manifest_identity() {
        let (_tmp, store) = store();
        let layout = vec!["hosts".to_owned(), "labeled".to_owned(), "kolvo".to_owned()];
        let slot = store.new_slot(&layout, "host", "kolvo").unwrap();
        fs::write(slot.payload_dir().join("d.txt"), "x").unwrap();
        let rec = slot.commit(None, None).unwrap();

        assert!(
            store
                .root()
                .join("hosts/labeled/kolvo")
                .join(&rec.id)
                .join(MANIFEST)
                .exists()
        );
        let by_identity = store.list(Some("host"), Some("kolvo")).unwrap();
        assert_eq!(by_identity.len(), 1);
        assert_eq!(by_identity[0].id, rec.id);
        assert!(
            store
                .list(Some("host"), Some("labeled"))
                .unwrap()
                .is_empty()
        );

        assert_eq!(
            store
                .resolve("host", "kolvo", &BackupSelector::Latest)
                .unwrap()
                .id,
            rec.id
        );
        let removed = store
            .prune("host", "kolvo", &Retention::keep_last(0))
            .unwrap();
        assert_eq!(removed.removed.len(), 1);
        assert!(removed.is_complete(), "every selected backup was removed");
        assert!(store.list(Some("host"), Some("kolvo")).unwrap().is_empty());
    }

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
        plant(
            &store,
            "host/default/20260101-000000",
            &manifest_json("20260101-000001", ""),
        );
        plant(&store, "host/default/x", &manifest_json("../x", ""));
        plant(&store, "host/default/20260103-000000", "{not json");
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

    #[tokio::test]
    async fn reserved_entries_are_never_walked() {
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
        let _lock = store.lock_async().await.unwrap();
        assert!(store.list(None, None).unwrap().is_empty());
    }

    #[test]
    fn commit_is_atomic_relative_and_stamps_the_writer() {
        let (_tmp, store) = store();
        let rec = write_backup(&store, "host", "default", "x");
        let dir = store.root().join("host/default").join(&rec.id);
        let on_disk: BackupRecord =
            serde_json::from_str(&fs::read_to_string(dir.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(on_disk.path, PAYLOAD, "the manifest stores a relative path");
        assert!(
            !dir.join(MANIFEST_TMP).exists(),
            "no temp file is left behind"
        );
        let writer = rec.writer.expect("writer stamped");
        assert_eq!(writer.host, system::host_identity::hostname());
        assert_eq!(on_disk.writer, Some(writer));
        assert!(Path::new(&rec.path).is_absolute());
    }

    #[test]
    fn shared_ids_carry_the_host_and_sort_chronologically() {
        let (_tmp, store) = store();
        let store = store.shared(true);
        let rec = write_backup(&store, "game-saves", "elden", "x");
        let host = id_host_segment(system::host_identity::hostname());
        assert!(
            rec.id.ends_with(&format!("-{host}")),
            "id {} carries {host}",
            rec.id
        );
        assert_eq!(rec.date().len(), 10, "the date still derives from the id");

        let mut ids = vec![
            "20260101-000000-zeta".to_owned(),
            "20260102-000000-alpha".to_owned(),
            "20260101-120000".to_owned(),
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
        assert_eq!(id_host_segment("Brisk.local"), "brisk-local");
        assert_eq!(id_host_segment("///"), "host");
        assert!(validate_id(&rec.id).is_ok());
    }

    #[tokio::test]
    async fn the_stage_lock_is_exclusive_until_dropped() {
        let (_tmp, store) = store();
        let held = store.lock_async().await.unwrap();
        assert!(store.root().join(STAGE_LOCK_FILE).exists());
        let err = store
            .lock_within(Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("timed out"), "{err:#}");
        drop(held);
        let again = store.lock_within(Duration::from_millis(300)).await;
        assert!(again.is_ok());
        drop(again);
        assert!(
            store.root().join(STAGE_LOCK_FILE).exists(),
            "the lock file is never deleted"
        );
    }

    #[test]
    fn sanitize_segment_blocks_traversal_and_separators() {
        assert_eq!(sanitize_segment("kolvo"), "kolvo");
        assert_eq!(sanitize_segment(".."), "_");
        assert_eq!(sanitize_segment("."), "_");
        assert_eq!(sanitize_segment(""), "_");
        assert_eq!(sanitize_segment("a/b"), "a_b");
        let (_tmp, store) = store();
        let evil = vec!["..".to_owned(), "..".to_owned(), "etc".to_owned()];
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
        assert_eq!(rec.size_bytes, 11);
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
        let r2 = BackupRecord {
            system: String::new(),
            id: "29990101-000000".into(),
            ..write_backup(&store, "host", "default", "two")
        };
        let old = store
            .root()
            .join("host/default")
            .join(&store.list(Some("host"), Some("default")).unwrap()[0].id);
        let newdir = store.root().join("host/default").join(&r2.id);
        fs::rename(&old, &newdir).unwrap();
        let mut rec: BackupRecord =
            serde_json::from_str(&fs::read_to_string(newdir.join(MANIFEST)).unwrap()).unwrap();
        rec.id = r2.id;
        fs::write(newdir.join(MANIFEST), serde_json::to_string(&rec).unwrap()).unwrap();

        let incomplete = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
        fs::write(incomplete.payload_dir().join("z"), "z").unwrap();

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
            payload_digest: None,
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
                payload_digest: None,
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
            payload_digest: None,
            note: None,
            writer: None,
        }
    }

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

    #[tokio::test]
    async fn a_prune_that_cannot_remove_reports_failure_not_success() {
        if !denial_is_enforceable() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let store = BackupStore::new(dir.path());
        for _ in 0..3 {
            let slot = store.new_slot(&["host".into()], "host", "default").unwrap();
            std::fs::write(slot.payload_dir().join("f"), b"x").unwrap();
            slot.commit(None, None).unwrap();
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }

        let coll = dir.path().join("host");
        let mut perms = std::fs::metadata(&coll).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o500);
        }
        std::fs::set_permissions(&coll, perms.clone()).unwrap();

        let report = store
            .prune("host", "default", &Retention::keep_last(1))
            .unwrap();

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

    #[test]
    fn prunability_is_knowable_before_a_prune_is_attempted() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("writable");
        std::fs::create_dir(&good).unwrap();
        assert!(
            BackupStore::check_prunable(&good).is_ok(),
            "a writable datastore probes clean"
        );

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
        let a = store
            .new_slot(&coll("host", "default"), "host", "default")
            .unwrap();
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
            payload_digest: None,
            note: None,
            writer: None,
        };
        fs::write(dir.join(MANIFEST), serde_json::to_string(&rec).unwrap()).unwrap();
        id
    }

    #[test]
    fn prune_unions_keep_last_and_keep_daily() {
        let (_tmp, store) = store();
        let a1 = seed_at(&store, "2026-01-01T01:00:00Z");
        let a2 = seed_at(&store, "2026-01-01T02:00:00Z");
        let b1 = seed_at(&store, "2026-01-02T01:00:00Z");
        let c1 = seed_at(&store, "2026-01-03T01:00:00Z");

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
        let h1a = seed_at(&store, "2026-01-01T01:10:00Z");
        let h1b = seed_at(&store, "2026-01-01T01:50:00Z");
        let h2 = seed_at(&store, "2026-01-01T02:30:00Z");
        let h3 = seed_at(&store, "2026-01-01T03:30:00Z");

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
