use crate::types::{
    Applied, LogId, Membership, RaftSnapshot, SnapshotFile, SnapshotMeta, StoreCommand, StoreOp,
    TypeConfig, io_error,
};
use futures_util::{Stream, TryStreamExt};
use openraft::storage::{EntryResponder, RaftSnapshotBuilder, RaftStateMachine};
use openraft::{EntryPayload, OptionalSend};
use rusqlite::backup::Progress;
use rusqlite::{Connection, MAIN_DB, OpenFlags, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS applied (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    log_id BLOB NOT NULL,
    membership BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    client BLOB PRIMARY KEY,
    serial INTEGER NOT NULL,
    touched INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS sessions_touched ON sessions (touched);
";

const DATABASE: &str = "state.db";
const CURRENT_SNAPSHOT: &str = "current-snapshot.json";
const APPLY_CHUNK: usize = 256;
const MAX_SESSIONS: i64 = 4096;

#[derive(Debug, Clone)]
pub(crate) struct StateMachine {
    writer: Arc<Mutex<Writer>>,
    reader: Arc<Mutex<Connection>>,
}

#[derive(Debug)]
struct Writer {
    conn: Connection,
    dir: PathBuf,
    last_applied: Option<LogId>,
    membership: Membership,
    current: Option<CurrentSnapshot>,
}

#[derive::orca_struct(no_schema, verbatim)]
struct CurrentSnapshot {
    meta: SnapshotMeta,
    file: PathBuf,
}

fn no_progress() -> Option<fn(Progress)> {
    None
}

fn snapshot_path(dir: &Path, meta: &SnapshotMeta) -> PathBuf {
    let index = meta.last_log_id.as_ref().map_or(0, LogId::index);
    dir.join(format!("snapshot-{index}.db"))
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> anyhow::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(value).map_err(io_error)?)?;
    std::fs::rename(tmp, path)
}

fn read_applied(conn: &Connection) -> anyhow::Result<(Option<LogId>, Membership)> {
    let row = conn
        .query_row(
            "SELECT log_id, membership FROM applied WHERE id = 1",
            [],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((log_id, membership)) => (
            serde_json::from_slice(&log_id)?,
            serde_json::from_slice(&membership)?,
        ),
        None => (None, Membership::default()),
    })
}

fn apply_op(tx: &Transaction<'_>, op: &StoreOp) -> rusqlite::Result<usize> {
    match op {
        StoreOp::Put { key, value } => tx
            .prepare_cached(
                "INSERT INTO kv (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?
            .execute(params![key, value]),
        StoreOp::Delete { key } => tx
            .prepare_cached("DELETE FROM kv WHERE key = ?1")?
            .execute([key]),
    }
}

fn sql_integer(n: u64) -> rusqlite::Result<i64> {
    i64::try_from(n).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn is_duplicate(tx: &Transaction<'_>, client: &[u8], serial: i64) -> rusqlite::Result<bool> {
    let last: Option<i64> = tx
        .prepare_cached("SELECT serial FROM sessions WHERE client = ?1")?
        .query_row([client], |row| row.get(0))
        .optional()?;
    Ok(last.is_some_and(|last| serial <= last))
}

fn apply_command(tx: &Transaction<'_>, command: &StoreCommand, index: u64) -> rusqlite::Result<()> {
    let client = command.request.client.to_be_bytes();
    let serial = sql_integer(command.request.serial)?;
    if is_duplicate(tx, &client, serial)? {
        return Ok(());
    }
    apply_op(tx, &command.op)?;
    tx.prepare_cached(
        "INSERT INTO sessions (client, serial, touched) VALUES (?1, ?2, ?3)
         ON CONFLICT(client) DO UPDATE SET serial = excluded.serial, touched = excluded.touched",
    )?
    .execute(params![&client[..], serial, sql_integer(index)?])?;
    Ok(())
}

fn evict_stale_sessions(tx: &Transaction<'_>) -> rusqlite::Result<usize> {
    tx.prepare_cached(
        "DELETE FROM sessions WHERE client IN
         (SELECT client FROM sessions ORDER BY touched DESC LIMIT -1 OFFSET ?1)",
    )?
    .execute([MAX_SESSIONS])
}

impl StateMachine {
    pub(crate) fn open(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join(DATABASE);
        let conn = Connection::open(&path)?;
        conn.execute_batch(SCHEMA)?;
        let reader = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let (last_applied, membership) = read_applied(&conn)?;
        let current = read_json(&dir.join(CURRENT_SNAPSHOT))?;
        Ok(Self {
            writer: Arc::new(Mutex::new(Writer {
                conn,
                dir: dir.to_path_buf(),
                last_applied,
                membership,
                current,
            })),
            reader: Arc::new(Mutex::new(reader)),
        })
    }

    pub(crate) async fn read(&self, key: &str) -> anyhow::Result<Option<String>> {
        let reader = self.reader.lock().await;
        let value = reader
            .prepare_cached("SELECT value FROM kv WHERE key = ?1")?
            .query_row([key], |row| row.get(0))
            .optional()?;
        drop(reader);
        Ok(value)
    }
}

impl Writer {
    fn apply_chunk(&mut self, chunk: &mut Vec<EntryResponder<TypeConfig>>) -> io::Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction().map_err(io_error)?;
        for (entry, _) in chunk.iter() {
            match &entry.payload {
                EntryPayload::Blank => {}
                EntryPayload::Normal(command) => {
                    apply_command(&tx, command, entry.log_id.index()).map_err(io_error)?;
                }
                EntryPayload::Membership(membership) => {
                    self.membership = Membership::new(Some(entry.log_id), membership.clone());
                }
            }
            self.last_applied = Some(entry.log_id);
        }
        evict_stale_sessions(&tx).map_err(io_error)?;
        tx.execute(
            "INSERT INTO applied (id, log_id, membership) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET log_id = excluded.log_id, membership = excluded.membership",
            params![
                serde_json::to_vec(&self.last_applied).map_err(io_error)?,
                serde_json::to_vec(&self.membership).map_err(io_error)?
            ],
        )
        .map_err(io_error)?;
        tx.commit().map_err(io_error)?;
        for (entry, responder) in chunk.drain(..) {
            if let Some(responder) = responder {
                responder.send(Applied {
                    index: entry.log_id.index(),
                });
            }
        }
        Ok(())
    }

    fn make_current(&mut self, meta: SnapshotMeta, file: PathBuf) -> io::Result<RaftSnapshot> {
        let current = CurrentSnapshot { meta, file };
        write_json_atomic(&self.dir.join(CURRENT_SNAPSHOT), &current)?;
        if let Some(previous) = self.current.replace(current.clone())
            && previous.file != current.file
        {
            std::fs::remove_file(previous.file)?;
        }
        Ok(RaftSnapshot {
            meta: current.meta,
            snapshot: SnapshotFile(current.file),
        })
    }

    fn build_snapshot(&mut self) -> io::Result<RaftSnapshot> {
        let meta = SnapshotMeta {
            last_log_id: self.last_applied,
            last_membership: self.membership.clone(),
        };
        let path = snapshot_path(&self.dir, &meta);
        let tmp = path.with_extension("tmp");
        self.conn
            .backup(MAIN_DB, &tmp, no_progress())
            .map_err(io_error)?;
        std::fs::rename(&tmp, &path)?;
        self.make_current(meta, path)
    }

    fn install_snapshot(&mut self, meta: &SnapshotMeta, incoming: &Path) -> io::Result<()> {
        self.conn
            .restore(MAIN_DB, incoming, no_progress())
            .map_err(io_error)?;
        let path = snapshot_path(&self.dir, meta);
        std::fs::rename(incoming, &path)?;
        self.last_applied = meta.last_log_id;
        self.membership.clone_from(&meta.last_membership);
        self.make_current(meta.clone(), path).map(drop)
    }
}

impl RaftSnapshotBuilder<TypeConfig> for StateMachine {
    type SnapshotData = SnapshotFile;

    async fn build_snapshot(&mut self) -> io::Result<RaftSnapshot> {
        self.writer.lock().await.build_snapshot()
    }
}

impl RaftStateMachine<TypeConfig> for StateMachine {
    type SnapshotData = SnapshotFile;
    type SnapshotBuilder = Self;

    async fn applied_state(&mut self) -> io::Result<(Option<LogId>, Membership)> {
        let writer = self.writer.lock().await;
        Ok((writer.last_applied, writer.membership.clone()))
    }

    async fn apply<S>(&mut self, mut entries: S) -> io::Result<()>
    where
        S: Stream<Item = io::Result<EntryResponder<TypeConfig>>> + Unpin + OptionalSend,
    {
        let mut writer = self.writer.lock().await;
        let mut chunk = Vec::with_capacity(APPLY_CHUNK);
        while let Some(item) = entries.try_next().await? {
            chunk.push(item);
            if chunk.len() == APPLY_CHUNK {
                writer.apply_chunk(&mut chunk)?;
            }
        }
        writer.apply_chunk(&mut chunk)
    }

    fn get_snapshot_builder(&mut self) -> impl Future<Output = Self::SnapshotBuilder> {
        std::future::ready(self.clone())
    }

    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMeta,
        snapshot: SnapshotFile,
    ) -> io::Result<()> {
        self.writer.lock().await.install_snapshot(meta, &snapshot.0)
    }

    async fn get_current_snapshot(&mut self) -> io::Result<Option<RaftSnapshot>> {
        Ok(self
            .writer
            .lock()
            .await
            .current
            .clone()
            .map(|current| RaftSnapshot {
                meta: current.meta,
                snapshot: SnapshotFile(current.file),
            }))
    }
}
