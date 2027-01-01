use anyhow::Result;
use rusqlite::{Connection, params};

pub const MAX_ROWS: i64 = 2880;

const DEFAULT_RETENTION_SECS: i64 = 86_400;

const DEFAULT_MAX_BYTES: Option<i64> = Some(25 * 1024 * 1024);

const DEFAULT_MAX_ROWS: i64 = MAX_ROWS;

#[derive(Debug, Clone, Copy)]
pub struct RetentionPolicy {
    pub age_secs: i64,
    pub max_bytes: Option<i64>,
    pub max_rows: i64,
}

fn parse_i64_json(json: &str) -> Option<i64> {
    json.trim_matches('"')
        .parse::<i64>()
        .ok()
        .filter(|&v| v >= 0)
}

fn parse_mb_to_bytes(json: &str) -> Option<i64> {
    parse_non_negative(json)
        .filter(|mb| mb.is_finite())
        .map(|mb| scale_saturating(mb, 1_048_576))
}

fn parse_non_negative(json: &str) -> Option<f64> {
    json.trim_matches('"')
        .parse::<f64>()
        .ok()
        .filter(|v| !v.is_nan() && *v >= 0.0)
}

fn scale_saturating(value: f64, unit: i64) -> i64 {
    if value.is_infinite() {
        return i64::MAX;
    }
    let fixed = format!("{value:.12}");
    let (whole, frac) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let Ok(whole) = whole.parse::<i64>() else {
        return i64::MAX;
    };
    let mut scale: i64 = 1;
    let mut frac_units: i64 = 0;
    for digit in frac.bytes().filter(u8::is_ascii_digit) {
        scale = scale.saturating_mul(10);
        frac_units = frac_units
            .saturating_mul(10)
            .saturating_add(i64::from(digit - b'0'));
    }
    whole
        .saturating_mul(unit)
        .saturating_add(frac_units.saturating_mul(unit) / scale)
}

fn resolve_global<T>(noun: &str, knob: &str, parse: impl Fn(&str) -> Option<T>) -> Option<T> {
    config_store::get(noun, knob)
        .ok()
        .flatten()
        .and_then(|row| parse(&row.json))
}

#[orca::object(no_schema, verbatim)]
pub struct HostStatusRow {
    pub snapshot_at_unix: i64,
    pub payload_json: String,
    pub received_at_unix: i64,
}

fn parse_retention_days(json: &str) -> Option<i64> {
    parse_non_negative(json).map(|days| scale_saturating(days, 86_400))
}

#[must_use]
pub fn retention_seconds() -> i64 {
    resolve_global("host_status", "retention_days", parse_retention_days)
        .unwrap_or(DEFAULT_RETENTION_SECS)
}

#[must_use]
pub fn retention_max_bytes() -> Option<i64> {
    resolve_global("host_status", "retention_max_mb", parse_mb_to_bytes).or(DEFAULT_MAX_BYTES)
}

#[must_use]
pub fn retention_max_rows() -> i64 {
    resolve_global("host_status", "retention_max_rows", parse_i64_json).unwrap_or(DEFAULT_MAX_ROWS)
}

#[must_use]
pub fn retention_for() -> RetentionPolicy {
    RetentionPolicy {
        age_secs: retention_seconds(),
        max_bytes: retention_max_bytes(),
        max_rows: retention_max_rows(),
    }
}

pub fn insert_status(
    conn: &Connection,
    snapshot_at_unix: i64,
    payload_json: &str,
    received_at_unix: i64,
    age_secs: i64,
) -> Result<bool> {
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO host_status
            (snapshot_at_unix, payload_json, received_at_unix)
         VALUES (?1, ?2, ?3)",
        params![snapshot_at_unix, payload_json, received_at_unix],
    )?;
    if inserted == 0 {
        return Ok(false);
    }
    let cutoff = utils::time::now().unix_seconds() - age_secs;
    conn.execute(
        "DELETE FROM host_status WHERE snapshot_at_unix < ?1",
        params![cutoff],
    )?;
    conn.execute(
        "DELETE FROM host_status
         WHERE snapshot_at_unix < (
                SELECT MIN(snapshot_at_unix) FROM (
                    SELECT snapshot_at_unix FROM host_status
                    ORDER BY snapshot_at_unix DESC
                    LIMIT ?1
                )
           )",
        params![MAX_ROWS],
    )?;
    Ok(true)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SweepReport {
    pub deleted_by_age: u64,
    pub deleted_by_size: u64,
    pub deleted_by_count: u64,
}

impl SweepReport {
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.deleted_by_age + self.deleted_by_size + self.deleted_by_count
    }
}

pub fn sweep(conn: &Connection, policy: RetentionPolicy, now_unix: i64) -> Result<SweepReport> {
    let mut report = SweepReport::default();

    let cutoff = now_unix - policy.age_secs;
    let n = conn.execute(
        "DELETE FROM host_status WHERE snapshot_at_unix < ?1",
        params![cutoff],
    )?;
    report.deleted_by_age = u64::try_from(n)?;

    if let Some(max_bytes) = policy.max_bytes {
        let n = conn.execute(
            "DELETE FROM host_status
             WHERE snapshot_at_unix IN (
                SELECT snapshot_at_unix FROM (
                    SELECT snapshot_at_unix,
                           SUM(length(payload_json)) OVER (
                               ORDER BY snapshot_at_unix DESC
                               ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
                           ) AS running_bytes
                    FROM host_status
                ) WHERE running_bytes > ?1
             )",
            params![max_bytes],
        )?;
        report.deleted_by_size = u64::try_from(n)?;
    }

    let n = conn.execute(
        "DELETE FROM host_status
         WHERE snapshot_at_unix < (
                SELECT MIN(snapshot_at_unix) FROM (
                    SELECT snapshot_at_unix FROM host_status
                    ORDER BY snapshot_at_unix DESC
                    LIMIT ?1
                )
           )",
        params![policy.max_rows],
    )?;
    report.deleted_by_count = u64::try_from(n)?;

    Ok(report)
}

pub fn set_retention_days(local_host: &str, days: Option<f64>) -> Result<()> {
    write_retention_knob(local_host, "retention_days", days.map(|d| d.to_string()))
}

pub fn set_retention_max_mb(local_host: &str, max_mb: Option<f64>) -> Result<()> {
    write_retention_knob(
        local_host,
        "retention_max_mb",
        max_mb.map(|v| v.to_string()),
    )
}

pub fn set_retention_max_rows(local_host: &str, max_rows: Option<i64>) -> Result<()> {
    write_retention_knob(
        local_host,
        "retention_max_rows",
        max_rows.map(|v| v.to_string()),
    )
}

fn write_retention_knob(local_host: &str, knob: &str, value: Option<String>) -> Result<()> {
    match value {
        Some(v) => {
            config_store::set(
                local_host,
                config_store::RowKey {
                    host_owner: local_host,
                    noun: "host_status",
                    name: knob,
                },
                &v,
                "system.retention.set",
            )?;
        }
        None => {
            config_store::delete(
                local_host,
                config_store::RowKey {
                    host_owner: local_host,
                    noun: "host_status",
                    name: knob,
                },
                "system.retention.set",
            )?;
        }
    }
    Ok(())
}

pub fn latest(conn: &Connection) -> Result<Option<HostStatusRow>> {
    let opt = conn
        .query_row(
            "SELECT snapshot_at_unix, payload_json, received_at_unix
             FROM host_status
             ORDER BY snapshot_at_unix DESC
             LIMIT 1",
            [],
            row_to_status,
        )
        .ok();
    Ok(opt)
}

pub fn rows_since(
    conn: &Connection,
    since_unix: Option<i64>,
    limit: usize,
) -> Result<Vec<HostStatusRow>> {
    let mut stmt = conn.prepare(
        "SELECT snapshot_at_unix, payload_json, received_at_unix
         FROM host_status
         WHERE snapshot_at_unix > ?1
         ORDER BY snapshot_at_unix DESC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(
            params![since_unix.unwrap_or(0), i64::try_from(limit)?],
            row_to_status,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn row_to_status(r: &rusqlite::Row<'_>) -> rusqlite::Result<HostStatusRow> {
    Ok(HostStatusRow {
        snapshot_at_unix: r.get(0)?,
        payload_json: r.get(1)?,
        received_at_unix: r.get(2)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> i64 {
        utils::time::now().unix_seconds()
    }

    fn metrics_db() -> Connection {
        let conn = Connection::open_in_memory().expect("open_in_memory");
        db::metrics::init_schema(&conn).expect("init metrics schema");
        conn
    }

    const KEEP_ALL_AGE: i64 = 1000 * 86_400;

    fn count(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM host_status", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn insert_and_latest() {
        let conn = metrics_db();
        let t = now();
        insert_status(&conn, t - 200, "{}", t, KEEP_ALL_AGE).unwrap();
        insert_status(&conn, t - 100, "{}", t, KEEP_ALL_AGE).unwrap();
        let latest = latest(&conn).unwrap().unwrap();
        assert_eq!(latest.snapshot_at_unix, t - 100);
    }

    #[test]
    fn latest_is_none_when_empty() {
        let conn = metrics_db();
        assert!(latest(&conn).unwrap().is_none());
    }

    #[test]
    fn insert_ignores_duplicate() {
        let conn = metrics_db();
        let t = now();
        assert!(insert_status(&conn, t - 100, "{}", t, KEEP_ALL_AGE).unwrap());
        assert!(!insert_status(&conn, t - 100, "{}", t, KEEP_ALL_AGE).unwrap());
    }

    #[test]
    fn prune_removes_rows_older_than_retention() {
        let conn = metrics_db();
        let t = now();
        insert_status(&conn, t - 100, "{}", t, 86_400).unwrap();
        insert_status(&conn, t - 50, "{}", t, 86_400).unwrap();
        insert_status(&conn, t - 90_001, "{}", t, 86_400).unwrap();
        insert_status(&conn, t - 10, "{}", t, 86_400).unwrap();
        assert_eq!(count(&conn), 3);
    }

    #[test]
    fn rows_since_respects_since() {
        let conn = metrics_db();
        let t = now();
        insert_status(&conn, t - 300, "{}", t, KEEP_ALL_AGE).unwrap();
        insert_status(&conn, t - 200, "{}", t, KEEP_ALL_AGE).unwrap();
        insert_status(&conn, t - 100, "{}", t, KEEP_ALL_AGE).unwrap();
        let rows = rows_since(&conn, Some(t - 250), 100).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].snapshot_at_unix, t - 100);
    }

    #[test]
    fn parse_retention_days_variants() {
        assert_eq!(parse_retention_days("1"), Some(86_400));
        assert_eq!(parse_retention_days("\"2\""), Some(172_800));
        assert_eq!(parse_retention_days("0"), Some(0));
        assert_eq!(parse_retention_days("0.5"), Some(43_200));
        assert_eq!(parse_retention_days("-1"), None);
        assert_eq!(parse_retention_days("-0.5"), None);
        assert_eq!(parse_retention_days("nope"), None);
        assert_eq!(parse_retention_days("inf"), Some(i64::MAX));
        assert_eq!(parse_retention_days("1e15"), Some(i64::MAX));
        assert_eq!(parse_retention_days("1e3"), Some(86_400_000));
    }

    #[test]
    fn parse_i64_json_variants() {
        assert_eq!(parse_i64_json("100"), Some(100));
        assert_eq!(parse_i64_json("\"42\""), Some(42));
        assert_eq!(parse_i64_json("0"), Some(0));
        assert_eq!(parse_i64_json("-5"), None);
        assert_eq!(parse_i64_json("1.5"), None);
        assert_eq!(parse_i64_json("x"), None);
    }

    #[test]
    fn parse_mb_to_bytes_variants() {
        assert_eq!(parse_mb_to_bytes("1"), Some(1_048_576));
        assert_eq!(parse_mb_to_bytes("\"2\""), Some(2_097_152));
        assert_eq!(parse_mb_to_bytes("0"), Some(0));
        assert_eq!(parse_mb_to_bytes("-1"), None);
        assert_eq!(parse_mb_to_bytes("inf"), None);
        assert_eq!(parse_mb_to_bytes("-0.5"), None);
        assert_eq!(parse_mb_to_bytes("1e15"), Some(i64::MAX));
        assert_eq!(parse_mb_to_bytes("0.5"), Some(524_288));
        assert_eq!(parse_mb_to_bytes("bad"), None);
    }

    #[test]
    fn retention_defaults_when_unset() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            assert_eq!(retention_seconds(), DEFAULT_RETENTION_SECS);
            assert_eq!(retention_max_bytes(), DEFAULT_MAX_BYTES);
            assert_eq!(retention_max_rows(), DEFAULT_MAX_ROWS);
        });
    }

    #[test]
    fn set_retention_days_overrides_default() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            set_retention_days("host", Some(7.0)).unwrap();
            assert_eq!(retention_seconds(), 7 * 86_400);
            set_retention_days("host", None).unwrap();
            assert_eq!(retention_seconds(), DEFAULT_RETENTION_SECS);
        });
    }

    #[test]
    fn set_retention_max_mb_and_rows() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            set_retention_max_mb("host", Some(3.0)).unwrap();
            assert_eq!(retention_max_bytes(), Some(3 * 1_048_576));
            set_retention_max_rows("host", Some(50)).unwrap();
            assert_eq!(retention_max_rows(), 50);
        });
    }

    #[test]
    fn retention_for_bundles_three_caps() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            set_retention_days("host", Some(2.0)).unwrap();
            set_retention_max_mb("host", Some(1.0)).unwrap();
            set_retention_max_rows("host", Some(99)).unwrap();
            let p = retention_for();
            assert_eq!(p.age_secs, 2 * 86_400);
            assert_eq!(p.max_bytes, Some(1_048_576));
            assert_eq!(p.max_rows, 99);
        });
    }

    #[test]
    fn sweep_report_total_sums_axes() {
        let r = SweepReport {
            deleted_by_age: 1,
            deleted_by_size: 2,
            deleted_by_count: 3,
        };
        assert_eq!(r.total(), 6);
    }

    #[test]
    fn sweep_age_cap() {
        let conn = metrics_db();
        let t = now();
        insert_status(&conn, t - 10, "{}", t, KEEP_ALL_AGE).unwrap();
        insert_status(&conn, t - 200_000, "{}", t, KEEP_ALL_AGE).unwrap();
        let policy = RetentionPolicy {
            age_secs: 86_400,
            max_bytes: DEFAULT_MAX_BYTES,
            max_rows: DEFAULT_MAX_ROWS,
        };
        let report = sweep(&conn, policy, t).unwrap();
        assert_eq!(report.deleted_by_age, 1);
        assert_eq!(count(&conn), 1);
    }

    #[test]
    fn sweep_row_count_cap() {
        let conn = metrics_db();
        let t = now();
        for i in 0..5 {
            insert_status(&conn, t - 5 + i, "{}", t, KEEP_ALL_AGE).unwrap();
        }
        let policy = RetentionPolicy {
            age_secs: DEFAULT_RETENTION_SECS,
            max_bytes: DEFAULT_MAX_BYTES,
            max_rows: 2,
        };
        let report = sweep(&conn, policy, t + 10).unwrap();
        assert_eq!(report.deleted_by_count, 3);
        assert_eq!(count(&conn), 2);
    }

    #[test]
    fn sweep_size_cap() {
        let conn = metrics_db();
        let t = now();
        insert_status(&conn, t - 20, "0123456789", t, KEEP_ALL_AGE).unwrap();
        insert_status(&conn, t - 10, "0123456789", t, KEEP_ALL_AGE).unwrap();
        let policy = RetentionPolicy {
            age_secs: DEFAULT_RETENTION_SECS,
            max_bytes: Some(15),
            max_rows: DEFAULT_MAX_ROWS,
        };
        let report = sweep(&conn, policy, t + 100).unwrap();
        assert_eq!(report.deleted_by_size, 1);
        assert_eq!(latest(&conn).unwrap().unwrap().snapshot_at_unix, t - 10);
    }

    #[test]
    fn host_status_row_serde_round_trip() {
        let row = HostStatusRow {
            snapshot_at_unix: 100,
            payload_json: "{\"k\":1}".into(),
            received_at_unix: 200,
        };
        let json = serde_json::to_string(&row).unwrap();
        let back: HostStatusRow = serde_json::from_str(&json).unwrap();
        assert_eq!(back.snapshot_at_unix, 100);
        assert_eq!(back.payload_json, "{\"k\":1}");
        assert_eq!(back.received_at_unix, 200);
    }

    #[test]
    fn rows_since_reads_all_fields() {
        let conn = metrics_db();
        let t = now();
        insert_status(&conn, t - 100, "{\"x\":1}", t, KEEP_ALL_AGE).unwrap();
        let rows = rows_since(&conn, None, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].payload_json, "{\"x\":1}");
        assert_eq!(rows[0].received_at_unix, t);
    }
}
