use crate::{open_default, open_default_unpooled};
use anyhow::Result;
use rusqlite::{Connection, Transaction};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

static PROCESS: OnceLock<Db> = OnceLock::new();

static IDLE: Mutex<Vec<IdleConnection>> = Mutex::new(Vec::new());

const READER_CACHE_KIB: i64 = 8192;

const MAX_READERS: usize = 8;

const MAX_IDLE: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keying {
    Encrypted,
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    path: PathBuf,
    keying: Keying,
}

impl Target {
    pub(crate) const fn encrypted(path: PathBuf) -> Self {
        Self {
            path,
            keying: Keying::Encrypted,
        }
    }

    pub(crate) const fn plain(path: PathBuf) -> Self {
        Self {
            path,
            keying: Keying::Plain,
        }
    }

    pub(crate) fn open(&self) -> Result<Connection> {
        match self.keying {
            Keying::Encrypted => crate::open(&self.path),
            Keying::Plain => crate::open_unencrypted(&self.path),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    dev: u64,
    ino: u64,
}

impl FileIdentity {
    fn of(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().map(|m| Self {
            dev: m.dev(),
            ino: m.ino(),
        })
    }
}

struct IdleConnection {
    target: Target,
    file: FileIdentity,
    conn: Connection,
}

pub struct PooledConnection {
    conn: Connection,
    home: Option<(Target, FileIdentity)>,
}

impl std::fmt::Debug for PooledConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PooledConnection")
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

impl std::ops::Deref for PooledConnection {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl std::ops::DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        let Some((target, file)) = self.home.take() else {
            return;
        };
        if !self.conn.is_autocommit() || FileIdentity::of(&target.path) != Some(file) {
            return;
        }
        let Ok(placeholder) = Connection::open_in_memory() else {
            return;
        };
        let conn = std::mem::replace(&mut self.conn, placeholder);
        let mut idle = IDLE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if idle.len() >= MAX_IDLE {
            drop(idle.remove(0));
        }
        idle.push(IdleConnection { target, file, conn });
    }
}

pub(crate) fn checkout(target: Target) -> Result<PooledConnection> {
    if let Some(file) = FileIdentity::of(&target.path)
        && let Some(conn) = take_idle(&target, file)
    {
        return Ok(PooledConnection {
            conn,
            home: Some((target, file)),
        });
    }
    let conn = target.open()?;
    let home = FileIdentity::of(&target.path).map(|file| (target, file));
    Ok(PooledConnection { conn, home })
}

fn take_idle(target: &Target, file: FileIdentity) -> Option<Connection> {
    let mut idle = IDLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    idle.retain(|c| c.target != *target || c.file == file);
    let slot = idle.iter().rposition(|c| c.target == *target)?;
    Some(idle.swap_remove(slot).conn)
}

pub(crate) fn drain_idle() {
    let drained = std::mem::take(
        &mut *IDLE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    drop(drained);
}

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
        let writer = open_default_unpooled()?;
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
            Strategy::PerCall => f(&open_default()?),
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
            Strategy::PerCall => f(&open_default()?),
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

fn run_with_path_override<R>(path: Option<std::path::PathBuf>, f: impl FnOnce() -> R) -> R {
    match path {
        Some(p) => crate::with_thread_db_path(&p, f),
        None => f(),
    }
}

fn reader_count() -> usize {
    let par = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    par.clamp(2, MAX_READERS)
}

fn open_reader() -> Result<Connection> {
    let conn = open_default_unpooled()?;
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
    fn a_dropped_connection_is_reused_without_reopening() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("reuse.db"), || {
            drop(open_default().unwrap());
            let opened = crate::opens_on_this_thread();
            for _ in 0..5 {
                drop(open_default().unwrap());
            }
            assert_eq!(crate::opens_on_this_thread(), opened);
        });
    }

    #[test]
    fn a_replaced_db_file_is_never_served_from_the_pool() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replaced.db");
        crate::with_thread_db_path(&path, || {
            open_default()
                .unwrap()
                .execute_batch("CREATE TABLE marker (x INTEGER);")
                .unwrap();
            let fresh = dir.path().join("fresh.db");
            drop(crate::open_unencrypted(&fresh).unwrap());
            std::fs::rename(&fresh, &path).unwrap();
            let tables: i64 = open_default()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'marker'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(tables, 0);
        });
    }

    #[test]
    fn a_connection_left_inside_a_transaction_is_discarded() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("tx.db"), || {
            let conn = open_default().unwrap();
            conn.execute_batch("BEGIN;").unwrap();
            drop(conn);
            let opened = crate::opens_on_this_thread();
            assert!(open_default().unwrap().is_autocommit());
            assert_eq!(crate::opens_on_this_thread(), opened + 1);
        });
    }

    #[test]
    fn reader_count_is_bounded() {
        let n = reader_count();
        assert!((2..=MAX_READERS).contains(&n), "reader_count={n}");
    }
}
