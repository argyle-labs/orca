//! Scheduler run history. Backs the `periodic::spawn` observability layer
//! and the future `orca schedule status` view.
//!
//! Retention is bounded per-job: `record` trims rows beyond `RETAIN_PER_JOB`
//! so a chatty tick (e.g. 60s) doesn't grow unbounded.
//!
//! STORM FOOTGUN — DO NOT REPLICATE THIS TABLE. `periodic::record_run` writes
//! one row on EVERY tick of EVERY periodic loop (the only unconditional
//! per-tick DB write in the system). It stays cheap only because it is
//! telemetry that lives LOCAL and never crosses the mesh ([[data-classification:
//! only config syncs, history is local]]). Adding an `lww`/`#[derive(Replicated)]`
//! marker here would turn it into a fleet-wide sync storm (N loops × N hosts ×
//! every tick). If you need run history off-box, ship it via the nightly
//! backup, never via replication.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Built-in per-job retention cap. 1440 ≈ 24h of minute-cadence runs.
/// Overridable per instance via the `settings` key below.
pub const RETAIN_PER_JOB: i64 = 1440;

/// `settings` key holding this instance's per-job scheduler-run cap.
pub const RETAIN_SETTING: &str = "retention.scheduler_runs_per_job";

/// Resolve the effective per-job cap: `settings` override if present and a
/// positive integer, else the built-in [`RETAIN_PER_JOB`].
pub fn retain_per_job(conn: &Connection) -> i64 {
    crate::settings::get(conn, RETAIN_SETTING)
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(RETAIN_PER_JOB)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchedulerRun {
    pub id: i64,
    pub job_name: String,
    pub started_at: String,
    pub finished_at: String,
    pub ok: bool,
    pub error: Option<String>,
    pub duration_ms: i64,
}

/// Record a completed run and trim history for this job.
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
    // Trim — keep the newest N rows per job (N is instance-configurable).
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

/// Most recent run for a job, if any.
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

/// Recent runs for a job, newest first.
pub fn recent(conn: &Connection, job_name: &str, limit: i64) -> Result<Vec<SchedulerRun>> {
    let mut stmt = conn.prepare(
        "SELECT id, job_name, started_at, finished_at, ok, error, duration_ms
         FROM scheduler_runs WHERE job_name = ?1
         ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![job_name, limit], row_from)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One latest-row-per-job summary across all jobs.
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
        assert_eq!(v[0].duration_ms, 2); // newest a-run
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
        crate::settings::set(&conn, RETAIN_SETTING, "3").unwrap();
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
        crate::settings::set(&conn, RETAIN_SETTING, "not-a-number").unwrap();
        assert_eq!(retain_per_job(&conn), RETAIN_PER_JOB);
        crate::settings::set(&conn, RETAIN_SETTING, "0").unwrap();
        assert_eq!(retain_per_job(&conn), RETAIN_PER_JOB);
    }
}
