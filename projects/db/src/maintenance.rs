use anyhow::{Context, Result};
use rusqlite::Connection;

#[derive(Debug, Clone)]
pub struct TableStat {
    pub name: String,
    pub bytes: i64,
    pub rows: i64,
}

pub fn table_stats(conn: &Connection) -> Result<Vec<TableStat>> {
    let mut byte_stmt = conn
        .prepare(
            "SELECT name, SUM(pgsize) AS bytes
             FROM dbstat
             WHERE aggregate = 1
             GROUP BY name
             ORDER BY bytes DESC",
        )
        .context("prepare dbstat scan")?;
    let byte_rows = byte_stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .context("run dbstat scan")?;

    let mut out = Vec::new();
    for row in byte_rows {
        let (name, bytes) = row.context("read dbstat row")?;
        if name.starts_with("sqlite_") {
            continue;
        }
        let rows = row_count(conn, &name).unwrap_or(-1);
        out.push(TableStat { name, bytes, rows });
    }
    Ok(out)
}

fn row_count(conn: &Connection, table: &str) -> Result<i64> {
    let sql = format!("SELECT COUNT(*) FROM \"{table}\"");
    conn.query_row(&sql, [], |r| r.get::<_, i64>(0))
        .with_context(|| format!("row count for {table}"))
}

pub const SESSION_EVENTS_RETENTION_DAYS: u32 = 14;

pub const SESSION_EVENTS_RETENTION_SETTING: &str = "retention.session_events_days";

pub fn session_events_retention_days(conn: &Connection) -> u32 {
    crate::config_store::setting(conn, SESSION_EVENTS_RETENTION_SETTING)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(SESSION_EVENTS_RETENTION_DAYS)
}

pub fn sweep_session_events(conn: &Connection, days: u32) -> Result<u64> {
    let cutoff_expr = format!("strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-{days} days')");
    let sql = format!("DELETE FROM session_events WHERE timestamp < {cutoff_expr}");
    let n = conn.execute(&sql, []).context("sweep session_events")?;
    Ok(u64::try_from(n)?)
}

pub fn sweep_expired_mesh_offers(conn: &Connection) -> Result<u64> {
    let n = conn
        .execute(
            "DELETE FROM mesh_pending_offers WHERE expires_at < unixepoch('now')",
            [],
        )
        .context("sweep mesh_pending_offers")?;
    Ok(u64::try_from(n)?)
}

#[derive(Debug, Clone, Copy)]
pub struct DbSize {
    pub page_size: i64,
    pub page_count: i64,
    pub freelist_count: i64,
    pub total_bytes: i64,
    pub free_bytes: i64,
}

impl DbSize {
    #[must_use]
    pub fn free_ratio(&self) -> f64 {
        if self.total_bytes <= 0 {
            return 0.0;
        }
        lossy_ratio(self.free_bytes, self.total_bytes)
    }
}

fn lossy_ratio(numerator: i64, denominator: i64) -> f64 {
    let shift = (64 - denominator.unsigned_abs().leading_zeros()).saturating_sub(31);
    let n = i32::try_from(numerator >> shift).unwrap_or(i32::MAX);
    let d = i32::try_from(denominator >> shift).unwrap_or(i32::MAX);
    f64::from(n) / f64::from(d)
}

pub fn db_size(conn: &Connection) -> Result<DbSize> {
    let (v0, v1, v2): (
        rusqlite::types::Value,
        rusqlite::types::Value,
        rusqlite::types::Value,
    ) = conn
        .query_row(
            "SELECT page_size, page_count, freelist_count
             FROM pragma_page_size, pragma_page_count, pragma_freelist_count",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .context("read page/freelist pragmas")?;
    let coerce = |v: &rusqlite::types::Value, what: &str| -> Result<i64> {
        use rusqlite::types::Value;
        match v {
            Value::Integer(i) => Ok(*i),
            Value::Text(s) => s
                .trim()
                .parse::<i64>()
                .with_context(|| format!("parse {what} pragma value {s:?}")),
            other @ (Value::Null | Value::Real(_) | Value::Blob(_)) => {
                anyhow::bail!("unexpected {what} pragma value type: {other:?}")
            }
        }
    };
    let page_size = coerce(&v0, "page_size")?;
    let page_count = coerce(&v1, "page_count")?;
    let freelist_count = coerce(&v2, "freelist_count")?;
    Ok(DbSize {
        page_size,
        page_count,
        freelist_count,
        total_bytes: page_count * page_size,
        free_bytes: freelist_count * page_size,
    })
}

pub fn wal_checkpoint_truncate(conn: &Connection) -> Result<(i64, i64, i64)> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })
    .context("wal_checkpoint(TRUNCATE)")
}

pub fn incremental_vacuum(conn: &Connection, pages: u32) -> Result<()> {
    let sql = format!("PRAGMA incremental_vacuum({pages})");
    conn.execute_batch(&sql).context("incremental_vacuum")?;
    Ok(())
}

pub fn vacuum(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM")
        .context("vacuum")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn table_stats_returns_known_tables() {
        let conn = test_conn().unwrap();
        let stats = table_stats(&conn).expect("table_stats ok");
        assert!(!stats.is_empty(), "expected at least one table in dbstat");
        assert!(stats.iter().all(|s| !s.name.starts_with("sqlite_")));
    }

    #[test]
    fn sweep_session_events_with_no_rows_returns_zero() {
        let conn = test_conn().unwrap();
        let n = sweep_session_events(&conn, 14).expect("sweep ok");
        assert_eq!(n, 0);
    }

    #[test]
    fn sweep_session_events_removes_only_old_rows() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO session_events (id, session, timestamp, content)
             VALUES ('old', 's', '2020-01-01T00:00:00Z', 'ancient'),
                    ('new', 's', strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), 'fresh')",
            [],
        )
        .unwrap();
        let n = sweep_session_events(&conn, 14).expect("sweep ok");
        assert_eq!(n, 1);
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 1);
        let fts: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_events_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts, 1);
    }

    #[test]
    fn incremental_vacuum_and_vacuum_no_op_on_empty() {
        let conn = test_conn().unwrap();
        incremental_vacuum(&conn, 1).expect("incremental_vacuum ok");
        vacuum(&conn).expect("vacuum ok");
    }

    #[test]
    fn db_size_reports_sane_values() {
        let conn = test_conn().unwrap();
        let s = db_size(&conn).expect("db_size ok");
        assert!(s.page_size > 0, "page_size must be positive");
        assert!(s.page_count > 0, "a migrated db has pages");
        assert_eq!(s.total_bytes, s.page_count * s.page_size);
        assert_eq!(s.free_bytes, s.freelist_count * s.page_size);
        assert!((0.0..=1.0).contains(&s.free_ratio()));
    }

    #[test]
    fn wal_checkpoint_truncate_runs() {
        let conn = test_conn().unwrap();
        let (busy, _wal, _ckpt) = wal_checkpoint_truncate(&conn).expect("checkpoint ok");
        assert!(busy == 0 || busy == 1);
    }

    #[test]
    fn sweep_expired_mesh_offers_removes_only_expired() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT INTO mesh_pending_offers
               (offer_id, direction, peer_pubkey_fp, peer_hostname, peer_addr,
                peer_port, code_hash, expires_at, created_at)
             VALUES
               ('dead', 'in', 'fp', 'h', 'a', 1, 'c', unixepoch('now','-1 hour'), unixepoch('now','-2 hour')),
               ('live', 'in', 'fp', 'h', 'a', 1, 'c', unixepoch('now','+1 hour'), unixepoch('now'))",
            [],
        )
        .unwrap();
        let removed = sweep_expired_mesh_offers(&conn).expect("sweep ok");
        assert_eq!(removed, 1);
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM mesh_pending_offers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 1);
    }
}
