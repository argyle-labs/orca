//! In-process cron scheduler. Replaces system cron entirely — single
//! source of truth (the `config_rows` table) and uniform dispatch
//! (calls into the same `dispatch::dispatch` the CLI/MCP/REST use).
//!
//! ## Shape
//!
//! One `periodic::spawn` ticks every 60s. Each tick:
//!   1. Loads `noun = 'schedule'` rows from the config store.
//!   2. For each row, parses its cron expression and asks "since the
//!      last completed run (or daemon start, whichever is later),
//!      should we have fired by now?".
//!   3. If yes, dispatches the row's `job` (canonical tool name) by
//!      calling `dispatch::dispatch`. Records the run history.
//!
//! ## Row shape (config_rows.json)
//!
//! ```json
//! {
//!   "job":  "host.backup.run",
//!   "cron": "0 * * * *",
//!   "args": { ... }            // optional, passed as tool input
//! }
//! ```
//!
//! `config.upsert` records the verified writer in the local-only
//! `schedule_owners` table, bound to the row's payload digest. Each job
//! dispatches as that user at the lower of the saved role and the user's
//! current role. A row with no owner entry, a digest mismatch (mesh/restore
//! write), or a missing owner is refused.
//!
//! ## Missed-while-down replay
//!
//! Out of scope for v1. The scheduler does NOT backfill missed runs —
//! after a long downtime, the next due tick fires once and only once.
//! A configurable replay policy is a follow-up.

// Scheduler args are intentionally opaque: each scheduled tool has its own
// typed Args struct. The schedule row routes a payload to the canonical
// tool, where validation happens against that tool's input schema.
#![allow(clippy::disallowed_types)]

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use contract::ToolCtx;
use serde::Deserialize;
use serde_json::Value;
use tracing::{info, warn};
use utils::schedule::Schedule;
use utils::time::{self, Timestamp};

use system::periodic;

/// How often the scheduler wakes to check what's due. Cron expressions
/// in the config store have minute resolution, so 60s is the right
/// cadence.
const TICK_INTERVAL: Duration = Duration::from_mins(1);

/// The schedule row payload, as stored in `config_rows.json`.
#[derive(Debug, Clone, Deserialize)]
struct ScheduleRow {
    /// Canonical tool name to invoke, e.g. `"host.backup.run"`.
    job: String,
    cron: String,
    /// Optional input to the tool. If omitted, dispatches with `{}`.
    #[serde(default)]
    args: Option<Value>,
}

pub fn record_owner(
    conn: &rusqlite::Connection,
    host_owner: &str,
    name: &str,
    json: &str,
    caller: &contract::CallerIdentity,
    custody_cleared: bool,
) -> Result<()> {
    db::schedule_owners::set(
        conn,
        &db::schedule_owners::ScheduleOwner {
            name: name.to_owned(),
            user_id: caller.user_id.clone(),
            role: caller.role.clone(),
            row_sha256: db::schedule_owners::digest(host_owner, name, json),
            custody_cleared,
        },
    )
}

fn job_caller(row: &db::config_store::ConfigRow) -> Result<contract::CallerIdentity> {
    let conn = db::open_default()?;
    let owner = db::schedule_owners::get(&conn, &row.name)?
        .context("schedule has no local owner; re-save it to run as yourself")?;
    anyhow::ensure!(
        !row.is_replica
            && owner.row_sha256
                == db::schedule_owners::digest(&row.host_owner, &row.name, &row.json),
        "schedule was changed outside a local save; re-save it to run as yourself"
    );
    let job = serde_json::from_str::<ScheduleRow>(&row.json)
        .map(|r| r.job)
        .unwrap_or_default();
    anyhow::ensure!(
        owner.custody_cleared || !dispatch::tool_roles::is_custody(&job),
        "schedule job '{job}' is a custody tool saved over the mesh without a CA proof; re-save \
         it locally"
    );
    let user = identities::users::find_by_id(&conn, &owner.user_id)?
        .with_context(|| format!("schedule owner '{}' no longer exists", owner.user_id))?;
    let rank = dispatch::tool_roles::role_rank;
    let role = if rank(&user.role) < rank(&owner.role) {
        user.role
    } else {
        owner.role
    };
    anyhow::ensure!(
        rank(&role) > 0,
        "schedule owner '{}' holds no role",
        user.username
    );
    Ok(contract::CallerIdentity {
        user_id: user.id,
        username: user.username,
        role,
        can_mutate: false,
    })
}

#[must_use]
pub fn ownerless_reason(row: &db::config_store::ConfigRow) -> Option<String> {
    job_caller(row).err().map(|e| format!("{e:#}"))
}

async fn dispatch_as_owner(
    job: &str,
    args: Value,
    row: &db::config_store::ConfigRow,
    ctx: &ToolCtx,
) -> Result<Value> {
    let caller = job_caller(row)?;
    let mut job_ctx = ctx.clone();
    job_ctx.set_caller(Some(caller.clone()));
    job_ctx.set_verified_caller(Some(caller));
    dispatch::dispatch(job, args, &job_ctx).await
}

/// Spawn the scheduler. Returns the periodic-loop handle; daemon should
/// drop it ("leak it") for the lifetime of the process.
#[must_use]
pub fn spawn(ctx: Arc<ToolCtx>) -> tokio::task::JoinHandle<()> {
    let daemon_start = time::now();
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "scheduler.run",
            initial_delay: Duration::from_secs(5),
            interval: TICK_INTERVAL,
        },
        periodic::boxed(move || {
            let ctx = ctx.clone();
            async move { tick(&ctx, daemon_start).await }
        }),
    )
}

async fn tick(ctx: &ToolCtx, daemon_start: Timestamp) -> Result<()> {
    let conn = db::open_default().context("open db for scheduler tick")?;
    let rows = db::config_store::list(&conn, Some("schedule"), None)?;
    drop(conn);

    let now = time::now();

    for row in rows {
        // Replicas are read-only mirrors of another host's schedules —
        // the owning host runs them.
        if row.is_replica {
            continue;
        }
        let parsed: ScheduleRow = match serde_json::from_str(&row.json) {
            Ok(v) => v,
            Err(e) => {
                warn!("[scheduler] {}: malformed schedule row: {e}", row.name);
                continue;
            }
        };
        let schedule = match Schedule::parse(&parsed.cron) {
            Ok(s) => s,
            Err(e) => {
                warn!(
                    "[scheduler] {}: invalid cron '{}': {e}",
                    row.name, parsed.cron
                );
                continue;
            }
        };

        if !is_due(&schedule, &parsed.job, daemon_start, now)? {
            continue;
        }

        // Dispatch. The periodic primitive records *this* tick's outcome
        // under `scheduler.run`; the dispatched job records its own row
        // under its canonical name so `schedule status` can show both.
        let args = parsed.args.unwrap_or_else(|| serde_json::json!({}));
        let job_name = parsed.job.clone();
        let started_at = time::now();
        let t0 = std::time::Instant::now();
        let _awake = mesh::power::keep_awake::keep_awake(format!("job {job_name}"));
        let outcome = dispatch_as_owner(&job_name, args, &row, ctx).await;
        let finished_at = time::now();
        let ok = outcome.is_ok();
        let error = outcome.as_ref().err().map(|e| format!("{e:#}"));

        if let Err(e) = &outcome {
            warn!("[scheduler] {job_name}: {e:#}");
        } else {
            info!("[scheduler] {job_name}: ok");
        }

        // Best-effort: record the dispatched job's run so `schedule status`
        // shows last-run/outcome under the job's canonical name (not the
        // scheduler's own loop).
        if let Ok(conn) = db::open_default() {
            _ = db::scheduler_runs::record(
                &conn,
                db::scheduler_runs::RunRecord {
                    job_name: &job_name,
                    started_at: &started_at.to_rfc3339(),
                    finished_at: &finished_at.to_rfc3339(),
                    ok,
                    error: error.as_deref(),
                    duration_ms: t0.elapsed().as_millis() as i64,
                },
            );
        }
    }
    Ok(())
}

/// Has `schedule` been due at least once since the later of (a) the job's
/// last completed run and (b) the daemon start?
///
/// This is only the orca-specific wiring: read the job's last run from the db
/// and compute the baseline. The firing decision itself is the reusable
/// [`utils::schedule::Schedule::is_due`]. "Daemon start" is the cutoff so a
/// long downtime doesn't trigger a backfill storm. v1 explicitly does not
/// replay missed runs.
fn is_due(
    schedule: &Schedule,
    job_name: &str,
    daemon_start: Timestamp,
    now: Timestamp,
) -> Result<bool> {
    let conn = db::open_default()?;
    let last = db::scheduler_runs::last(&conn, job_name)?;
    drop(conn);

    let baseline = match last {
        Some(r) => Timestamp::parse_rfc3339(&r.finished_at)
            .unwrap_or(daemon_start)
            .max(daemon_start),
        None => daemon_start,
    };

    Ok(schedule.is_due(baseline, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_parser_accepts_five_field_expression() {
        // Standard Unix cron — 5 fields, no seconds. The normalization lives in
        // `utils::schedule`; here we just confirm the scheduler consumes it.
        let s = Schedule::parse("0 * * * *").unwrap();
        assert!(s.next_from_now().is_some());
    }

    #[test]
    fn is_due_returns_false_for_recently_run_job() {
        // Schedule math (no DB): a job that fires hourly, with baseline = now,
        // should not be due within the same minute.
        let schedule = Schedule::parse("@hourly").unwrap();
        let now = time::now();
        assert!(!schedule.is_due(now, now));
    }

    fn saved(conn: &rusqlite::Connection, json: &str, role: &str) -> db::config_store::ConfigRow {
        db::config_store::set(
            conn,
            "h",
            db::config_store::RowKey {
                host_owner: "h",
                noun: "schedule",
                name: "nightly",
            },
            json,
            "u-ann",
        )
        .unwrap();
        let caller = contract::CallerIdentity {
            user_id: "u-ann".into(),
            username: "ann".into(),
            role: role.into(),
            can_mutate: true,
        };
        record_owner(conn, "h", "nightly", json, &caller, true).unwrap();
        db::config_store::get(conn, "schedule", "nightly")
            .unwrap()
            .unwrap()
    }

    #[test]
    fn jobs_run_as_their_owner_never_above_the_owners_current_role() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("sched.db"), || {
            let conn = db::open_default().unwrap();
            identities::users::insert(
                &conn,
                &identities::users::NewUser {
                    id: "u-ann",
                    username: "ann",
                    password_hash: "x",
                    role: "member",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            let json = r#"{"job":"x.y","cron":"@hourly"}"#;

            let demoted = job_caller(&saved(&conn, json, "admin")).unwrap();
            assert_eq!(
                (
                    demoted.user_id.as_str(),
                    demoted.role.as_str(),
                    demoted.can_mutate
                ),
                ("u-ann", "member", false)
            );
            assert_eq!(
                job_caller(&saved(&conn, json, "read")).unwrap().role,
                "read"
            );
            assert!(job_caller(&saved(&conn, json, "bogus")).is_err());

            assert!(ownerless_reason(&saved(&conn, json, "admin")).is_none());
            db::config_store::set(
                &conn,
                "h",
                db::config_store::RowKey {
                    host_owner: "h",
                    noun: "schedule",
                    name: "legacy",
                },
                json,
                "cli",
            )
            .unwrap();
            let legacy = db::config_store::get(&conn, "schedule", "legacy")
                .unwrap()
                .unwrap();
            assert!(
                ownerless_reason(&legacy)
                    .unwrap()
                    .contains("no local owner")
            );

            conn.execute("DELETE FROM users WHERE id = 'u-ann'", [])
                .unwrap();
            assert!(job_caller(&saved(&conn, json, "admin")).is_err());
        });
    }

    #[test]
    fn a_peer_planted_schedule_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("sched.db"), || {
            let conn = db::open_default().unwrap();
            identities::users::insert(
                &conn,
                &identities::users::NewUser {
                    id: "u-ann",
                    username: "ann",
                    password_hash: "x",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            saved(&conn, r#"{"job":"x.y","cron":"@hourly"}"#, "admin");
            conn.execute(
                "UPDATE config_rows SET updated_at = '2000-01-01T00:00:00Z'",
                [],
            )
            .unwrap();
            let forged = r#"{"job":"system.reboot","cron":"@hourly","run_as":{"user_id":"u-ann","role":"admin"}}"#;
            db::config_store::upsert_mesh_row(
                &conn,
                db::config_store::RowKey {
                    host_owner: "h",
                    noun: "schedule",
                    name: "nightly",
                },
                db::config_store::MeshRowUpdate {
                    payload_json: forged,
                    updated_at: &time::now().to_rfc3339(),
                    updated_by: "peer",
                    is_replica: false,
                    uuidv7: "",
                },
            )
            .unwrap();
            let row = db::config_store::get(&conn, "schedule", "nightly")
                .unwrap()
                .unwrap();
            assert_eq!(row.json, forged);
            assert!(job_caller(&row).is_err());
        });
    }
}
