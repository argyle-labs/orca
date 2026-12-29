use crate::open_default;
use anyhow::Result;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{Mutex as SlotLock, OwnedMutexGuard};

const MAX_POOLED: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbTarget {
    Encrypted(PathBuf),
    Plain(PathBuf),
}

impl DbTarget {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Encrypted(path) | Self::Plain(path) => path,
        }
    }

    pub(crate) fn connect(&self) -> Result<Connection> {
        let mut conn = match self {
            Self::Encrypted(path) => {
                let conn = crate::open_encrypted(path)?;
                crate::ensure_schema_once(&conn, path)?;
                conn
            }
            Self::Plain(path) => crate::connect_unencrypted(path)?,
        };
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        Ok(conn)
    }

    pub(crate) fn connect_peer(&self, peer: &Path) -> Result<Connection> {
        match self {
            Self::Encrypted(live) => crate::connect_keyed(
                peer,
                &crate::db_key_path(live),
                crate::legacy_key_path().as_deref(),
            ),
            Self::Plain(_) => Ok(Connection::open(peer)?),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

impl FileIdentity {
    fn of(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().map(|meta| Self {
            device: meta.dev(),
            inode: meta.ino(),
        })
    }
}

#[derive(Debug)]
struct Keyed {
    target: DbTarget,
    identity: Option<FileIdentity>,
    conn: Connection,
}

type PoolSlot = Arc<SlotLock<Keyed>>;

static SLOTS: Mutex<Vec<PoolSlot>> = Mutex::new(Vec::new());

#[derive(Debug)]
pub struct PooledConnection(OwnedMutexGuard<Keyed>);

impl std::ops::Deref for PooledConnection {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.0.conn
    }
}

impl std::ops::DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.0.conn
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        if !self.0.conn.is_autocommit()
            && let Err(e) = self.0.conn.execute_batch("ROLLBACK;")
        {
            tracing::warn!("rolling back an abandoned pooled transaction failed: {e}");
        }
    }
}

fn lock_slots() -> std::sync::MutexGuard<'static, Vec<PoolSlot>> {
    SLOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn claim_idle(target: &DbTarget) -> Option<PooledConnection> {
    let identity = FileIdentity::of(target.path());
    let mut slots = lock_slots();
    let mut claimed = None;
    slots.retain(|slot| {
        if claimed.is_some() {
            return true;
        }
        let Ok(guard) = Arc::clone(slot).try_lock_owned() else {
            return true;
        };
        if guard.target != *target {
            return true;
        }
        if guard.identity != identity || identity.is_none() {
            return false;
        }
        claimed = Some(PooledConnection(guard));
        true
    });
    drop(slots);
    claimed
}

fn admit(slot: &PoolSlot) {
    let mut slots = lock_slots();
    slots.push(Arc::clone(slot));
    while slots.len() > MAX_POOLED {
        let Some(idle) = slots
            .iter()
            .position(|s| !Arc::ptr_eq(s, slot) && s.try_lock().is_ok())
        else {
            break;
        };
        slots.remove(idle);
    }
    drop(slots);
}

pub(crate) fn checkout(target: &DbTarget) -> Result<PooledConnection> {
    if let Some(conn) = claim_idle(target) {
        return Ok(conn);
    }
    let conn = target.connect()?;
    let slot = Arc::new(SlotLock::new(Keyed {
        identity: FileIdentity::of(target.path()),
        target: target.clone(),
        conn,
    }));
    let guard = Arc::clone(&slot)
        .try_lock_owned()
        .map_err(|e| anyhow::anyhow!("fresh pooled connection already claimed: {e}"))?;
    admit(&slot);
    Ok(PooledConnection(guard))
}

static PROCESS: OnceLock<Db> = OnceLock::new();

const READER_CACHE_KIB: i64 = 8192;

const MAX_READERS: usize = 8;

#[derive(Clone)]
pub struct Db {
    strategy: Arc<Strategy>,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db").finish_non_exhaustive()
    }
}

enum Strategy {
    Pooled(Pooled),
    PerCall,
}

struct Pooled {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicUsize,
}

impl Db {
    pub fn process() -> Self {
        PROCESS.get().cloned().unwrap_or_else(Self::per_call)
    }

    pub fn per_call() -> Self {
        Self {
            strategy: Arc::new(Strategy::PerCall),
        }
    }

    pub fn init_process() -> Result<Self> {
        if let Some(db) = PROCESS.get() {
            return Ok(db.clone());
        }
        let writer = connect_default()?;
        let n = reader_count();
        let mut readers = Vec::with_capacity(n);
        for _ in 0..n {
            readers.push(Mutex::new(open_reader()?));
        }
        let db = Self {
            strategy: Arc::new(Strategy::Pooled(Pooled {
                writer: Mutex::new(writer),
                readers,
                next_reader: AtomicUsize::new(0),
            })),
        };
        match PROCESS.set(db.clone()) {
            Ok(()) => Ok(db),
            Err(ours) => Ok(PROCESS.get().cloned().unwrap_or(ours)),
        }
    }

    pub fn is_process_initialized() -> bool {
        PROCESS.get().is_some()
    }

    pub fn read<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R>,
    {
        match &*self.strategy {
            Strategy::Pooled(p) => p.with_reader(f),
            Strategy::PerCall => f(&*open_default()?),
        }
    }

    pub async fn read_async<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let db = self.clone();
        let path = crate::db_path_override_snapshot();
        tokio::task::spawn_blocking(move || run_with_path_override(path, || db.read(f)))
            .await
            .map_err(|e| anyhow::anyhow!("db read task join error: {e}"))?
    }

    pub fn write<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R>,
    {
        match &*self.strategy {
            Strategy::Pooled(p) => p.with_writer(f),
            Strategy::PerCall => f(&*open_default()?),
        }
    }

    pub async fn write_async<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let db = self.clone();
        let path = crate::db_path_override_snapshot();
        tokio::task::spawn_blocking(move || run_with_path_override(path, || db.write(f)))
            .await
            .map_err(|e| anyhow::anyhow!("db write task join error: {e}"))?
    }

    pub fn tx<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Transaction<'_>) -> Result<R>,
    {
        match &*self.strategy {
            Strategy::Pooled(p) => p.with_writer_tx(f),
            Strategy::PerCall => {
                let mut conn = open_default()?;
                let tx = conn.transaction()?;
                let r = f(&tx)?;
                tx.commit()?;
                drop(conn);
                Ok(r)
            }
        }
    }
}

impl Pooled {
    fn with_reader<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R>,
    {
        let slot = self
            .next_reader
            .fetch_add(1, Ordering::Relaxed)
            .checked_rem(self.readers.len())
            .and_then(|i| self.readers.get(i))
            .ok_or_else(|| anyhow::anyhow!("db reader pool is empty"))?;
        let guard = slot
            .lock()
            .map_err(|e| anyhow::anyhow!("db reader pool poisoned: {e}"))?;
        f(&guard)
    }

    fn with_writer<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R>,
    {
        let guard = self
            .writer
            .lock()
            .map_err(|e| anyhow::anyhow!("db writer poisoned: {e}"))?;
        f(&guard)
    }

    fn with_writer_tx<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Transaction<'_>) -> Result<R>,
    {
        let mut guard = self
            .writer
            .lock()
            .map_err(|e| anyhow::anyhow!("db writer poisoned: {e}"))?;
        let tx = guard.transaction()?;
        let r = f(&tx)?;
        tx.commit()?;
        drop(guard);
        Ok(r)
    }
}

fn run_with_path_override<R>(path: Option<PathBuf>, f: impl FnOnce() -> R) -> R {
    match path {
        Some(p) => crate::with_thread_db_path(&p, f),
        None => f(),
    }
}

fn connect_default() -> Result<Connection> {
    crate::default_target(utils::env::var("ORCA_DB_PATH"))?.connect()
}

fn reader_count() -> usize {
    let par = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    par.clamp(2, MAX_READERS)
}

fn open_reader() -> Result<Connection> {
    let conn = connect_default()?;
    conn.execute_batch(&format!(
        "PRAGMA cache_size = -{READER_CACHE_KIB}; PRAGMA query_only = ON;"
    ))?;
    Ok(conn)
}

pub fn with_pooled_or_open<F, R>(f: F) -> Result<R>
where
    F: FnOnce(&Connection) -> Result<R>,
{
    Db::process().write(f)
}

pub fn with_read_pooled_or_open<F, R>(f: F) -> Result<R>
where
    F: FnOnce(&Connection) -> Result<R>,
{
    Db::process().read(f)
}

#[derive(Debug, Clone, Copy)]
pub struct DbPool;
impl DbPool {
    pub fn init_or_get() -> Result<Db> {
        Db::init_process()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_temp_db<R>(f: impl FnOnce(&Db) -> R) -> R {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        crate::with_thread_db_path(tmp.path(), || {
            let db = Db::per_call();
            db.write(|c| {
                c.execute_batch(
                    "CREATE TABLE IF NOT EXISTS seam_kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);",
                )?;
                Ok(())
            })
            .unwrap();
            f(&db)
        })
    }

    #[test]
    fn write_then_read_round_trips() {
        with_temp_db(|db| {
            db.write(|c| {
                c.execute("INSERT INTO seam_kv (k, v) VALUES ('a', '1')", [])?;
                Ok(())
            })
            .unwrap();
            let v: String = db
                .read(|c| Ok(c.query_row("SELECT v FROM seam_kv WHERE k='a'", [], |r| r.get(0))?))
                .unwrap();
            assert_eq!(v, "1");
        });
    }

    #[test]
    fn tx_commits_on_ok_and_rolls_back_on_err() {
        with_temp_db(|db| {
            db.tx(|tx| {
                tx.execute("INSERT INTO seam_kv (k, v) VALUES ('c', '1')", [])?;
                Ok(())
            })
            .unwrap();
            let rolled: Result<()> = db.tx(|tx| {
                tx.execute("INSERT INTO seam_kv (k, v) VALUES ('d', '2')", [])?;
                anyhow::bail!("boom")
            });
            assert!(rolled.is_err());
            let n: i64 = db
                .read(|c| Ok(c.query_row("SELECT COUNT(*) FROM seam_kv", [], |r| r.get(0))?))
                .unwrap();
            assert_eq!(n, 1, "only the committed row 'c' should remain");
        });
    }

    #[tokio::test]
    async fn async_wrappers_run_off_thread() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        crate::with_db_path(tmp.path().to_path_buf(), async {
            let db = Db::per_call();
            db.write_async(|c| {
                c.execute_batch(
                    "CREATE TABLE seam_a (k TEXT PRIMARY KEY);
                     INSERT INTO seam_a VALUES ('x');",
                )?;
                Ok(())
            })
            .await
            .unwrap();
            let n: i64 = db
                .read_async(|c| Ok(c.query_row("SELECT COUNT(*) FROM seam_a", [], |r| r.get(0))?))
                .await
                .unwrap();
            assert_eq!(n, 1);
        })
        .await;
    }

    #[test]
    fn reader_count_is_bounded() {
        let n = reader_count();
        assert!((2..=MAX_READERS).contains(&n), "reader_count={n}");
    }
}
