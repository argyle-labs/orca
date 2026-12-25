use std::path::{Path, PathBuf};

use derive_tool::orca_tool;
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
    pub id: utils::id::Id,
    pub path: String,
    pub holder: String,
    pub expires_unix: u64,
}

impl Lease {
    const fn expired(&self, now: u64) -> bool {
        self.expires_unix <= now
    }

    fn overlaps(&self, path: &Path) -> bool {
        let leased = Path::new(&self.path);
        path.starts_with(leased) || leased.starts_with(path)
    }

    fn covers_a_root(&self, janitor_roots: &[PathBuf]) -> bool {
        janitor_roots.iter().any(|r| r.starts_with(&self.path))
    }

    /// A lease at or above a janitor root (only possible when the root was
    /// configured after the grant) protects nothing: honouring it would switch
    /// the janitor off for that root.
    fn shields(&self, path: &Path, now: u64, janitor_roots: &[PathBuf]) -> bool {
        !self.expired(now) && self.overlaps(path) && !self.covers_a_root(janitor_roots)
    }
}

/// The lease file and its lock, kept in one directory.
#[derive(Clone, Debug)]
pub(crate) struct LeaseStore {
    dir: PathBuf,
}

impl LeaseStore {
    pub(crate) fn local() -> anyhow::Result<Self> {
        Ok(Self {
            dir: contract::config::state_dir()?,
        })
    }

    #[cfg(test)]
    pub(crate) const fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn file(&self, name: &str) -> anyhow::Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(self.dir.join(name))
    }

    fn load(&self) -> Result<Vec<Lease>, LoadError> {
        let path = self.dir.join(LEASES_FILE);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| LoadError::Corrupt {
                path,
                reason: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(LoadError::Io { path, error }),
        }
    }

    fn update<R>(
        &self,
        change: impl FnOnce(&mut Vec<Lease>) -> anyhow::Result<R>,
    ) -> anyhow::Result<R> {
        let lock = std::fs::File::create(self.file(LEASES_LOCK_FILE)?)?;
        // Waiting cannot deadlock: a writer holds no other lock, and an
        // eviction's shared hold is released after one rename or unlink.
        lock.lock()?;
        let mut leases = self.load()?;
        let result = change(&mut leases)?;
        write_json_durably(&self.file(LEASES_FILE)?, &leases)?;
        Ok(result)
    }

    pub(crate) fn snapshot(&self, janitor_roots: &[PathBuf]) -> LeaseSnapshot {
        match now_unix().and_then(|now| Ok((now, self.load()?))) {
            Ok((now, leases)) => LeaseSnapshot::Known {
                now,
                leases,
                janitor_roots: janitor_roots.to_vec(),
            },
            Err(_) => LeaseSnapshot::Unknown,
        }
    }

    #[cfg(test)]
    fn is_leased(&self, path: &Path) -> bool {
        self.snapshot(&[]).covers(path)
    }

    pub(crate) fn hold_unleased(
        &self,
        path: &Path,
        janitor_roots: &[PathBuf],
    ) -> anyhow::Result<Hold> {
        let lock_path = self.file(LEASES_LOCK_FILE)?;
        let lock = std::fs::File::create(&lock_path)
            .and_then(|lock| lock.lock_shared().map(|()| lock))
            .map_err(|e| anyhow::anyhow!("lease lock unusable: {}: {e}", lock_path.display()))?;
        let now = now_unix()?;
        Ok(
            match self
                .load()?
                .into_iter()
                .find(|l| l.shields(path, now, janitor_roots))
            {
                Some(lease) => Hold::LeasedBy(lease.holder),
                None => Hold::Unleased(LeaseFreeze { _lock: lock }),
            },
        )
    }

    pub(crate) fn expired(&self) -> anyhow::Result<Vec<Lease>> {
        let now = now_unix()?;
        Ok(self
            .load()?
            .into_iter()
            .filter(|l| l.expired(now))
            .collect())
    }

    pub(crate) fn remove_expired(&self) -> anyhow::Result<Vec<Lease>> {
        let now = now_unix()?;
        self.update(|leases| {
            let (gone, kept) = leases.drain(..).partition(|l| l.expired(now));
            *leases = kept;
            Ok(gone)
        })
    }

    pub(crate) fn grant(
        &self,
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
            id: utils::id::Id::mint(),
            path: path.display().to_string(),
            holder: holder.trim().to_owned(),
            expires_unix: now_unix()?.saturating_add(ttl_secs),
        };
        self.update(|leases| {
            leases.push(lease.clone());
            Ok(lease)
        })
    }

    /// Moves an unreadable lease file aside so leasing starts empty.
    pub(crate) fn reset(&self) -> anyhow::Result<PathBuf> {
        let lock = std::fs::File::create(self.file(LEASES_LOCK_FILE)?)?;
        lock.lock()?;
        match self.load() {
            Ok(_) => anyhow::bail!("the lease file is readable; nothing to reset"),
            Err(LoadError::Io { path, error }) => anyhow::bail!(
                "cannot read {}: {error}; fix access to it rather than drop its leases",
                path.display()
            ),
            Err(LoadError::Corrupt { .. }) => {}
        }
        let file = self.dir.join(LEASES_FILE);
        let aside = self
            .dir
            .join(format!("{LEASES_FILE}.{}.corrupt", utils::id::new()));
        std::fs::rename(&file, &aside)?;
        Ok(aside)
    }

    pub(crate) fn release(&self, id: &utils::id::Id) -> anyhow::Result<Lease> {
        self.update(|leases| {
            let i = leases
                .iter()
                .position(|l| l.id == *id)
                .ok_or_else(|| anyhow::anyhow!("no lease `{id}`"))?;
            Ok(leases.remove(i))
        })
    }
}

#[derive(Debug)]
enum LoadError {
    /// Read, but not a lease list: only `reset` recovers it.
    Corrupt { path: PathBuf, reason: String },
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupt { path, reason } => write!(
                f,
                "lease file unreadable: {}: {reason}; `orca storage lock reset` moves it aside",
                path.display()
            ),
            Self::Io { path, error } => {
                write!(f, "cannot read lease file {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for LoadError {}

fn write_json_durably(path: &Path, value: &impl Serialize) -> anyhow::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut file, &serde_json::to_vec(value)?)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Leases as of one read; when the lease file or the clock cannot be read the
/// leases are unknown and every path is covered.
pub(crate) enum LeaseSnapshot {
    Known {
        now: u64,
        leases: Vec<Lease>,
        janitor_roots: Vec<PathBuf>,
    },
    Unknown,
}

impl LeaseSnapshot {
    pub(crate) fn covers(&self, path: &Path) -> bool {
        match self {
            Self::Known {
                now,
                leases,
                janitor_roots,
            } => leases.iter().any(|l| l.shields(path, *now, janitor_roots)),
            Self::Unknown => true,
        }
    }
}

/// A shared hold on the lease lock: no lease is granted or released while it
/// lives, so a path found unleased stays unleased until it is dropped.
pub(crate) struct LeaseFreeze {
    _lock: std::fs::File,
}

pub(crate) enum Hold {
    Unleased(LeaseFreeze),
    LeasedBy(String),
}

/// A lease on a janitor root or anything above it would switch the janitor off.
pub(crate) fn refuse_covering(path: &Path, janitor_roots: &[PathBuf]) -> anyhow::Result<()> {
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

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct StorageLockArgs {
    #[arg(long)]
    pub path: String,
    #[arg(long)]
    #[orca(description = "Who holds the lease, e.g. a job or user name.")]
    pub holder: String,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Lease length. Default 1h; capped by the quota config's `maxLeaseSecs` (default 24h)."
    )]
    pub ttl_secs: Option<u64>,
}

#[orca_tool(
    id = "621150d1-a3be-7c2f-b5d1-cae334483184",
    domain = "storage",
    verb = "lock",
    role = "admin",
    description = "Lease a path on this member so the storage quota janitor leaves it, everything under it and anything containing it alone until the lease expires or is unlocked. Without orca, holding an exclusive flock on an `.orca-in-use` file inside a directory protects it the same way."
)]
async fn storage_lock(args: StorageLockArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Lease> {
    let max = crate::storage_quota::max_lease_secs(ctx.config.env.home.as_deref())?;
    let ttl = args
        .ttl_secs
        .unwrap_or_else(|| DEFAULT_LEASE_TTL_SECS.min(max));
    let home = ctx.config.env.home.clone();
    tokio::task::spawn_blocking(move || {
        let path = Path::new(&args.path);
        refuse_covering(path, &crate::storage_quota::janitor_roots(home.as_deref())?)?;
        LeaseStore::local()?.grant(path, &args.holder, ttl, max)
    })
    .await?
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StorageUnlockArgs {
    #[arg(long, help = "The lease id, from `storage lock`.")]
    #[schemars(description = "The lease id, from `storage lock`.")]
    pub id: utils::id::Id,
}

#[orca_tool(
    id = "88403315-1d1b-7b54-91ba-dab093f0eb53",
    domain = "storage",
    verb = "unlock",
    role = "admin",
    description = "Release a storage lease by id."
)]
async fn storage_unlock(
    args: StorageUnlockArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<Lease> {
    tokio::task::spawn_blocking(move || LeaseStore::local()?.release(&args.id)).await?
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct StorageLockResetArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StorageLockResetOutput {
    #[schemars(description = "Where the unreadable lease file now lives.")]
    pub moved_to: String,
}

#[orca_tool(
    id = "53f7d38b-c2cc-7af2-b312-f5bcd4dd7e71",
    domain = "storage.lock",
    verb = "reset",
    role = "admin",
    risk = "high",
    description = "Move a corrupt lease file aside (as a uniquely named `.corrupt` file) and start with no leases. Every lease it held is dropped."
)]
async fn storage_lock_reset(
    _args: StorageLockResetArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageLockResetOutput> {
    let aside = tokio::task::spawn_blocking(|| LeaseStore::local()?.reset()).await??;
    Ok(StorageLockResetOutput {
        moved_to: aside.display().to_string(),
    })
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct StorageLockListArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StorageLockListOutput {
    pub active: Vec<Lease>,
    #[schemars(
        description = "Leases past their expiry; they protect nothing and are dropped by the next executing quota run."
    )]
    pub expired: Vec<Lease>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Active leases at or above a quota root; they protect nothing. Empty when the quota config cannot be loaded."
    )]
    pub covering_root: Vec<Lease>,
}

fn listing(leases: Vec<Lease>, now: u64, janitor_roots: &[PathBuf]) -> StorageLockListOutput {
    let (expired, active): (Vec<Lease>, Vec<Lease>) =
        leases.into_iter().partition(|l| l.expired(now));
    let covering_root = active
        .iter()
        .filter(|l| l.covers_a_root(janitor_roots))
        .cloned()
        .collect();
    StorageLockListOutput {
        active,
        expired,
        covering_root,
    }
}

#[orca_tool(
    id = "3bb02849-a534-719b-9c2e-0b7df66b408a",
    domain = "storage.lock",
    verb = "list",
    role = "admin",
    description = "Storage leases on this member."
)]
async fn storage_lock_list(
    _args: StorageLockListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageLockListOutput> {
    let home = ctx.config.env.home.clone();
    tokio::task::spawn_blocking(move || {
        let leases = LeaseStore::local()?.load()?;
        let janitor_roots = crate::storage_quota::janitor_roots(home.as_deref()).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "storage quota config failed to load; lock list cannot mark janitor roots");
            Vec::new()
        });
        Ok(listing(leases, now_unix()?, &janitor_roots))
    })
    .await?
}

#[cfg(test)]
pub(crate) fn own_store() -> (tempfile::TempDir, LeaseStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = LeaseStore::at(dir.path().to_path_buf());
    (dir, store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_covers_its_subtree_and_its_ancestors_until_it_expires() {
        let (_state, store) = own_store();
        let dir = tempfile::tempdir().unwrap();
        let leased = dir.path().join("ws/target");
        std::fs::create_dir_all(&leased).unwrap();
        let leased = std::fs::canonicalize(leased).unwrap();
        let lease = store
            .grant(&leased, "job-1", 60, DEFAULT_MAX_LEASE_SECS)
            .unwrap();
        assert!(store.is_leased(&leased.join("debug")));
        assert!(store.is_leased(leased.parent().unwrap()));
        assert!(!store.is_leased(&leased.with_file_name("other")));
        store.release(&lease.id).unwrap();
        assert!(!store.is_leased(&leased));
    }

    #[test]
    fn ttl_is_required_to_fit_the_max_lease_age() {
        let (_state, store) = own_store();
        let dir = tempfile::tempdir().unwrap();
        assert!(store.grant(dir.path(), "job", 0, 60).is_err());
        assert!(store.grant(dir.path(), "job", 61, 60).is_err());
        assert!(store.grant(dir.path(), " ", 60, 60).is_err());
    }

    #[test]
    fn expired_leases_protect_nothing_and_are_reported_once_removed() {
        let (_state, store) = own_store();
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap();
        let lease = Lease {
            id: utils::id::Id::mint(),
            path: path.display().to_string(),
            holder: "job".into(),
            expires_unix: now_unix().unwrap() - 1,
        };
        store
            .update(|l| {
                l.push(lease.clone());
                Ok(())
            })
            .unwrap();
        assert!(!store.is_leased(&path));
        assert!(store.expired().unwrap().contains(&lease));
        assert!(store.remove_expired().unwrap().contains(&lease));
        assert!(!store.expired().unwrap().contains(&lease));
    }

    #[test]
    fn an_unreadable_lease_file_protects_everything_and_is_never_overwritten() {
        let (_state, store) = own_store();
        let dir = tempfile::tempdir().unwrap();
        let file = store.file(LEASES_FILE).unwrap();
        std::fs::write(&file, b"not json").unwrap();
        assert!(store.is_leased(dir.path()));
        assert!(store.grant(dir.path(), "job", 60, 60).is_err());
        assert!(store.remove_expired().is_err());
        assert!(store.expired().is_err());
        let named = store
            .release(&utils::id::Id::mint())
            .unwrap_err()
            .to_string();
        assert!(named.contains(&file.display().to_string()), "{named}");
        assert!(store.hold_unleased(dir.path(), &[]).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"not json");
    }

    #[test]
    fn no_lease_is_granted_while_a_path_is_held_unleased() {
        let (_state, store) = own_store();
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap();
        let Ok(Hold::Unleased(freeze)) = store.hold_unleased(&path, &[]) else {
            panic!("an unleased path is held");
        };
        let writer = std::fs::File::create(store.file(LEASES_LOCK_FILE).unwrap()).unwrap();
        assert!(writer.try_lock().is_err());
        drop(freeze);
        writer.try_lock().unwrap();
        writer.unlock().unwrap();
        let lease = store.grant(&path, "job", 60, 60).unwrap();
        assert!(matches!(store.hold_unleased(&path, &[]), Ok(Hold::LeasedBy(h)) if h == "job"));
        store.release(&lease.id).unwrap();
    }

    #[test]
    fn reset_moves_only_an_unreadable_lease_file_aside() {
        let (_state, store) = own_store();
        let dir = tempfile::tempdir().unwrap();
        store.grant(dir.path(), "job", 60, 60).unwrap();
        assert!(store.reset().is_err());
        std::fs::write(store.file(LEASES_FILE).unwrap(), b"not json").unwrap();
        let aside = store.reset().unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), b"not json");
        assert!(aside.to_string_lossy().ends_with(".corrupt"));
        assert!(store.load().unwrap().is_empty());
        store.grant(dir.path(), "job", 60, 60).unwrap();
    }

    #[test]
    fn reset_refuses_a_lease_file_it_cannot_read() {
        let (_state, store) = own_store();
        std::fs::create_dir_all(store.file(LEASES_FILE).unwrap()).unwrap();
        let refused = store.reset().unwrap_err().to_string();
        assert!(refused.contains(LEASES_FILE), "{refused}");
        assert!(store.file(LEASES_FILE).unwrap().is_dir());
    }

    #[test]
    fn a_lease_covering_a_root_shields_nothing_and_is_listed() {
        let root = PathBuf::from("/srv/ci");
        let lease = |path: &str| Lease {
            id: utils::id::Id::mint(),
            path: path.into(),
            holder: "job".into(),
            expires_unix: 100,
        };
        let above = lease("/srv");
        let inside = lease("/srv/ci/unit");
        let roots = [root.clone()];
        assert!(!above.shields(&root.join("unit"), 0, &roots));
        assert!(inside.shields(&root.join("unit"), 0, &roots));
        let listed = listing(vec![above.clone(), inside], 0, &roots);
        assert_eq!(listed.active.len(), 2);
        assert_eq!(listed.covering_root, vec![above]);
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

    #[test]
    fn unlock_takes_only_a_v7_lease_id() {
        let v7 = utils::id::new();
        let args: StorageUnlockArgs =
            serde_json::from_str(&format!("{{\"id\":\"{v7}\"}}")).unwrap();
        assert_eq!(args.id.as_str(), v7);
        assert!(
            serde_json::from_str::<StorageUnlockArgs>(
                "{\"id\":\"f47ac10b-58cc-4372-a567-0e02b2c3d479\"}"
            )
            .is_err()
        );
    }
}
