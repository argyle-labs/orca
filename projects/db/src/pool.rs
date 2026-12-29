use crate::open_default;
use anyhow::Result;
use rusqlite::{Connection, Transaction};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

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
        let writer = open_default()?;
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
        let waited = std::time::Instant::now();
        let guard = self
            .writer
            .lock()
            .map_err(|e| anyhow::anyhow!("db writer poisoned: {e}"))?;
        utils::latency::record(utils::latency::Probe::DbLockWait, waited.elapsed());
        f(&guard)
    }

    fn with_writer_tx<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&Transaction<'_>) -> Result<R>,
    {
        let waited = std::time::Instant::now();
        let mut guard = self
            .writer
            .lock()
            .map_err(|e| anyhow::anyhow!("db writer poisoned: {e}"))?;
        utils::latency::record(utils::latency::Probe::DbLockWait, waited.elapsed());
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
    let conn = open_default()?;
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
