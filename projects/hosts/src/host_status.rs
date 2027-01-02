use anyhow::Result;
use db::pool::Db;
use db::table::{ColumnName, SqlValue, Tx};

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
    Db::process()
        .read(|c| db::config_store::get(c, noun, knob))
        .ok()
        .flatten()
        .and_then(|row| parse(&row.json))
}

#[orca::object(no_schema, verbatim)]
#[derive(orca::SqlRow)]
#[sql(table = "host_status", key = "snapshot_at_unix")]
pub struct HostStatusRow {
    pub snapshot_at_unix: i64,
    pub payload_json: String,
    pub received_at_unix: i64,
}

#[derive(orca::SqlRow)]
#[sql(table = "host_status", key = "snapshot_at_unix")]
struct HostStatusStamp {
    snapshot_at_unix: i64,
}

fn stamp() -> &'static str {
    HostStatusStampColumn::SnapshotAtUnix.name()
}

fn metrics<T>(f: impl FnOnce(Tx<'_>) -> Result<T>) -> Result<T> {
    db::metrics::with_conn(|m| f(Tx::on(m)))
}

fn parse_retention_days(json: &str) -> Option<i64> {
    parse_non_negative(json).map(|days| scale_saturating(days, 86_400))
}

pub fn retention_seconds() -> i64 {
    resolve_global("host_status", "retention_days", parse_retention_days)
        .unwrap_or(DEFAULT_RETENTION_SECS)
}

pub fn retention_max_bytes() -> Option<i64> {
    resolve_global("host_status", "retention_max_mb", parse_mb_to_bytes).or(DEFAULT_MAX_BYTES)
}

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

pub fn insert_status(row: &HostStatusRow, age_secs: i64) -> Result<bool> {
    metrics(|tx| insert_in(tx, row, utils::time::now().unix_seconds() - age_secs))
}

fn insert_in(tx: Tx<'_>, row: &HostStatusRow, cutoff: i64) -> Result<bool> {
    if !tx.insert_new(row)? {
        return Ok(false);
    }
    delete_older_than(tx, cutoff)?;
    keep_newest(tx, MAX_ROWS)?;
    Ok(true)
}

fn delete_older_than(tx: Tx<'_>, cutoff: i64) -> Result<usize> {
    tx.delete_below::<HostStatusStamp>(stamp(), SqlValue::Integer(cutoff - 1))
}

fn keep_newest(tx: Tx<'_>, max_rows: i64) -> Result<usize> {
    let Ok(keep) = usize::try_from(max_rows) else {
        return Ok(0);
    };
    let newest = tx.latest::<HostStatusStamp>(&[], stamp(), keep)?;
    match newest.get(keep.wrapping_sub(1)) {
        Some(oldest_kept) if keep > 0 => delete_older_than(tx, oldest_kept.snapshot_at_unix),
        _ => Ok(0),
    }
}

fn keep_within_bytes(tx: Tx<'_>, max_bytes: i64) -> Result<usize> {
    let mut running: i64 = 0;
    let first_over = tx
        .latest::<HostStatusRow>(&[], stamp(), usize::MAX)?
        .into_iter()
        .find(|row| {
            running =
                running.saturating_add(i64::try_from(row.payload_json.len()).unwrap_or(i64::MAX));
            running > max_bytes
        });
    match first_over {
        Some(row) => {
            tx.delete_below::<HostStatusStamp>(stamp(), SqlValue::Integer(row.snapshot_at_unix))
        }
        None => Ok(0),
    }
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

pub fn sweep(policy: RetentionPolicy, now_unix: i64) -> Result<SweepReport> {
    metrics(|tx| sweep_in(tx, policy, now_unix))
}

fn sweep_in(tx: Tx<'_>, policy: RetentionPolicy, now_unix: i64) -> Result<SweepReport> {
    let deleted_by_age = delete_older_than(tx, now_unix - policy.age_secs)?;
    let deleted_by_size = policy
        .max_bytes
        .map_or(Ok(0), |max_bytes| keep_within_bytes(tx, max_bytes))?;
    let deleted_by_count = keep_newest(tx, policy.max_rows)?;
    Ok(SweepReport {
        deleted_by_age: u64::try_from(deleted_by_age)?,
        deleted_by_size: u64::try_from(deleted_by_size)?,
        deleted_by_count: u64::try_from(deleted_by_count)?,
    })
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
    let key = db::config_store::RowKey {
        host_owner: local_host,
        noun: "host_status",
        name: knob,
    };
    Db::process().write(|c| {
        match value {
            Some(v) => {
                db::config_store::set(c, local_host, key, &v, "system.retention.set")?;
            }
            None => {
                db::config_store::delete(c, local_host, key, "system.retention.set")?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEEP_ALL: i64 = i64::MIN + 1;

    fn row(snapshot_at_unix: i64, payload: &str) -> HostStatusRow {
        HostStatusRow {
            snapshot_at_unix,
            payload_json: payload.into(),
            received_at_unix: snapshot_at_unix,
        }
    }

    fn with_metrics(f: impl FnOnce(Tx<'_>)) {
        let conn = db::testing::test_conn().unwrap();
        db::metrics::init_schema(&conn).unwrap();
        f(Tx::on(&conn));
    }

    fn stamps(tx: Tx<'_>) -> Vec<i64> {
        tx.latest::<HostStatusStamp>(&[], stamp(), usize::MAX)
            .unwrap()
            .into_iter()
            .map(|r| r.snapshot_at_unix)
            .collect()
    }

    fn in_scratch_db(f: impl FnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), f);
    }

    #[test]
    fn insert_ignores_duplicates_and_prunes_by_age() {
        with_metrics(|tx| {
            assert!(insert_in(tx, &row(100, "{}"), KEEP_ALL).unwrap());
            assert!(!insert_in(tx, &row(100, "{}"), KEEP_ALL).unwrap());
            insert_in(tx, &row(10, "{}"), KEEP_ALL).unwrap();
            insert_in(tx, &row(200, "{}"), 50).unwrap();
            assert_eq!(stamps(tx), [200, 100]);
        });
    }

    #[test]
    fn sweep_applies_age_size_and_count_caps() {
        with_metrics(|tx| {
            for t in [1, 10, 20, 30, 40, 50] {
                insert_in(tx, &row(t, "0123456789"), KEEP_ALL).unwrap();
            }
            let policy = RetentionPolicy {
                age_secs: 95,
                max_bytes: Some(45),
                max_rows: 3,
            };
            let report = sweep_in(tx, policy, 100).unwrap();
            assert_eq!(report.deleted_by_age, 1);
            assert_eq!(report.deleted_by_size, 1);
            assert_eq!(report.deleted_by_count, 1);
            assert_eq!(report.total(), 3);
            assert_eq!(stamps(tx), [50, 40, 30]);
        });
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
    fn retention_knobs_override_and_reset_defaults() {
        in_scratch_db(|| {
            let p = retention_for();
            assert_eq!(p.age_secs, DEFAULT_RETENTION_SECS);
            assert_eq!(p.max_bytes, DEFAULT_MAX_BYTES);
            assert_eq!(p.max_rows, DEFAULT_MAX_ROWS);

            let host = Db::process()
                .read(|c| Ok(db::config_store::local_system_id(c)))
                .unwrap();
            set_retention_days(&host, Some(2.0)).unwrap();
            set_retention_max_mb(&host, Some(1.0)).unwrap();
            set_retention_max_rows(&host, Some(99)).unwrap();
            let p = retention_for();
            assert_eq!(p.age_secs, 2 * 86_400);
            assert_eq!(p.max_bytes, Some(1_048_576));
            assert_eq!(p.max_rows, 99);

            set_retention_days(&host, None).unwrap();
            assert_eq!(retention_seconds(), DEFAULT_RETENTION_SECS);
        });
    }
}
