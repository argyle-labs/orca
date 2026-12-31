use std::path::{Path, PathBuf};

use crate::storage_quota::now_unix;

pub const DEFAULT_LEASE_TTL_SECS: u64 = 3600;
pub const DEFAULT_MAX_LEASE_SECS: u64 = 24 * 3600;
const LEASES_FILE: &str = "storage_leases.json";
const LEASES_LOCK_FILE: &str = "storage_leases.lock";

#[orca::object(eq)]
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

    fn shields(&self, path: &Path, now: u64, janitor_roots: &[PathBuf]) -> bool {
        !self.expired(now) && self.overlaps(path) && !self.covers_a_root(janitor_roots)
    }
}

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
        lock.lock()?;
        let mut leases = self.load()?;
        let result = change(&mut leases)?;
        utils::atomic::write_mode(
            &self.file(LEASES_FILE)?,
            &serde_json::to_vec(&leases)?,
            0o644,
        )?;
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
}

#[derive(Debug)]
enum LoadError {
    Corrupt {
        path: PathBuf,
        reason: String,
    },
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

pub(crate) struct LeaseFreeze {
    _lock: std::fs::File,
}

pub(crate) enum Hold {
    Unleased(LeaseFreeze),
    LeasedBy(String),
}

#[orca::object(omit_empty, args, no_clone)]
#[orca(default)]
pub struct StorageLockArgs {
    #[arg(long)]
    pub path: String,
    #[arg(long)]
    #[orca(description = "Who holds the lease, e.g. a job or user name.")]
    pub holder: String,
    #[arg(long)]
    #[orca(
        description = "Lease length. Default 1h; capped by the quota config's `maxLeaseSecs` (default 24h)."
    )]
    pub ttl_secs: Option<u64>,
}

#[orca::object(args, no_default)]
pub struct StorageUnlockArgs {
    #[arg(long)]
    #[orca(description = "The lease id, from `storage lock`.")]
    pub id: utils::id::Id,
}

#[orca::object(args, copy)]
#[orca(default)]
pub struct StorageLockResetArgs {}

#[orca::object(no_clone)]
pub struct StorageLockResetOutput {
    #[orca(description = "Where the unreadable lease file now lives.")]
    pub moved_to: String,
}

#[orca::object(args, copy)]
#[orca(default)]
pub struct StorageLockListArgs {}

#[orca::object(no_clone)]
pub struct StorageLockListOutput {
    pub active: Vec<Lease>,
    #[orca(
        description = "Leases past their expiry; they protect nothing and are dropped by the next executing quota run."
    )]
    pub expired: Vec<Lease>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Active leases at or above a quota root; they protect nothing. Empty when the quota config cannot be loaded."
    )]
    pub covering_root: Vec<Lease>,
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
