use crate::types::{LogId, RaftLogEntry, TypeConfig, Vote, io_error};
use openraft::OptionalSend;
use openraft::storage::{IOFlushed, LogState, RaftLogReader, RaftLogStorage};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::io;
use std::ops::{Bound, RangeBounds};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Mutex;

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
CREATE TABLE IF NOT EXISTS log (idx INTEGER PRIMARY KEY, entry BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS meta (name TEXT PRIMARY KEY, value BLOB NOT NULL);
";

const VOTE: &str = "vote";
const COMMITTED: &str = "committed";
const PURGED: &str = "purged";

#[derive(Debug, Clone)]
pub(crate) struct LogStore {
    conn: Arc<Mutex<Connection>>,
}

impl LogStore {
    pub(crate) fn open(path: &Path) -> anyhow::Result<Self> {
        db::refuse_live_path(path)?;
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }
}

fn sql_index(index: u64) -> i64 {
    i64::try_from(index).unwrap_or(i64::MAX)
}

fn index_range(range: &impl RangeBounds<u64>) -> (i64, i64) {
    let start = match range.start_bound() {
        Bound::Included(i) => sql_index(*i),
        Bound::Excluded(i) => sql_index(*i).saturating_add(1),
        Bound::Unbounded => 0,
    };
    let end = match range.end_bound() {
        Bound::Included(i) => sql_index(*i),
        Bound::Excluded(i) => sql_index(*i).saturating_sub(1),
        Bound::Unbounded => i64::MAX,
    };
    (start, end)
}

fn read_meta<T: DeserializeOwned>(conn: &Connection, name: &str) -> io::Result<Option<T>> {
    conn.query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| {
        row.get::<_, Vec<u8>>(0)
    })
    .optional()
    .map_err(io_error)?
    .map(|bytes| serde_json::from_slice(&bytes).map_err(io_error))
    .transpose()
}

fn write_meta<T: Serialize>(conn: &Connection, name: &str, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io_error)?;
    conn.execute(
        "INSERT INTO meta (name, value) VALUES (?1, ?2)
         ON CONFLICT(name) DO UPDATE SET value = excluded.value",
        params![name, bytes],
    )
    .map_err(io_error)?;
    Ok(())
}

fn decode_entry(bytes: &[u8]) -> io::Result<RaftLogEntry> {
    serde_json::from_slice(bytes).map_err(io_error)
}

fn append_entries(
    conn: &mut Connection,
    entries: impl IntoIterator<Item = RaftLogEntry>,
) -> io::Result<()> {
    let tx = conn.transaction().map_err(io_error)?;
    {
        let mut insert = tx
            .prepare_cached("INSERT OR REPLACE INTO log (idx, entry) VALUES (?1, ?2)")
            .map_err(io_error)?;
        for entry in entries {
            let bytes = serde_json::to_vec(&entry).map_err(io_error)?;
            insert
                .execute(params![sql_index(entry.log_id.index()), bytes])
                .map_err(io_error)?;
        }
    }
    tx.commit().map_err(io_error)
}

fn select_entries(conn: &Connection, (start, end): (i64, i64)) -> io::Result<Vec<RaftLogEntry>> {
    let mut select = conn
        .prepare_cached("SELECT entry FROM log WHERE idx >= ?1 AND idx <= ?2 ORDER BY idx")
        .map_err(io_error)?;
    let rows = select
        .query_map(params![start, end], |row| row.get::<_, Vec<u8>>(0))
        .map_err(io_error)?;
    rows.map(|row| decode_entry(&row.map_err(io_error)?))
        .collect()
}

fn purge_through(conn: &mut Connection, log_id: &LogId) -> io::Result<()> {
    let tx = conn.transaction().map_err(io_error)?;
    write_meta(&tx, PURGED, log_id)?;
    tx.execute(
        "DELETE FROM log WHERE idx <= ?1",
        [sql_index(log_id.index())],
    )
    .map_err(io_error)?;
    tx.commit().map_err(io_error)
}

impl RaftLogReader<TypeConfig> for LogStore {
    async fn try_get_log_entries<RB: RangeBounds<u64> + Clone + Debug + OptionalSend>(
        &mut self,
        range: RB,
    ) -> io::Result<Vec<RaftLogEntry>> {
        select_entries(&*self.conn.lock().await, index_range(&range))
    }

    async fn read_vote(&mut self) -> io::Result<Option<Vote>> {
        read_meta(&*self.conn.lock().await, VOTE)
    }
}

impl RaftLogStorage<TypeConfig> for LogStore {
    type LogReader = Self;

    async fn get_log_state(&mut self) -> io::Result<LogState<TypeConfig>> {
        let conn = self.conn.lock().await;
        let purged: Option<LogId> = read_meta(&conn, PURGED)?;
        let last = conn
            .query_row(
                "SELECT entry FROM log ORDER BY idx DESC LIMIT 1",
                [],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(io_error)?;
        drop(conn);
        let last_log_id = match last {
            Some(bytes) => Some(decode_entry(&bytes)?.log_id),
            None => purged,
        };
        Ok(LogState {
            last_purged_log_id: purged,
            last_log_id,
        })
    }

    fn get_log_reader(&mut self) -> impl Future<Output = Self::LogReader> {
        std::future::ready(self.clone())
    }

    async fn save_vote(&mut self, vote: &Vote) -> io::Result<()> {
        write_meta(&*self.conn.lock().await, VOTE, vote)
    }

    async fn save_committed(&mut self, committed: Option<LogId>) -> io::Result<()> {
        write_meta(&*self.conn.lock().await, COMMITTED, &committed)
    }

    async fn read_committed(&mut self) -> io::Result<Option<LogId>> {
        Ok(read_meta::<Option<LogId>>(&*self.conn.lock().await, COMMITTED)?.flatten())
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<TypeConfig>) -> io::Result<()>
    where
        I: IntoIterator<Item = RaftLogEntry> + OptionalSend,
        I::IntoIter: OptionalSend,
    {
        append_entries(&mut *self.conn.lock().await, entries)?;
        callback.io_completed(Ok(()));
        Ok(())
    }

    async fn truncate_after(&mut self, last_log_id: Option<LogId>) -> io::Result<()> {
        let start = last_log_id.map_or(0, |log_id| sql_index(log_id.index()).saturating_add(1));
        self.conn
            .lock()
            .await
            .execute("DELETE FROM log WHERE idx >= ?1", [start])
            .map_err(io_error)?;
        Ok(())
    }

    async fn purge(&mut self, log_id: LogId) -> io::Result<()> {
        purge_through(&mut *self.conn.lock().await, &log_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_outside_the_temp_dir_is_refused() {
        assert!(LogStore::open(Path::new("/var/orca-live/raft/log.db")).is_err());
    }
}
