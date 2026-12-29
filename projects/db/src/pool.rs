use crate::Db;
use anyhow::Result;
use parking_lot::{ArcMutexGuard, Mutex as SlotLock, RawMutex};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::ops::Not as _;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

const MAX_POOLED: usize = 32;

const POOLED_CACHE_KIB: i64 = 8192;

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
            Self::Encrypted(path) => crate::open(path)?,
            Self::Plain(path) => crate::open_unencrypted(path)?,
        };
        conn.execute_batch(&format!("PRAGMA cache_size = -{POOLED_CACHE_KIB};"))?;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyIdentity {
    inode: u64,
    modified: SystemTime,
    len: u64,
}

impl KeyIdentity {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            inode: meta.ino(),
            modified: meta.modified().ok()?,
            len: meta.len(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SlotIdentity {
    file: Option<FileIdentity>,
    key: Option<KeyIdentity>,
}

impl SlotIdentity {
    fn of(target: &DbTarget, key_path: Option<&Path>) -> Self {
        Self {
            file: FileIdentity::of(target.path()),
            key: key_path.and_then(KeyIdentity::of),
        }
    }
}

fn key_path_of(target: &DbTarget) -> Option<PathBuf> {
    match target {
        DbTarget::Encrypted(path) => Some(crate::db_key_path(path)),
        DbTarget::Plain(_) => None,
    }
}

type SlotConn = Arc<SlotLock<Connection>>;

#[derive(Debug)]
struct PoolSlot {
    target: DbTarget,
    key_path: Option<PathBuf>,
    identity: SlotIdentity,
    conn: SlotConn,
}

fn current_identities(slots: &[PoolSlot]) -> [Option<SlotIdentity>; MAX_POOLED] {
    let mut current = [None; MAX_POOLED];
    for (i, slot) in slots.iter().enumerate().take(MAX_POOLED) {
        let seen = slots
            .iter()
            .zip(current.iter())
            .take(i)
            .find(|(earlier, _)| earlier.target == slot.target)
            .and_then(|(_, identity)| *identity);
        if let Some(entry) = current.get_mut(i) {
            *entry =
                seen.or_else(|| Some(SlotIdentity::of(&slot.target, slot.key_path.as_deref())));
        }
    }
    current
}

static SLOTS: Mutex<Vec<PoolSlot>> = Mutex::new(Vec::new());

enum ConnectionLease {
    Pooled(ArcMutexGuard<RawMutex, Connection>),
    Unpooled(Connection),
}

impl std::fmt::Debug for ConnectionLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pooled(guard) => f.debug_tuple("Pooled").field(&**guard).finish(),
            Self::Unpooled(conn) => f.debug_tuple("Unpooled").field(conn).finish(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct PooledConnection(ConnectionLease);

impl std::ops::Deref for PooledConnection {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        match &self.0 {
            ConnectionLease::Pooled(guard) => guard,
            ConnectionLease::Unpooled(conn) => conn,
        }
    }
}

impl std::ops::DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        match &mut self.0 {
            ConnectionLease::Pooled(guard) => guard,
            ConnectionLease::Unpooled(conn) => conn,
        }
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        if let ConnectionLease::Pooled(guard) = &self.0
            && !reset_for_reuse(guard)
        {
            evict_slot(ArcMutexGuard::mutex(guard));
        }
    }
}

fn reset_for_reuse(conn: &Connection) -> bool {
    if !conn.is_autocommit()
        && let Err(e) = conn.execute_batch("ROLLBACK;")
    {
        tracing::warn!("rolling back an abandoned pooled transaction failed: {e}");
        return false;
    }
    conn.execute_batch(
        "PRAGMA foreign_keys = ON; PRAGMA query_only = OFF; PRAGMA defer_foreign_keys = OFF;",
    )
    .is_ok()
        && conn.busy_timeout(crate::BUSY_TIMEOUT).is_ok()
        && !holds_session_state(conn)
}

fn holds_session_state(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT (SELECT COUNT(*) FROM pragma_database_list WHERE name NOT IN ('main', 'temp'))
              + (SELECT COUNT(*) FROM temp.sqlite_master)",
        [],
        |r| r.get::<_, i64>(0),
    )
    .is_ok_and(|n| n == 0)
    .not()
}

fn lock_slots() -> std::sync::MutexGuard<'static, Vec<PoolSlot>> {
    SLOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn evict_slot(conn: &SlotConn) {
    lock_slots().retain(|slot| !Arc::ptr_eq(&slot.conn, conn));
}

pub(crate) fn evict(target: &DbTarget) {
    lock_slots().retain(|slot| slot.target != *target);
}

fn claim_idle(slots: &mut Vec<PoolSlot>, target: &DbTarget) -> Option<PooledConnection> {
    let current = current_identities(slots);
    let mut position = current.iter();
    slots.retain(|slot| {
        let identity = position.next().copied().flatten();
        slot.conn.is_locked() || (slot.identity.file.is_some() && identity == Some(slot.identity))
    });
    slots
        .iter()
        .filter(|slot| slot.target == *target)
        .find_map(|slot| SlotLock::try_lock_arc(&slot.conn))
        .map(|guard| PooledConnection(ConnectionLease::Pooled(guard)))
}

fn make_room(slots: &mut Vec<PoolSlot>) -> bool {
    if slots.len() < MAX_POOLED {
        return true;
    }
    slots
        .iter()
        .position(|slot| !slot.conn.is_locked())
        .map(|idle| slots.remove(idle))
        .is_some()
}

pub(crate) fn checkout(target: &DbTarget) -> Result<PooledConnection> {
    let waited = Instant::now();
    let claimed = claim_idle(&mut lock_slots(), target);
    if let Some(conn) = claimed {
        let wait = waited.elapsed();
        match crate::passes_key_check(&conn).map_err(anyhow::Error::from) {
            Ok(()) => {
                utils::latency::record(utils::latency::Probe::DbLockWait, wait);
                return Ok(conn);
            }
            Err(e) if crate::is_not_a_database(&e) => discard(conn),
            Err(e) => return Err(e),
        }
    }
    connect_slot(target)
}

fn discard(conn: PooledConnection) {
    if let ConnectionLease::Pooled(guard) = &conn.0 {
        evict_slot(ArcMutexGuard::mutex(guard));
    }
    drop(conn);
}

fn connect_slot(target: &DbTarget) -> Result<PooledConnection> {
    let conn = target.connect()?;
    let key_path = key_path_of(target);
    let identity = SlotIdentity::of(target, key_path.as_deref());
    let mut slots = lock_slots();
    if !make_room(&mut slots) {
        drop(slots);
        return Ok(PooledConnection(ConnectionLease::Unpooled(conn)));
    }
    let slot = PoolSlot {
        target: target.clone(),
        key_path,
        identity,
        conn: Arc::new(SlotLock::new(conn)),
    };
    let guard = slot.conn.lock_arc();
    slots.push(slot);
    drop(slots);
    Ok(PooledConnection(ConnectionLease::Pooled(guard)))
}

#[cfg(test)]
fn pooled_for(target: &DbTarget) -> usize {
    lock_slots()
        .iter()
        .filter(|slot| slot.target == *target)
        .count()
}

static PROCESS: OnceLock<()> = OnceLock::new();

impl Db {
    pub fn init_process() -> Result<Self> {
        if PROCESS.get().is_none() {
            checkout_default()?;
            PROCESS.get_or_init(|| ());
        }
        Ok(Self::process())
    }

    pub fn is_process_initialized() -> bool {
        PROCESS.get().is_some()
    }

    pub fn read<F, R>(self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R>,
    {
        f(&*checkout(&self.target()?)?)
    }

    pub async fn read_async<F, R>(self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let path = crate::db_path_override_snapshot();
        tokio::task::spawn_blocking(move || run_with_path_override(path, || self.read(f)))
            .await
            .map_err(|e| anyhow::anyhow!("db read task join error: {e}"))?
    }

    pub fn write<F, R>(self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R>,
    {
        self.read(f)
    }

    pub async fn write_async<F, R>(self, f: F) -> Result<R>
    where
        F: FnOnce(&Connection) -> Result<R> + Send + 'static,
        R: Send + 'static,
    {
        self.read_async(f).await
    }

    pub fn tx<F, R>(self, f: F) -> Result<R>
    where
        F: FnOnce(&Transaction<'_>) -> Result<R>,
    {
        commit(&mut *checkout(&self.target()?)?, f)
    }
}

fn commit<F, R>(conn: &mut Connection, f: F) -> Result<R>
where
    F: FnOnce(&Transaction<'_>) -> Result<R>,
{
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let r = f(&tx)?;
    tx.commit()?;
    Ok(r)
}

fn checkout_default() -> Result<PooledConnection> {
    checkout(&Db::process().target()?)
}

pub(crate) fn run_with_path_override<R>(path: Option<PathBuf>, f: impl FnOnce() -> R) -> R {
    match path {
        Some(p) => crate::with_thread_db_path(&p, f),
        None => f(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn with_temp_db<R>(f: impl FnOnce(Db) -> R) -> R {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        crate::with_thread_db_path(tmp.path(), || {
            let db = Db::process();
            db.write(|c| {
                c.execute_batch(
                    "CREATE TABLE IF NOT EXISTS seam_kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);",
                )?;
                Ok(())
            })
            .unwrap();
            f(db)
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
            let db = Db::process();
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
    fn a_full_pool_of_busy_slots_hands_out_unpooled_connections() {
        let dir = tempfile::tempdir().unwrap();
        let target = DbTarget::Plain(dir.path().join("cap.db"));
        let held: Vec<_> = (0..MAX_POOLED)
            .map(|_| checkout(&target).unwrap())
            .collect();
        let overflow = checkout(&target).unwrap();
        assert!(matches!(overflow.0, ConnectionLease::Unpooled(_)));
        assert_eq!(pooled_for(&target), MAX_POOLED);
        drop(overflow);
        drop(held);
    }

    #[test]
    fn a_slot_whose_file_is_gone_is_evicted_on_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.db");
        let target = DbTarget::Plain(path.clone());
        drop(checkout(&target).unwrap());
        assert_eq!(pooled_for(&target), 1);
        std::fs::remove_file(&path).unwrap();
        drop(checkout(&DbTarget::Plain(dir.path().join("other.db"))).unwrap());
        assert_eq!(pooled_for(&target), 0);
    }

    fn pool_one_encrypted(dir: &Path) -> (DbTarget, PathBuf) {
        let path = dir.join("keyed.db");
        let target = DbTarget::Encrypted(path.clone());
        drop(checkout(&target).unwrap());
        assert_eq!(pooled_for(&target), 1);
        (target, crate::db_key_path(&path))
    }

    #[test]
    fn a_slot_whose_key_file_was_replaced_is_evicted_on_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let (target, key_path) = pool_one_encrypted(dir.path());
        let key = std::fs::read(&key_path).unwrap();
        let staged = dir.path().join("replacement");
        std::fs::write(&staged, key).unwrap();
        std::fs::rename(&staged, &key_path).unwrap();
        drop(checkout(&DbTarget::Plain(dir.path().join("other.db"))).unwrap());
        assert_eq!(pooled_for(&target), 0);
    }

    #[test]
    fn a_slot_that_fails_its_key_check_is_evicted_and_reconnected() {
        let dir = tempfile::tempdir().unwrap();
        let (target, key_path) = pool_one_encrypted(dir.path());
        let before = std::fs::metadata(&key_path).unwrap().modified().unwrap();
        let new_key = "cd".repeat(32);
        crate::connect_keyed(target.path(), &key_path, None)
            .unwrap()
            .execute_batch(&format!("PRAGMA rekey = \"x'{new_key}'\";"))
            .unwrap();
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&key_path)
            .unwrap();
        std::io::Write::write_all(&mut &file, new_key.as_bytes()).unwrap();
        file.set_modified(before).unwrap();
        drop(file);
        let conn = checkout(&target).unwrap();
        crate::passes_key_check(&conn).unwrap();
        drop(conn);
        assert_eq!(pooled_for(&target), 1);
    }

    #[test]
    fn a_connection_with_session_state_is_not_returned_to_the_pool() {
        let dir = tempfile::tempdir().unwrap();
        let target = DbTarget::Plain(dir.path().join("state.db"));
        let conn = checkout(&target).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF; CREATE TEMP TABLE scratch (k);")
            .unwrap();
        drop(conn);
        assert_eq!(pooled_for(&target), 0);
        let conn = checkout(&target).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        drop(conn);
        let fk: i64 = checkout(&target)
            .unwrap()
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
    }
}
