use crate::types::{
    Applied, LogId, Membership, RaftSnapshot, SnapshotFile, SnapshotMeta, SnapshotTable,
    StoreCommand, TypeConfig, Written, io_error,
};
use db::consistent::{Cell, ConsistentTables, RowKey, WriteOutcome};
use db::table::TableRow;
use futures_util::{Stream, TryStreamExt};
use openraft::storage::{EntryResponder, RaftSnapshotBuilder, RaftStateMachine};
use openraft::{EntryPayload, OptionalSend};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 5000;
CREATE TABLE IF NOT EXISTS raft_applied (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    log_id BLOB NOT NULL,
    membership BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS raft_sessions (
    client BLOB PRIMARY KEY,
    serial INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    touched INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS raft_sessions_touched ON raft_sessions (touched);
";

const INTERNAL: [(&str, &[&str]); 3] = [
    ("raft_applied", &["id", "log_id", "membership"]),
    ("raft_sessions", &["client", "serial", "outcome", "touched"]),
    ("raft_imported", &["name"]),
];
const CURRENT_SNAPSHOT: &str = "current-snapshot.json";
const APPLY_CHUNK: usize = 256;

#[derive(Debug, Clone)]
pub(crate) struct StateMachine {
    writer: Arc<Mutex<Writer>>,
    reader: Arc<Mutex<Connection>>,
    tables: Arc<ConsistentTables>,
}

#[derive(Debug)]
struct Writer {
    conn: Connection,
    dir: PathBuf,
    last_applied: Option<LogId>,
    membership: Membership,
    current: Option<CurrentSnapshot>,
    max_sessions: i64,
    tables: Arc<ConsistentTables>,
}

#[orca_macros::object(no_schema, verbatim)]
struct CurrentSnapshot {
    meta: SnapshotMeta,
    file: PathBuf,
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
            "SELECT log_id, membership FROM raft_applied WHERE id = 1",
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

fn sql_integer(n: u64) -> rusqlite::Result<i64> {
    i64::try_from(n).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn last_serial(
    tx: &Transaction<'_>,
    client: &[u8],
) -> anyhow::Result<Option<(i64, Vec<WriteOutcome>)>> {
    let row = tx
        .prepare_cached("SELECT serial, outcome FROM raft_sessions WHERE client = ?1")?
        .query_row([client], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))
        .optional()?;
    Ok(match row {
        Some((serial, outcome)) => Some((serial, serde_json::from_str(&outcome)?)),
        None => None,
    })
}

fn apply_command(
    tx: &Transaction<'_>,
    tables: &ConsistentTables,
    command: &StoreCommand,
    index: u64,
) -> anyhow::Result<Applied> {
    let client = command.request.client.to_be_bytes();
    let serial = sql_integer(command.request.serial)?;
    match last_serial(tx, &client)? {
        Some((last, outcomes)) if serial <= last => {
            return Ok(Applied::Written(Written::Duplicate { index, outcomes }));
        }
        None if serial > 1 => return Ok(Applied::UnknownSession),
        _ => {}
    }
    let outcomes = tables.transact(tx, &command.ops)?;
    tx.prepare_cached(
        "INSERT INTO raft_sessions (client, serial, outcome, touched) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(client) DO UPDATE SET serial = excluded.serial,
             outcome = excluded.outcome, touched = excluded.touched",
    )?
    .execute(params![
        &client[..],
        serial,
        serde_json::to_string(&outcomes)?,
        sql_integer(index)?
    ])?;
    Ok(Applied::Written(Written::Applied { index, outcomes }))
}

fn evict_stale_sessions(tx: &Transaction<'_>, max_sessions: i64) -> rusqlite::Result<usize> {
    tx.prepare_cached(
        "DELETE FROM raft_sessions WHERE client IN
         (SELECT client FROM raft_sessions ORDER BY touched DESC LIMIT -1 OFFSET ?1)",
    )?
    .execute([max_sessions])
}

impl StateMachine {
    pub(crate) fn open(
        open: &crate::node::Opener,
        dir: &Path,
        max_sessions: u32,
        tables: ConsistentTables,
    ) -> anyhow::Result<Self> {
        let conn = open()?;
        let reader = open()?;
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(db::consistent::IMPORTED)?;
        let tables = Arc::new(tables);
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
                tables: Arc::clone(&tables),
            })),
            reader: Arc::new(Mutex::new(reader)),
            tables,
        })
    }

    pub(crate) async fn read(&self, key: &RowKey) -> anyhow::Result<Option<Vec<Cell>>> {
        self.tables.read(&*self.reader.lock().await, key)
    }

    pub(crate) async fn rows(
        &self,
        table: &str,
        matching: &[(String, Cell)],
    ) -> anyhow::Result<Vec<Vec<Cell>>> {
        self.tables
            .rows(&*self.reader.lock().await, table, matching)
    }

    pub(crate) async fn import(&self) -> anyhow::Result<Vec<db::consistent::TableOp>> {
        self.tables.import(&*self.reader.lock().await)
    }

    pub(crate) async fn get<R: TableRow>(&self, key: &RowKey) -> anyhow::Result<Option<R>> {
        ConsistentTables::get(&*self.reader.lock().await, key)
    }
}

impl Writer {
    fn apply_chunk(&mut self, chunk: &mut Vec<EntryResponder<TypeConfig>>) -> io::Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction().map_err(io_error)?;
        let mut outcomes = Vec::with_capacity(chunk.len());
        let mut touched: Vec<String> = Vec::new();
        for (entry, _) in chunk.iter() {
            let index = entry.log_id.index();
            outcomes.push(match &entry.payload {
                EntryPayload::Blank => Applied::Written(Written::Applied {
                    index,
                    outcomes: Vec::new(),
                }),
                EntryPayload::Normal(command) => {
                    touched.extend(command.ops.iter().map(|op| op.table.clone()));
                    apply_command(&tx, &self.tables, command, index).map_err(io_error)?
                }
                EntryPayload::Membership(membership) => {
                    self.membership = Membership::new(Some(entry.log_id), membership.clone());
                    Applied::Written(Written::Applied {
                        index,
                        outcomes: Vec::new(),
                    })
                }
            });
            self.last_applied = Some(entry.log_id);
        }
        evict_stale_sessions(&tx, self.max_sessions).map_err(io_error)?;
        tx.execute(
            "INSERT INTO raft_applied (id, log_id, membership) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET log_id = excluded.log_id, membership = excluded.membership",
            params![
                serde_json::to_vec(&self.last_applied).map_err(io_error)?,
                serde_json::to_vec(&self.membership).map_err(io_error)?
            ],
        )
        .map_err(io_error)?;
        tx.commit().map_err(io_error)?;
        self.tables
            .applied(&self.conn, touched.iter().map(String::as_str));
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
            snapshot: SnapshotFile::Stored(current.file),
        })
    }

    fn build_snapshot(&mut self) -> io::Result<RaftSnapshot> {
        let meta = SnapshotMeta {
            last_log_id: self.last_applied,
            last_membership: self.membership.clone(),
        };
        let path = snapshot_path(&self.dir, &meta);
        let tmp = path.with_extension("tmp");
        self.export(&tmp).map_err(io_error)?;
        rename_durable(&tmp, &path)?;
        self.make_current(meta, path)
    }

    fn tables(&self) -> Vec<(&'static str, &'static [&'static str])> {
        INTERNAL
            .into_iter()
            .chain(self.tables.snapshot_tables())
            .collect()
    }

    fn export(&self, file: &Path) -> anyhow::Result<()> {
        if file.exists() {
            std::fs::remove_file(file)?;
        }
        self.conn
            .execute("ATTACH DATABASE ?1 AS snap", [file.to_string_lossy()])?;
        let copied = self.tables().into_iter().try_for_each(|(table, columns)| {
            self.conn.execute_batch(&format!(
                "CREATE TABLE snap.{table} AS SELECT {} FROM main.{table}",
                columns.join(", ")
            ))
        });
        self.conn.execute_batch("DETACH DATABASE snap")?;
        Ok(copied?)
    }

    fn restore(&mut self, incoming: &[SnapshotTable]) -> anyhow::Result<()> {
        let tables = self.tables();
        let tx = self.conn.transaction()?;
        for (table, columns) in &tables {
            let rows = incoming
                .iter()
                .find(|t| t.name == *table)
                .map(|t| t.rows.as_slice())
                .unwrap_or_default();
            tx.execute_batch(&format!("DELETE FROM main.{table}"))?;
            let insert = format!(
                "INSERT INTO main.{table} ({}) VALUES ({})",
                columns.join(", "),
                (1..=columns.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            for row in rows
                .iter()
                .filter(|row| row.len() == columns.len() && self.tables.admits(&tx, table, row))
            {
                tx.prepare_cached(&insert)?
                    .execute(rusqlite::params_from_iter(
                        row.iter().cloned().map(rusqlite::types::Value::from),
                    ))?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn install_snapshot(&mut self, meta: &SnapshotMeta, incoming: &SnapshotFile) -> io::Result<()> {
        let SnapshotFile::Received(bytes) = incoming else {
            return Err(io_error("a stored snapshot is never installed"));
        };
        let tables: Vec<SnapshotTable> = serde_json::from_slice(bytes).map_err(io_error)?;
        self.restore(&tables).map_err(io_error)?;
        self.tables.applied(&self.conn, self.tables.names());
        self.last_applied = meta.last_log_id;
        self.membership.clone_from(&meta.last_membership);
        let path = snapshot_path(&self.dir, meta);
        let tmp = path.with_extension("tmp");
        self.export(&tmp).map_err(io_error)?;
        rename_durable(&tmp, &path)?;
        self.make_current(meta.clone(), path).map(drop)
    }
}

impl StateMachine {
    pub(crate) async fn wire(&self, snapshot: &SnapshotFile) -> anyhow::Result<Vec<u8>> {
        let path = match snapshot {
            SnapshotFile::Received(bytes) => return Ok(bytes.to_vec()),
            SnapshotFile::Stored(path) => path,
        };
        let writer = self.writer.lock().await;
        let conn = &writer.conn;
        conn.execute("ATTACH DATABASE ?1 AS snap", [path.to_string_lossy()])?;
        let read = writer
            .tables()
            .into_iter()
            .map(|(table, columns)| {
                let rows = conn
                    .prepare(&format!("SELECT {} FROM snap.{table}", columns.join(", ")))?
                    .query_map([], |row| {
                        (0..columns.len())
                            .map(|i| row.get::<_, rusqlite::types::Value>(i).map(Cell::from))
                            .collect::<rusqlite::Result<Vec<_>>>()
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(SnapshotTable {
                    name: table.to_owned(),
                    rows,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>();
        conn.execute_batch("DETACH DATABASE snap")?;
        drop(writer);
        Ok(serde_json::to_vec(&read?)?)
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
        self.writer.lock().await.install_snapshot(meta, &snapshot)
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
                snapshot: SnapshotFile::Stored(current.file),
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::ProbeEntry;
    use crate::types::RequestId;
    use anyhow::Context;
    use db::consistent::TableOp;

    fn command(client: u64, serial: u64) -> anyhow::Result<StoreCommand> {
        Ok(StoreCommand {
            request: RequestId { client, serial },
            ops: vec![TableOp::insert_unique(&ProbeEntry::new(
                format!("{client}"),
                format!("{serial}"),
            ))?],
        })
    }

    fn written(index: u64, outcome: WriteOutcome) -> Applied {
        Applied::Written(Written::Applied {
            index,
            outcomes: vec![outcome],
        })
    }

    #[test]
    fn retried_serial_replays_its_outcome_and_unknown_session_is_refused() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let tables = ConsistentTables::default().with(&crate::probe::PROBE);
        let db = dir.path().join("state.db");
        Connection::open(&db)?.execute_batch(crate::probe::SCHEMA)?;
        let open: crate::node::Opener = Arc::new(move || Ok(Connection::open(&db)?));
        let mut writer = StateMachine::open(&open, dir.path(), 16, tables.clone())?;
        let state = Arc::get_mut(&mut writer.writer)
            .context("state machine shared")?
            .get_mut();
        let tx = state.conn.transaction()?;
        assert_eq!(
            apply_command(&tx, &tables, &command(1, 1)?, 10)?,
            written(10, WriteOutcome::Applied)
        );
        assert_eq!(
            apply_command(&tx, &tables, &command(1, 1)?, 11)?,
            Applied::Written(Written::Duplicate {
                index: 11,
                outcomes: vec![WriteOutcome::Applied]
            })
        );
        assert_eq!(
            apply_command(&tx, &tables, &command(1, 2)?, 12)?,
            written(12, WriteOutcome::Conflict)
        );
        assert_eq!(
            apply_command(&tx, &tables, &command(2, 5)?, 13)?,
            Applied::UnknownSession
        );
        let key = RowKey::of::<ProbeEntry, _>(&"2")?;
        assert_eq!(tables.read(&tx, &key)?, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_snapshot_at_rest_is_sealed_with_the_host_key() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("orca.db");
        let open: crate::node::Opener =
            Arc::new(move || db::testing::unmigrated_encrypted_conn(&db));
        open()?.execute_batch(crate::probe::SCHEMA)?;
        let tables = ConsistentTables::default().with(&crate::probe::PROBE);
        let state = StateMachine::open(&open, dir.path(), 16, tables.clone())?;
        let mut writer = state.writer.lock().await;
        let tx = writer.conn.transaction()?;
        apply_command(&tx, &tables, &command(1, 1)?, 1)?;
        tx.commit()?;
        drop(writer);
        let snapshot = state.writer.lock().await.build_snapshot()?;
        let SnapshotFile::Stored(file) = &snapshot.snapshot else {
            anyhow::bail!("a built snapshot is stored");
        };
        let plain = Connection::open(file)?;
        assert!(
            plain
                .query_row("SELECT count(*) FROM probe_entries", [], |r| r
                    .get::<_, i64>(0))
                .is_err()
        );
        let wire: Vec<SnapshotTable> =
            serde_json::from_slice(&state.wire(&snapshot.snapshot).await?)?;
        let probe = wire
            .iter()
            .find(|t| t.name == "probe_entries")
            .context("probe table in snapshot")?;
        assert_eq!(probe.rows.len(), 1);
        Ok(())
    }
}
