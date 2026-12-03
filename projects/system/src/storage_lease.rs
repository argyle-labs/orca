use std::path::{Path, PathBuf};

use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::storage_quota::now_unix;

pub const DEFAULT_LEASE_TTL_SECS: u64 = 3600;
pub const DEFAULT_MAX_LEASE_SECS: u64 = 24 * 3600;
const LEASES_FILE: &str = "storage_leases.json";
const LEASES_LOCK_FILE: &str = "storage_leases.lock";

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    pub id: uuid::Uuid,
    pub path: String,
    pub holder: String,
    pub expires_unix: u64,
}

impl Lease {
    fn expired(&self, now: u64) -> bool {
        self.expires_unix <= now
    }

    fn overlaps(&self, path: &Path) -> bool {
        let leased = Path::new(&self.path);
        path.starts_with(leased) || leased.starts_with(path)
    }
}

#[cfg(test)]
thread_local! {
    static STATE_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn state_dir() -> anyhow::Result<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = STATE_DIR.with(|d| d.borrow().clone()) {
        return Ok(dir);
    }
    contract::config::state_dir()
}

fn state_file(name: &str) -> anyhow::Result<PathBuf> {
    let dir = state_dir()?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(name))
}

fn load() -> anyhow::Result<Vec<Lease>> {
    let path = state_file(LEASES_FILE)?;
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("{} is unreadable: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn update<R>(change: impl FnOnce(&mut Vec<Lease>) -> anyhow::Result<R>) -> anyhow::Result<R> {
    let lock = std::fs::File::create(state_file(LEASES_LOCK_FILE)?)?;
    lock.lock()?;
    let mut leases = load()?;
    let result = change(&mut leases)?;
    let path = state_file(LEASES_FILE)?;
    write_durably(&path, &serde_json::to_vec(&leases)?)?;
    Ok(result)
}

fn write_durably(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Leases as of one read; an unreadable lease file or clock covers every path.
pub(crate) struct LeaseSnapshot(Option<(u64, Vec<Lease>)>);

impl LeaseSnapshot {
    pub(crate) fn read() -> Self {
        Self(now_unix().and_then(|now| Ok((now, load()?))).ok())
    }

    pub(crate) fn covers(&self, path: &Path) -> bool {
        self.0
            .as_ref()
            .is_none_or(|(now, leases)| leases.iter().any(|l| !l.expired(*now) && l.overlaps(path)))
    }
}

pub(crate) fn is_leased(path: &Path) -> bool {
    LeaseSnapshot::read().covers(path)
}

/// A shared hold on the lease lock: no lease is granted or released while it
/// lives, so a path found unleased stays unleased until it is dropped.
pub(crate) struct LeaseFreeze {
    _lock: std::fs::File,
}

pub(crate) fn hold_unleased(path: &Path) -> Option<LeaseFreeze> {
    let lock = std::fs::File::create(state_file(LEASES_LOCK_FILE).ok()?).ok()?;
    lock.lock_shared().ok()?;
    (!is_leased(path)).then_some(LeaseFreeze { _lock: lock })
}

pub(crate) fn expired() -> anyhow::Result<Vec<Lease>> {
    let now = now_unix()?;
    Ok(load()?.into_iter().filter(|l| l.expired(now)).collect())
}

pub(crate) fn remove_expired() -> anyhow::Result<Vec<Lease>> {
    let now = now_unix()?;
    update(|leases| {
        let (gone, kept) = leases.drain(..).partition(|l| l.expired(now));
        *leases = kept;
        Ok(gone)
    })
}

pub(crate) fn grant(
    path: &Path,
    holder: &str,
    ttl_secs: u64,
    max_secs: u64,
) -> anyhow::Result<Lease> {
    if holder.trim().is_empty() {
        anyhow::bail!("holder is required");
    }
    if ttl_secs == 0 || ttl_secs > max_secs {
        anyhow::bail!("ttl must be between 1 and {max_secs} seconds");
    }
    let path = std::fs::canonicalize(path)
        .map_err(|e| anyhow::anyhow!("cannot lease {}: {e}", path.display()))?;
    let lease = Lease {
        id: uuid::Uuid::now_v7(),
        path: path.display().to_string(),
        holder: holder.trim().to_string(),
        expires_unix: now_unix()?.saturating_add(ttl_secs),
    };
    update(|leases| {
        leases.push(lease.clone());
        Ok(lease)
    })
}

/// A lease on a janitor root or anything above it would switch the janitor off.
fn refuse_covering(path: &Path, janitor_roots: &[PathBuf]) -> anyhow::Result<()> {
    let path = std::fs::canonicalize(path)
        .map_err(|e| anyhow::anyhow!("cannot lease {}: {e}", path.display()))?;
    match janitor_roots.iter().find(|r| r.starts_with(&path)) {
        Some(root) => anyhow::bail!(
            "cannot lease {}: it is or contains the quota root {}",
            path.display(),
            root.display()
        ),
        None => Ok(()),
    }
}

pub(crate) fn release(id: uuid::Uuid) -> anyhow::Result<Lease> {
    update(|leases| {
        let i = leases
            .iter()
            .position(|l| l.id == id)
            .ok_or_else(|| anyhow::anyhow!("no lease `{id}`"))?;
        Ok(leases.remove(i))
    })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageLockArgs {
    #[arg(long)]
    pub path: String,
    /// Who holds the lease, e.g. a job or user name.
    #[arg(long)]
    pub holder: String,
    /// Lease length. Default 1h; capped by the quota config's `maxLeaseSecs`
    /// (default 24h).
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
}

/// [MUTATES STATE] Lease a path on this member so the storage quota janitor
/// leaves it, everything under it and anything containing it alone until the
/// lease expires or is unlocked. Without orca, holding an exclusive flock on an
/// `.orca-in-use` file inside a directory protects it the same way.
#[orca_tool(domain = "storage", verb = "lock", role = "admin")]
async fn storage_lock(args: StorageLockArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<Lease> {
    let max = crate::storage_quota::max_lease_secs()?;
    let ttl = args.ttl_secs.unwrap_or(DEFAULT_LEASE_TTL_SECS.min(max));
    tokio::task::spawn_blocking(move || {
        let path = Path::new(&args.path);
        refuse_covering(path, &crate::storage_quota::janitor_roots()?)?;
        grant(path, &args.holder, ttl, max)
    })
    .await?
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageUnlockArgs {
    #[arg(long)]
    pub id: uuid::Uuid,
}

/// [MUTATES STATE] Release a storage lease by id.
#[orca_tool(domain = "storage", verb = "unlock", role = "admin")]
async fn storage_unlock(
    args: StorageUnlockArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<Lease> {
    tokio::task::spawn_blocking(move || release(args.id)).await?
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct StorageLockListArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StorageLockListOutput {
    pub active: Vec<Lease>,
    /// Leases past their expiry; they protect nothing and are dropped by the
    /// next executing quota run.
    pub expired: Vec<Lease>,
}

/// Storage leases on this member.
#[orca_tool(domain = "storage.lock", verb = "list", role = "admin")]
async fn storage_lock_list(
    _args: StorageLockListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageLockListOutput> {
    let now = now_unix()?;
    let (expired, active) = tokio::task::spawn_blocking(load)
        .await??
        .into_iter()
        .partition(|l| l.expired(now));
    Ok(StorageLockListOutput { active, expired })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[serial_test::serial(storage_leases)]
    fn a_lease_covers_its_subtree_and_its_ancestors_until_it_expires() {
        let dir = tempfile::tempdir().unwrap();
        let leased = dir.path().join("ws/target");
        std::fs::create_dir_all(&leased).unwrap();
        let leased = std::fs::canonicalize(leased).unwrap();
        let lease = grant(&leased, "job-1", 60, DEFAULT_MAX_LEASE_SECS).unwrap();
        assert!(is_leased(&leased.join("debug")));
        assert!(is_leased(leased.parent().unwrap()));
        assert!(!is_leased(&leased.with_file_name("other")));
        release(lease.id).unwrap();
        assert!(!is_leased(&leased));
    }

    #[test]
    #[serial_test::serial(storage_leases)]
    fn ttl_is_required_to_fit_the_max_lease_age() {
        let dir = tempfile::tempdir().unwrap();
        assert!(grant(dir.path(), "job", 0, 60).is_err());
        assert!(grant(dir.path(), "job", 61, 60).is_err());
        assert!(grant(dir.path(), " ", 60, 60).is_err());
    }

    #[test]
    #[serial_test::serial(storage_leases)]
    fn expired_leases_protect_nothing_and_are_reported_once_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap();
        let lease = Lease {
            id: uuid::Uuid::now_v7(),
            path: path.display().to_string(),
            holder: "job".into(),
            expires_unix: now_unix().unwrap() - 1,
        };
        update(|l| {
            l.push(lease.clone());
            Ok(())
        })
        .unwrap();
        assert!(!is_leased(&path));
        assert!(expired().unwrap().contains(&lease));
        assert!(remove_expired().unwrap().contains(&lease));
        assert!(!expired().unwrap().contains(&lease));
    }

    #[test]
    #[serial_test::serial(storage_leases)]
    fn an_unreadable_lease_file_protects_everything_and_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let own_state = tempfile::tempdir().unwrap();
        STATE_DIR.with(|d| *d.borrow_mut() = Some(own_state.path().to_path_buf()));
        let file = state_file(LEASES_FILE).unwrap();
        std::fs::write(&file, b"not json").unwrap();
        assert!(is_leased(dir.path()));
        assert!(grant(dir.path(), "job", 60, 60).is_err());
        assert!(remove_expired().is_err());
        assert!(expired().is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"not json");
        STATE_DIR.with(|d| *d.borrow_mut() = None);
    }

    #[test]
    #[serial_test::serial(storage_leases)]
    fn no_lease_is_granted_while_a_path_is_held_unleased() {
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap();
        let freeze = hold_unleased(&path).unwrap();
        let writer = std::fs::File::create(state_file(LEASES_LOCK_FILE).unwrap()).unwrap();
        assert!(writer.try_lock().is_err());
        drop(freeze);
        writer.try_lock().unwrap();
        writer.unlock().unwrap();
        let lease = grant(&path, "job", 60, 60).unwrap();
        assert!(hold_unleased(&path).is_none());
        release(lease.id).unwrap();
    }

    #[test]
    fn a_lease_at_or_above_a_janitor_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let root = base.join("ci");
        std::fs::create_dir_all(root.join("unit")).unwrap();
        let roots = [root.clone()];
        assert!(refuse_covering(&base, &roots).is_err());
        assert!(refuse_covering(&root, &roots).is_err());
        assert!(refuse_covering(&root.join("unit"), &roots).is_ok());
    }
}
