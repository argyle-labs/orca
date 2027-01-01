use anyhow::Result;
use db::table::{SqlValue, Table};

pub const RETAIN_PER_JOB: i64 = 1440;

pub const RETAIN_SETTING: &str = "retention.scheduler_runs_per_job";

#[orca::object(
    table = "scheduler_runs",
    index(
        name = "idx_scheduler_runs_job_started",
        columns = ["job_name", "started_at DESC"]
    ),
    index(name = "idx_scheduler_runs_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "scheduler_runs_uuidv7_autofill",
        sql = "CREATE TRIGGER scheduler_runs_uuidv7_autofill AFTER INSERT ON scheduler_runs WHEN NEW.uuidv7 IS NULL BEGIN UPDATE scheduler_runs SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone)]
pub struct SchedulerRunRow {
    #[orca(auto)]
    pub id: i64,
    pub job_name: String,
    pub started_at: String,
    pub finished_at: String,
    pub ok: bool,
    pub error: Option<String>,
    pub duration_ms: i64,
    pub uuidv7: Option<String>,
}

#[orca::object(no_schema, eq, verbatim)]
pub struct SchedulerRun {
    pub id: i64,
    pub job_name: String,
    pub started_at: String,
    pub finished_at: String,
    pub ok: bool,
    pub error: Option<String>,
    pub duration_ms: i64,
}

impl From<SchedulerRunRow> for SchedulerRun {
    fn from(row: SchedulerRunRow) -> Self {
        Self {
            id: row.id,
            job_name: row.job_name,
            started_at: row.started_at,
            finished_at: row.finished_at,
            ok: row.ok,
            error: row.error,
            duration_ms: row.duration_ms,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RunRecord<'a> {
    pub job_name: &'a str,
    pub started_at: &'a str,
    pub finished_at: &'a str,
    pub ok: bool,
    pub error: Option<&'a str>,
    pub duration_ms: i64,
}

type Runs = Table<SchedulerRunRow>;

#[must_use]
pub fn retain_per_job() -> i64 {
    db::pool::with_pooled_or_open(|conn| db::settings::get(conn, RETAIN_SETTING))
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(RETAIN_PER_JOB)
}

fn of_job(job_name: &str) -> [(&'static str, SqlValue); 1] {
    [("job_name", SqlValue::Text(job_name.to_owned()))]
}

pub fn record(run: RunRecord<'_>) -> Result<()> {
    Runs::insert(&SchedulerRunRow {
        id: 0,
        job_name: run.job_name.to_owned(),
        started_at: run.started_at.to_owned(),
        finished_at: run.finished_at.to_owned(),
        ok: run.ok,
        error: run.error.map(str::to_owned),
        duration_ms: run.duration_ms,
        uuidv7: None,
    })?;
    let kept = usize::try_from(retain_per_job()).unwrap_or(usize::MAX);
    if let Some(oldest_kept) = Runs::latest(&of_job(run.job_name), "id", kept)?.last()
        && let Some(bound) = oldest_kept.id.checked_sub(1)
    {
        Runs::delete_below_matching(&of_job(run.job_name), "id", SqlValue::Integer(bound))?;
    }
    Ok(())
}

pub fn last(job_name: &str) -> Result<Option<SchedulerRun>> {
    Ok(recent(job_name, 1)?.into_iter().next())
}

pub fn recent(job_name: &str, limit: usize) -> Result<Vec<SchedulerRun>> {
    Ok(Runs::latest(&of_job(job_name), "id", limit)?
        .into_iter()
        .map(SchedulerRun::from)
        .collect())
}

pub fn last_per_job() -> Result<Vec<SchedulerRun>> {
    let mut last: std::collections::BTreeMap<String, SchedulerRunRow> =
        std::collections::BTreeMap::new();
    for row in Runs::all()? {
        if last.get(&row.job_name).is_none_or(|seen| seen.id < row.id) {
            last.insert(row.job_name.clone(), row);
        }
    }
    Ok(last.into_values().map(SchedulerRun::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }

    fn in_db(f: fn()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            f();
        });
    }

    fn run(job_name: &str, error: Option<&'static str>, duration_ms: i64) {
        let at = utils::time::now_rfc3339();
        record(RunRecord {
            job_name,
            started_at: &at,
            finished_at: &at,
            ok: error.is_none(),
            error,
            duration_ms,
        })
        .unwrap();
    }

    #[test]
    fn the_newest_run_per_job_is_last() {
        in_db(|| {
            run("a", None, 1);
            run("a", None, 2);
            run("b", Some("boom"), 9);
            assert_eq!(last("a").unwrap().unwrap().duration_ms, 2);
            let each = last_per_job().unwrap();
            assert_eq!(each.len(), 2);
            assert_eq!((each[0].job_name.as_str(), each[0].duration_ms), ("a", 2));
            assert!(!each[1].ok);
        });
    }

    #[test]
    fn retention_keeps_the_newest_runs_and_honors_a_valid_override() {
        in_db(|| {
            db::pool::with_pooled_or_open(|c| db::settings::set(c, RETAIN_SETTING, "3")).unwrap();
            assert_eq!(retain_per_job(), 3);
            for n in 0..10 {
                run("capped", None, n);
            }
            let kept = recent("capped", 10).unwrap();
            assert_eq!(
                kept.iter().map(|r| r.duration_ms).collect::<Vec<_>>(),
                [9, 8, 7]
            );
            db::pool::with_pooled_or_open(|c| db::settings::set(c, RETAIN_SETTING, "0")).unwrap();
            assert_eq!(retain_per_job(), RETAIN_PER_JOB);
        });
    }
}
