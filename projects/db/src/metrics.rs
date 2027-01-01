use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::Mutex;
use utils::sync::LockExt;

#[derive(Debug, Clone)]
pub struct Sample {
    pub ts_ms: i64,
    pub payload: String,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub samples: Vec<Sample>,
    pub next_cursor: Option<i64>,
}

fn metrics_path() -> Result<PathBuf> {
    Ok(contract::config::state_dir()?.join("metrics.db"))
}

static CONN: Mutex<Option<Connection>> = Mutex::new(None);

pub fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS samples (
            series  TEXT    NOT NULL,
            ts_ms   INTEGER NOT NULL,
            payload TEXT    NOT NULL,
            PRIMARY KEY (series, ts_ms)
        ) WITHOUT ROWID;

        CREATE TABLE IF NOT EXISTS retention (
            series     TEXT PRIMARY KEY,
            max_age_ms INTEGER
        );

        -- This host's own system-snapshot timeseries. A timeseries, so it lives
        -- here in the encrypted metrics store rather than in orca.db (config
        -- only). Local-only, never mesh-mirrored; retention (age/size/count) is
        -- enforced by hosts::host_status against this table. See host_status.rs.
        CREATE TABLE IF NOT EXISTS host_status (
            snapshot_at_unix INTEGER PRIMARY KEY,
            payload_json     TEXT    NOT NULL,
            received_at_unix INTEGER NOT NULL
        ) WITHOUT ROWID;

        CREATE INDEX IF NOT EXISTS idx_host_status_time
            ON host_status (snapshot_at_unix DESC);
        ",
    )
    .context("failed to init metrics.db schema")
}

fn open_metrics() -> Result<Connection> {
    let path = metrics_path()?;
    crate::refuse_live_path(&path)?;
    let conn = crate::open_encrypted(&path)?;
    init_schema(&conn)?;
    Ok(conn)
}

pub fn with_conn<T>(f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let mut guard = CONN.locked();
    let conn = guard.take().map_or_else(open_metrics, Ok)?;
    let result = f(&conn);
    *guard = Some(conn);
    result
}

pub fn record_on(conn: &Connection, series: &str, ts_ms: i64, payload: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO samples (series, ts_ms, payload) VALUES (?1, ?2, ?3)
         ON CONFLICT(series, ts_ms) DO UPDATE SET payload = excluded.payload",
        rusqlite::params![series, ts_ms, payload],
    )
    .context("metrics record")?;
    Ok(())
}

pub fn query_on(
    conn: &Connection,
    series: &str,
    start_ms: i64,
    end_ms: i64,
    limit: usize,
) -> Result<Page> {
    let limit = limit.clamp(1, 5000);
    let mut stmt = conn.prepare(
        "SELECT ts_ms, payload FROM samples
         WHERE series = ?1 AND ts_ms >= ?2 AND ts_ms <= ?3
         ORDER BY ts_ms DESC
         LIMIT ?4",
    )?;
    let fetch = i64::try_from(limit + 1)?;
    let rows = stmt
        .query_map(rusqlite::params![series, start_ms, end_ms, fetch], |r| {
            Ok(Sample {
                ts_ms: r.get(0)?,
                payload: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut samples = rows;
    let next_cursor = samples.get(limit).map(|boundary| boundary.ts_ms);
    samples.truncate(limit);
    Ok(Page {
        samples,
        next_cursor,
    })
}

pub fn sweep_on(conn: &Connection, series: &str, cutoff_ms: i64) -> Result<usize> {
    let n = conn.execute(
        "DELETE FROM samples WHERE series = ?1 AND ts_ms < ?2",
        rusqlite::params![series, cutoff_ms],
    )?;
    Ok(n)
}

pub fn set_retention_on(conn: &Connection, series: &str, max_age_ms: Option<i64>) -> Result<()> {
    match max_age_ms {
        Some(ms) => conn.execute(
            "INSERT INTO retention (series, max_age_ms) VALUES (?1, ?2)
             ON CONFLICT(series) DO UPDATE SET max_age_ms = excluded.max_age_ms",
            rusqlite::params![series, ms],
        )?,
        None => conn.execute(
            "DELETE FROM retention WHERE series = ?1",
            rusqlite::params![series],
        )?,
    };
    Ok(())
}

pub fn retention_on(conn: &Connection, series: &str) -> Result<Option<i64>> {
    let v = conn
        .query_row(
            "SELECT max_age_ms FROM retention WHERE series = ?1",
            rusqlite::params![series],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()
        .context("metrics retention lookup")?
        .flatten();
    Ok(v)
}

pub fn record(series: &str, ts_ms: i64, payload: &str) -> Result<()> {
    with_conn(|c| record_on(c, series, ts_ms, payload))
}

pub fn record_json<T: serde::Serialize>(series: &str, ts_ms: i64, value: &T) -> Result<()> {
    let payload = serde_json::to_string(value).context("serialize metrics sample")?;
    record(series, ts_ms, &payload)
}

pub fn query(series: &str, start_ms: i64, end_ms: i64, limit: usize) -> Result<Page> {
    with_conn(|c| query_on(c, series, start_ms, end_ms, limit))
}

pub fn sweep(series: &str, cutoff_ms: i64) -> Result<usize> {
    with_conn(|c| sweep_on(c, series, cutoff_ms))
}

pub fn set_retention(series: &str, max_age_ms: Option<i64>) -> Result<()> {
    with_conn(|c| set_retention_on(c, series, max_age_ms))
}

pub fn retention(series: &str) -> Result<Option<i64>> {
    with_conn(|c| retention_on(c, series))
}

use rusqlite::OptionalExtension as _;

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn
    }

    #[test]
    fn record_and_query_newest_first() {
        let c = mem();
        for ts in [100, 200, 300, 400] {
            record_on(&c, "system", ts, &format!("{{\"v\":{ts}}}")).unwrap();
        }
        let page = query_on(&c, "system", 0, i64::MAX, 10).unwrap();
        let got: Vec<i64> = page.samples.iter().map(|s| s.ts_ms).collect();
        assert_eq!(got, vec![400, 300, 200, 100]);
        assert!(page.next_cursor.is_none());
    }

    #[test]
    fn upsert_replaces_same_ts() {
        let c = mem();
        record_on(&c, "system", 100, "\"a\"").unwrap();
        record_on(&c, "system", 100, "\"b\"").unwrap();
        let page = query_on(&c, "system", 0, i64::MAX, 10).unwrap();
        assert_eq!(page.samples.len(), 1);
        assert_eq!(page.samples[0].payload, "\"b\"");
    }

    #[test]
    fn cursor_pages_older() {
        let c = mem();
        for ts in 1..=5 {
            record_on(&c, "system", ts * 100, "\"x\"").unwrap();
        }
        let p1 = query_on(&c, "system", 0, i64::MAX, 2).unwrap();
        assert_eq!(
            p1.samples.iter().map(|s| s.ts_ms).collect::<Vec<_>>(),
            vec![500, 400]
        );
        let cursor = p1.next_cursor.expect("more pages");
        assert_eq!(cursor, 300);
        let p2 = query_on(&c, "system", 0, cursor, 2).unwrap();
        assert_eq!(
            p2.samples.iter().map(|s| s.ts_ms).collect::<Vec<_>>(),
            vec![300, 200]
        );
    }

    #[test]
    fn series_are_isolated() {
        let c = mem();
        record_on(&c, "system", 100, "\"s\"").unwrap();
        record_on(&c, "containers", 100, "\"c\"").unwrap();
        assert_eq!(
            query_on(&c, "system", 0, i64::MAX, 10)
                .unwrap()
                .samples
                .len(),
            1
        );
        assert_eq!(
            query_on(&c, "containers", 0, i64::MAX, 10).unwrap().samples[0].payload,
            "\"c\""
        );
    }

    #[test]
    fn sweep_drops_old() {
        let c = mem();
        for ts in [100, 200, 300] {
            record_on(&c, "system", ts, "\"x\"").unwrap();
        }
        let removed = sweep_on(&c, "system", 250).unwrap();
        assert_eq!(removed, 2);
        let left: Vec<i64> = query_on(&c, "system", 0, i64::MAX, 10)
            .unwrap()
            .samples
            .iter()
            .map(|s| s.ts_ms)
            .collect();
        assert_eq!(left, vec![300]);
    }

    #[test]
    fn retention_override_roundtrip() {
        let c = mem();
        assert_eq!(retention_on(&c, "system").unwrap(), None);
        set_retention_on(&c, "system", Some(3_600_000)).unwrap();
        assert_eq!(retention_on(&c, "system").unwrap(), Some(3_600_000));
        set_retention_on(&c, "system", None).unwrap();
        assert_eq!(retention_on(&c, "system").unwrap(), None);
    }
}
