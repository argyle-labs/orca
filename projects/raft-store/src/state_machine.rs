use crate::types::{
    Applied, LogId, Membership, RaftSnapshot, RequestId, SnapshotFile, SnapshotMeta, SnapshotTable,
    StoreCommand, TypeConfig, Written, io_error,
};
use db::consistent::{Cell, ConsistentTables, RowKey, WriteOutcome};
use db::table::TableRow;
use futures_util::{Stream, TryStreamExt};
use openraft::storage::{EntryResponder, RaftSnapshotBuilder, RaftStateMachine};
use openraft::{EntryPayload, OptionalSend};
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

const SCHEMA: &str = "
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

const SESSIONS: &str = "raft_sessions";
const INTERNAL: [(&str, &[&str]); 3] = [
    (SESSIONS, &["client", "serial", "outcome", "touched"]),
    ("raft_imported", &["name"]),
    ("raft_tombstones", &["name", "key"]),
];
const SESSION_KEY_BYTES: usize = 24;
const CURRENT_SNAPSHOT: &str = "current-snapshot.json";
const APPLY_CHUNK: usize = 256;
const SNAPSHOT_BATCH: i64 = 512;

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

fn write_applied(
    conn: &Connection,
    last_applied: Option<&LogId>,
    membership: &Membership,
) -> anyhow::Result<()> {
    conn.prepare_cached(
        "INSERT INTO raft_applied (id, log_id, membership) VALUES (1, ?1, ?2)
         ON CONFLICT(id) DO UPDATE SET log_id = excluded.log_id, membership = excluded.membership",
    )?
    .execute(params![
        serde_json::to_vec(&last_applied)?,
        serde_json::to_vec(membership)?
    ])?;
    Ok(())
}

fn a_session(cells: &[Cell]) -> bool {
    match cells {
        [
            Cell::Blob(client),
            Cell::Integer(serial),
            Cell::Text(outcome),
            Cell::Integer(_),
        ] => {
            client.len() == SESSION_KEY_BYTES
                && *serial >= 0
                && serde_json::from_str::<Vec<WriteOutcome>>(outcome).is_ok()
        }
        _ => false,
    }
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
    let RequestId {
        via,
        owner,
        client,
        serial,
    } = command.request;
    let client = [via.to_be_bytes(), owner.to_be_bytes(), client.to_be_bytes()].concat();
    let serial = sql_integer(serial)?;
    match last_serial(tx, &client)? {
        Some((last, outcomes)) if serial <= last => {
            return Ok(Applied::Written(Written::Duplicate { index, outcomes }));
        }
        Some((last, _)) if serial > last.saturating_add(1) => return Ok(Applied::Rejected),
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

fn is_fatal(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(failure, _)) if matches!(
                failure.code,
                ErrorCode::SystemIoFailure
                    | ErrorCode::DiskFull
                    | ErrorCode::CannotOpen
                    | ErrorCode::DatabaseCorrupt
                    | ErrorCode::NotADatabase
                    | ErrorCode::OutOfMemory
                    | ErrorCode::ReadOnly
                    | ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::PermissionDenied
                    | ErrorCode::FileLockingProtocolFailed
                    | ErrorCode::InternalMalfunction
            )
        )
    })
}

fn evict_stale_sessions(tx: &Connection, max_sessions: i64) -> rusqlite::Result<usize> {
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
        let mut conn = open()?;
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        let reader = open()?;
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(db::consistent::IMPORTED)?;
        conn.execute_batch(db::consistent::TOMBSTONES)?;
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

    pub(crate) fn node_only_read(&self, table: &str) -> bool {
        self.tables.node_only_read(table)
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

    pub(crate) async fn validate(&self, command: &StoreCommand) -> anyhow::Result<()> {
        anyhow::ensure!(
            i64::try_from(command.request.serial).is_ok(),
            "serial {} is out of range",
            command.request.serial
        );
        let reader = self.reader.lock().await;
        command
            .ops
            .iter()
            .try_for_each(|op| self.tables.validate(&reader, op))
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
                    match apply_command(&tx, &self.tables, command, index) {
                        Ok(applied) => {
                            touched.extend(command.ops.iter().map(|op| op.table.clone()));
                            applied
                        }
                        Err(error) if is_fatal(&error) => return Err(io_error(format!("{error:#}"))),
                        Err(error) => {
                            tracing::warn!(error = %format!("{error:#}"), %command, "[raft] command rejected");
                            Applied::Rejected
                        }
                    }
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
        write_applied(&tx, self.last_applied.as_ref(), &self.membership).map_err(io_error)?;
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
        self.export(&tmp).map_err(io_error)?;
        rename_durable(&tmp, &path)?;
        self.make_current(meta, path)
    }

    fn tables(&self) -> Vec<(&'static str, &'static [&'static str])> {
        snapshot_tables(&self.tables)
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

    fn attached<T>(
        conn: &Connection,
        file: &Path,
        work: impl FnOnce(&Connection) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        conn.execute("ATTACH DATABASE ?1 AS snap", [file.to_string_lossy()])?;
        let done = work(conn);
        conn.execute_batch("DETACH DATABASE snap")?;
        done
    }

    fn replace_from_snap(
        &self,
        conn: &Connection,
        meta: &SnapshotMeta,
        keep_local: bool,
    ) -> anyhow::Result<()> {
        let mut rejected = 0_usize;
        for (table, columns) in self.tables() {
            let list = columns.join(", ");
            let kept = keep_local && table != SESSIONS;
            if kept {
                conn.execute_batch(&format!(
                    "CREATE TEMP TABLE local_{table} AS SELECT {list} FROM main.{table}"
                ))?;
            }
            conn.execute_batch(&format!("DELETE FROM main.{table}"))?;
            let insert = format!(
                "INSERT INTO main.{table} ({list}) VALUES ({})",
                (1..=columns.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let mut read = conn.prepare(&format!("SELECT {list} FROM snap.{table}"))?;
            let mut rows = read.query([])?;
            while let Some(row) = rows.next()? {
                let cells = (0..columns.len())
                    .map(|i| row.get::<_, rusqlite::types::Value>(i).map(Cell::from))
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let admitted = if table == SESSIONS {
                    a_session(&cells)
                } else {
                    self.tables.admits(conn, table, &cells)
                };
                if admitted {
                    conn.prepare_cached(&insert)?
                        .execute(rusqlite::params_from_iter(
                            cells.into_iter().map(rusqlite::types::Value::from),
                        ))?;
                } else {
                    rejected += 1;
                }
            }
            if kept {
                conn.execute_batch(&format!(
                    "INSERT OR IGNORE INTO main.{table} ({list}) SELECT {list} FROM temp.local_{table};
                     DROP TABLE temp.local_{table}"
                ))?;
            }
        }
        anyhow::ensure!(rejected == 0, "the snapshot holds {rejected} rejected rows");
        evict_stale_sessions(conn, self.max_sessions)?;
        write_applied(conn, meta.last_log_id.as_ref(), &meta.last_membership)
    }

    fn restore(&self, file: &Path, meta: &SnapshotMeta, keep_local: bool) -> anyhow::Result<()> {
        Self::attached(&self.conn, file, |conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            match self.replace_from_snap(conn, meta, keep_local) {
                Ok(()) => Ok(conn.execute_batch("COMMIT")?),
                Err(e) => {
                    conn.execute_batch("ROLLBACK")?;
                    Err(e)
                }
            }
        })
    }

    fn install_snapshot(&mut self, meta: &SnapshotMeta, incoming: &Path) -> io::Result<()> {
        self.restore(incoming, meta, self.last_applied.is_none())
            .map_err(io_error)?;
        self.tables.applied(&self.conn, self.tables.names());
        self.last_applied = meta.last_log_id;
        self.membership.clone_from(&meta.last_membership);
        let path = snapshot_path(&self.dir, meta);
        rename_durable(incoming, &path)?;
        self.make_current(meta.clone(), path).map(drop)
    }

    fn stage_begin(&self, file: &Path) -> anyhow::Result<()> {
        if file.exists() {
            std::fs::remove_file(file)?;
        }
        Self::attached(&self.conn, file, |conn| {
            self.tables().into_iter().try_for_each(|(table, columns)| {
                Ok(conn.execute_batch(&format!(
                    "CREATE TABLE snap.{table} AS SELECT {} FROM main.{table} WHERE 0",
                    columns.join(", ")
                ))?)
            })
        })
    }

    fn stage_rows(&self, file: &Path, batch: &SnapshotTable) -> anyhow::Result<()> {
        let columns = self
            .tables()
            .into_iter()
            .find(|(table, _)| *table == batch.name)
            .map(|(_, columns)| columns)
            .ok_or_else(|| anyhow::anyhow!("snapshot names unknown table {}", batch.name))?;
        let insert = format!(
            "INSERT INTO snap.{} ({}) VALUES ({})",
            batch.name,
            columns.join(", "),
            (1..=columns.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        Self::attached(&self.conn, file, |conn| {
            let batched = conn.unchecked_transaction()?;
            for row in &batch.rows {
                anyhow::ensure!(
                    row.len() == columns.len(),
                    "a {} snapshot row holds {} cells, not {}",
                    batch.name,
                    row.len(),
                    columns.len()
                );
                conn.prepare_cached(&insert)?
                    .execute(rusqlite::params_from_iter(
                        row.iter().cloned().map(rusqlite::types::Value::from),
                    ))?;
            }
            Ok(batched.commit()?)
        })
    }
}

fn snapshot_tables(tables: &ConsistentTables) -> Vec<(&'static str, &'static [&'static str])> {
    INTERNAL
        .into_iter()
        .chain(tables.snapshot_tables())
        .collect()
}

fn read_batch(
    conn: &Connection,
    tables: &[(&'static str, &'static [&'static str])],
    file: &Path,
    table: usize,
    after: i64,
) -> anyhow::Result<Option<(SnapshotTable, usize, i64)>> {
    Writer::attached(conn, file, |conn| {
        for (at, (name, columns)) in tables.iter().enumerate().skip(table) {
            let from = if at == table { after } else { 0 };
            let mut read = conn.prepare(&format!(
                "SELECT rowid, {} FROM snap.{name} WHERE rowid > ?1 ORDER BY rowid LIMIT ?2",
                columns.join(", ")
            ))?;
            let mut rows = read.query(params![from, SNAPSHOT_BATCH])?;
            let mut batch = Vec::new();
            let mut last = from;
            while let Some(row) = rows.next()? {
                last = row.get(0)?;
                batch.push(
                    (1..=columns.len())
                        .map(|i| row.get::<_, rusqlite::types::Value>(i).map(Cell::from))
                        .collect::<rusqlite::Result<Vec<_>>>()?,
                );
            }
            if !batch.is_empty() {
                let next = SnapshotTable {
                    name: (*name).to_owned(),
                    rows: batch,
                };
                return Ok(Some((next, at, last)));
            }
        }
        Ok(None)
    })
}

impl StateMachine {
    pub(crate) async fn stage_begin(&self, file: &Path) -> anyhow::Result<()> {
        self.writer.lock().await.stage_begin(file)
    }

    pub(crate) async fn stage_rows(
        &self,
        file: &Path,
        batch: &SnapshotTable,
    ) -> anyhow::Result<()> {
        self.writer.lock().await.stage_rows(file, batch)
    }

    pub(crate) async fn batch(
        &self,
        file: &Path,
        table: usize,
        after: i64,
    ) -> anyhow::Result<Option<(SnapshotTable, usize, i64)>> {
        read_batch(
            &*self.reader.lock().await,
            &snapshot_tables(&self.tables),
            file,
            table,
            after,
        )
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
    use crate::probe::ProbeEntry;
    use anyhow::Context;
    use db::consistent::TableOp;

    fn command(client: u64, serial: u64) -> anyhow::Result<StoreCommand> {
        owned(0, client, serial)
    }

    fn owned(owner: u64, client: u64, serial: u64) -> anyhow::Result<StoreCommand> {
        Ok(StoreCommand {
            request: RequestId {
                via: 0,
                owner,
                client,
                serial,
            },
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
        assert_eq!(
            apply_command(&tx, &tables, &command(1, 4)?, 14)?,
            Applied::Rejected
        );
        assert_eq!(
            apply_command(&tx, &tables, &owned(9, 1, 1)?, 15)?,
            written(15, WriteOutcome::Conflict)
        );
        Ok(())
    }

    #[test]
    fn an_apply_takes_the_write_lock_before_it_reads() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("state.db");
        let other = Connection::open(&db)?;
        other.execute_batch(crate::probe::SCHEMA)?;
        other.busy_timeout(std::time::Duration::ZERO)?;
        let open: crate::node::Opener = Arc::new(move || Ok(Connection::open(&db)?));
        let mut state = StateMachine::open(&open, dir.path(), 16, ConsistentTables::default())?;
        let writer = Arc::get_mut(&mut state.writer)
            .context("state machine shared")?
            .get_mut();
        let apply = writer.conn.transaction()?;
        assert!(other.execute_batch("BEGIN IMMEDIATE").is_err());
        drop(apply);
        Ok(other.execute_batch("BEGIN IMMEDIATE")?)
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
        let count = |plain: Connection| {
            plain.query_row("SELECT count(*) FROM probe_entries", [], |r| {
                r.get::<_, i64>(0)
            })
        };
        let unreadable = |file: &Path| Connection::open(file).and_then(count);
        let file = &snapshot.snapshot.0;
        assert!(unreadable(file).is_err());
        let mut sent = Vec::new();
        let (mut table, mut after) = (0, 0);
        while let Some((batch, at, last)) = state.batch(file, table, after).await? {
            (table, after) = (at, last);
            sent.push(batch);
        }
        let probe = sent
            .iter()
            .find(|t| t.name == "probe_entries")
            .context("probe rows in the snapshot")?;
        assert_eq!(probe.rows.len(), 1);
        let staged = dir.path().join("staged.db");
        state.stage_begin(&staged).await?;
        let mut torn = probe.clone();
        torn.rows.push(Vec::new());
        assert!(state.stage_rows(&staged, &torn).await.is_err());
        assert!(state.batch(&staged, 0, 0).await?.is_none());
        for batch in &sent {
            state.stage_rows(&staged, batch).await?;
        }
        assert!(unreadable(&staged).is_err());
        assert!(state.batch(&staged, 0, 0).await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn opening_the_store_keeps_the_journal_mode_of_the_database_it_shares()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("state.db");
        let mode = |conn: &Connection| -> rusqlite::Result<String> {
            conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))
        };
        let shared = Connection::open(&db)?;
        shared.execute_batch(crate::probe::SCHEMA)?;
        let before = mode(&shared)?;
        let open: crate::node::Opener = Arc::new(move || Ok(Connection::open(&db)?));
        let tables = ConsistentTables::default().with(&crate::probe::PROBE);
        let _store = StateMachine::open(&open, dir.path(), 16, tables)?;
        assert_eq!(mode(&shared)?, before);
        Ok(())
    }

    async fn stage_all(
        target: &StateMachine,
        staged: &Path,
        rows: &[SnapshotTable],
    ) -> anyhow::Result<()> {
        target.stage_begin(staged).await?;
        for batch in rows {
            target.stage_rows(staged, batch).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_installed_snapshot_owns_its_applied_state_keeps_pre_raft_rows_and_refuses_bad_rows()
    -> anyhow::Result<()> {
        let tables = ConsistentTables::default().with(&crate::probe::PROBE);
        let open_in = |dir: &Path| -> anyhow::Result<StateMachine> {
            let db = dir.join("state.db");
            Connection::open(&db)?.execute_batch(crate::probe::SCHEMA)?;
            let open: crate::node::Opener = Arc::new(move || Ok(Connection::open(&db)?));
            StateMachine::open(&open, dir, 16, tables.clone())
        };
        let (from, to) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let source = open_in(from.path())?;
        let mut writer = source.writer.lock().await;
        let tx = writer.conn.transaction()?;
        apply_command(&tx, &tables, &command(1, 1)?, 1)?;
        tx.commit()?;
        writer.last_applied = Some(openraft::testing::log_id::<TypeConfig>(1, 1, 1));
        let snapshot = writer.build_snapshot()?;
        drop(writer);
        let mut sent = Vec::new();
        let (mut table, mut after) = (0, 0);
        while let Some((batch, at, last)) = source.batch(&snapshot.snapshot.0, table, after).await?
        {
            (table, after) = (at, last);
            sent.push(batch);
        }
        let target = open_in(to.path())?;
        let staged = to.path().join("incoming.db");
        let short = SnapshotTable {
            name: "probe_entries".to_owned(),
            rows: vec![vec![Cell::Text("k".to_owned())]],
        };
        assert!(stage_all(&target, &staged, &[short]).await.is_err());
        let forged = SnapshotTable {
            name: SESSIONS.to_owned(),
            rows: vec![vec![
                Cell::Blob(vec![1]),
                Cell::Integer(1),
                Cell::Text("[]".to_owned()),
                Cell::Integer(1),
            ]],
        };
        stage_all(&target, &staged, &[sent.clone(), vec![forged]].concat()).await?;
        let mut writer = target.writer.lock().await;
        writer.conn.execute(
            "INSERT INTO probe_entries (key, value) VALUES ('local-only', 'kept')",
            [],
        )?;
        assert!(writer.install_snapshot(&snapshot.meta, &staged).is_err());
        drop(writer);
        stage_all(&target, &staged, &sent).await?;
        let mut writer = target.writer.lock().await;
        writer.install_snapshot(&snapshot.meta, &staged)?;
        assert_eq!(read_applied(&writer.conn)?.0, snapshot.meta.last_log_id);
        let kept: String = writer.conn.query_row(
            "SELECT value FROM probe_entries WHERE key = 'local-only'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(kept, "kept");
        drop(writer);
        let key = RowKey::of::<ProbeEntry, _>(&"1")?;
        assert!(target.read(&key).await?.is_some());
        Ok(())
    }
}
