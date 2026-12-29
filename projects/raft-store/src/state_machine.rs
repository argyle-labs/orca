use crate::types::{
    Applied, LogId, Membership, RaftSnapshot, SnapshotFile, SnapshotMeta, StoreCommand, StoreOp,
    TypeConfig, Written, io_error,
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
    max_sessions: i64,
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

fn write_json_durable<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    utils::atomic::write(path, &serde_json::to_vec(value).map_err(io_error)?).map_err(io_error)
}

fn rename_durable(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::File::open(from)?.sync_all()?;
    std::fs::rename(from, to)?;
    let dir = to
        .parent()
        .ok_or_else(|| io_error("snapshot path has no parent"))?;
    utils::atomic::fsync_dir(dir).map_err(io_error)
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

fn last_serial(tx: &Transaction<'_>, client: &[u8]) -> rusqlite::Result<Option<i64>> {
    tx.prepare_cached("SELECT serial FROM sessions WHERE client = ?1")?
        .query_row([client], |row| row.get(0))
        .optional()
}

fn apply_command(
    tx: &Transaction<'_>,
    command: &StoreCommand,
    index: u64,
) -> rusqlite::Result<Applied> {
    let client = command.request.client.to_be_bytes();
    let serial = sql_integer(command.request.serial)?;
    match last_serial(tx, &client)? {
        Some(last) if serial <= last => return Ok(Applied::Written(Written::Duplicate { index })),
        None if serial > 1 => return Ok(Applied::UnknownSession),
        _ => {}
    }
    apply_op(tx, &command.op)?;
    tx.prepare_cached(
        "INSERT INTO sessions (client, serial, touched) VALUES (?1, ?2, ?3)
         ON CONFLICT(client) DO UPDATE SET serial = excluded.serial, touched = excluded.touched",
    )?
    .execute(params![&client[..], serial, sql_integer(index)?])?;
    Ok(Applied::Written(Written::Applied { index }))
}

fn evict_stale_sessions(tx: &Transaction<'_>, max_sessions: i64) -> rusqlite::Result<usize> {
    tx.prepare_cached(
        "DELETE FROM sessions WHERE client IN
         (SELECT client FROM sessions ORDER BY touched DESC LIMIT -1 OFFSET ?1)",
    )?
    .execute([max_sessions])
}

impl StateMachine {
    pub(crate) fn open(dir: &Path, max_sessions: u32) -> anyhow::Result<Self> {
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
                max_sessions: i64::from(max_sessions),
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
        let mut outcomes = Vec::with_capacity(chunk.len());
        for (entry, _) in chunk.iter() {
            let index = entry.log_id.index();
            outcomes.push(match &entry.payload {
                EntryPayload::Blank => Applied::Written(Written::Applied { index }),
                EntryPayload::Normal(command) => {
                    apply_command(&tx, command, index).map_err(io_error)?
                }
                EntryPayload::Membership(membership) => {
                    self.membership = Membership::new(Some(entry.log_id), membership.clone());
                    Applied::Written(Written::Applied { index })
                }
            });
            self.last_applied = Some(entry.log_id);
        }
        evict_stale_sessions(&tx, self.max_sessions).map_err(io_error)?;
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
        for ((_, responder), outcome) in chunk.drain(..).zip(outcomes) {
            if let Some(responder) = responder {
                responder.send(outcome);
            }
        }
        Ok(())
    }

    fn make_current(&mut self, meta: SnapshotMeta, file: PathBuf) -> io::Result<RaftSnapshot> {
        let current = CurrentSnapshot { meta, file };
        write_json_durable(&self.dir.join(CURRENT_SNAPSHOT), &current)?;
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
        rename_durable(&tmp, &path)?;
        self.make_current(meta, path)
    }

    fn install_snapshot(&mut self, meta: &SnapshotMeta, incoming: &Path) -> io::Result<()> {
        self.conn
            .restore(MAIN_DB, incoming, no_progress())
            .map_err(io_error)?;
        let path = snapshot_path(&self.dir, meta);
        rename_durable(incoming, &path)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RequestId;
    use anyhow::Context;

    fn command(client: u64, serial: u64) -> StoreCommand {
        StoreCommand {
            request: RequestId { client, serial },
            op: StoreOp::Put {
                key: format!("{client}"),
                value: format!("{serial}"),
            },
        }
    }

    #[test]
    fn retried_serial_is_reported_as_duplicate_and_unknown_session_is_refused() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let mut writer = StateMachine::open(dir.path(), 16)?;
        let state = Arc::get_mut(&mut writer.writer)
            .context("state machine shared")?
            .get_mut();
        let tx = state.conn.transaction()?;
        assert_eq!(
            apply_command(&tx, &command(1, 1), 10)?,
            Applied::Written(Written::Applied { index: 10 })
        );
        assert_eq!(
            apply_command(&tx, &command(1, 1), 11)?,
            Applied::Written(Written::Duplicate { index: 11 })
        );
        assert_eq!(
            apply_command(&tx, &command(1, 2), 12)?,
            Applied::Written(Written::Applied { index: 12 })
        );
        assert_eq!(
            apply_command(&tx, &command(2, 5), 13)?,
            Applied::UnknownSession
        );
        let unknown: Option<String> = tx
            .query_row("SELECT value FROM kv WHERE key = '2'", [], |row| row.get(0))
            .optional()?;
        assert_eq!(unknown, None);
        Ok(())
    }
}
