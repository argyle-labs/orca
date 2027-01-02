use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

pub const RETAIN_PER_JOB: i64 = 1440;

pub const RETAIN_SETTING: &str = "retention.scheduler_runs_per_job";

pub fn retain_per_job(conn: &Connection) -> i64 {
    crate::config_store::setting(conn, RETAIN_SETTING)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(RETAIN_PER_JOB)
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

#[derive(Debug, Clone, Copy)]
pub struct RunRecord<'a> {
    pub job_name: &'a str,
    pub started_at: &'a str,
    pub finished_at: &'a str,
    pub ok: bool,
    pub error: Option<&'a str>,
    pub duration_ms: i64,
}

pub fn record(conn: &Connection, run: RunRecord<'_>) -> Result<()> {
    let RunRecord {
        job_name,
        started_at,
        finished_at,
        ok,
        error,
        duration_ms,
    } = run;
    conn.execute(
        "INSERT INTO scheduler_runs (job_name, started_at, finished_at, ok, error, duration_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![job_name, started_at, finished_at, ok, error, duration_ms],
    )?;
    conn.execute(
        "DELETE FROM scheduler_runs
         WHERE job_name = ?1
           AND id NOT IN (
               SELECT id FROM scheduler_runs
               WHERE job_name = ?1
               ORDER BY id DESC
               LIMIT ?2
           )",
        params![job_name, retain_per_job(conn)],
    )?;
    Ok(())
}

pub fn last(conn: &Connection, job_name: &str) -> Result<Option<SchedulerRun>> {
    let r = conn
        .query_row(
            "SELECT id, job_name, started_at, finished_at, ok, error, duration_ms
             FROM scheduler_runs WHERE job_name = ?1
             ORDER BY id DESC LIMIT 1",
            params![job_name],
            row_from,
        )
        .optional()?;
    Ok(r)
}

pub fn recent(conn: &Connection, job_name: &str, limit: i64) -> Result<Vec<SchedulerRun>> {
    let mut stmt = conn.prepare(
        "SELECT id, job_name, started_at, finished_at, ok, error, duration_ms
         FROM scheduler_runs WHERE job_name = ?1
         ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![job_name, limit], row_from)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn last_per_job(conn: &Connection) -> Result<Vec<SchedulerRun>> {
    let mut stmt = conn.prepare(
        "SELECT id, job_name, started_at, finished_at, ok, error, duration_ms
         FROM scheduler_runs r
         WHERE id = (
             SELECT MAX(id) FROM scheduler_runs WHERE job_name = r.job_name
         )
         ORDER BY job_name",
    )?;
    let rows = stmt.query_map([], row_from)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<SchedulerRun> {
    Ok(SchedulerRun {
        id: r.get(0)?,
        job_name: r.get(1)?,
        started_at: r.get(2)?,
        finished_at: r.get(3)?,
        ok: r.get(4)?,
        error: r.get(5)?,
        duration_ms: r.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn record_and_last() {
        let conn = test_conn().unwrap();
        record(
            &conn,
            RunRecord {
                job_name: "x.run",
                started_at: "2026-05-14T00:00:00Z",
                finished_at: "2026-05-14T00:00:01Z",
                ok: true,
                error: None,
                duration_ms: 1000,
            },
        )
        .unwrap();
        let r = last(&conn, "x.run").unwrap().unwrap();
        assert!(r.ok);
        assert_eq!(r.duration_ms, 1000);
    }

    #[test]
    fn last_per_job_returns_one_row_each() {
        let conn = test_conn().unwrap();
        record(
            &conn,
            RunRecord {
                job_name: "a",
                started_at: "t1",
                finished_at: "t2",
                ok: true,
                error: None,
                duration_ms: 1,
            },
        )
        .unwrap();
        record(
            &conn,
            RunRecord {
                job_name: "a",
                started_at: "t3",
                finished_at: "t4",
                ok: true,
                error: None,
                duration_ms: 2,
            },
        )
        .unwrap();
        record(
            &conn,
            RunRecord {
                job_name: "b",
                started_at: "t5",
                finished_at: "t6",
                ok: false,
                error: Some("boom"),
                duration_ms: 9,
            },
        )
        .unwrap();
        let v = last_per_job(&conn).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].job_name, "a");
        assert_eq!(v[0].duration_ms, 2);
        assert_eq!(v[1].job_name, "b");
        assert!(!v[1].ok);
    }

    #[test]
    fn retention_trims_oldest() {
        let conn = test_conn().unwrap();
        for i in 0..(RETAIN_PER_JOB + 5) {
            record(
                &conn,
                RunRecord {
                    job_name: "noisy",
                    started_at: &format!("{i}"),
                    finished_at: &format!("{i}"),
                    ok: true,
                    error: None,
                    duration_ms: 0,
                },
            )
            .unwrap();
        }
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM scheduler_runs WHERE job_name = 'noisy'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, RETAIN_PER_JOB);
    }

    #[test]
    fn retention_honors_settings_override() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![RETAIN_SETTING, "3"],
        )
        .unwrap();
        assert_eq!(retain_per_job(&conn), 3);
        for i in 0..10 {
            record(
                &conn,
                RunRecord {
                    job_name: "capped",
                    started_at: &format!("{i}"),
                    finished_at: &format!("{i}"),
                    ok: true,
                    error: None,
                    duration_ms: 0,
                },
            )
            .unwrap();
        }
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM scheduler_runs WHERE job_name = 'capped'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn retention_ignores_invalid_setting() {
        let conn = test_conn().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![RETAIN_SETTING, "not-a-number"],
        )
        .unwrap();
        assert_eq!(retain_per_job(&conn), RETAIN_PER_JOB);
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![RETAIN_SETTING, "0"],
        )
        .unwrap();
        assert_eq!(retain_per_job(&conn), RETAIN_PER_JOB);
    }
}
