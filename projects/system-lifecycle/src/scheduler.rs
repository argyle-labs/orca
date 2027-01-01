use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use contract::{JsonAny, ToolCtx};
use system::schedule::Schedule;
use tracing::{info, warn};
use utils::time::{self, Timestamp};

use system::periodic;

const TICK_INTERVAL: Duration = Duration::from_mins(1);

#[orca::object(deserialize_only, no_schema, verbatim)]
struct ScheduleRow {
    job: String,
    cron: String,
    args: Option<JsonAny>,
}

fn job_caller(row: &db::config_store::ConfigRow) -> Result<contract::CallerIdentity> {
    db::pool::Db::process().read(|conn| {
        let owner = db::schedule_owners::get(conn, &row.name)?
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
        let user = identities::users::find_by_id(conn, &owner.user_id)?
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
            tool_domain: None,
    })
    })
}

#[must_use]
pub fn ownerless_reason(row: &db::config_store::ConfigRow) -> Option<String> {
    job_caller(row).err().map(|e| format!("{e:#}"))
}

async fn dispatch_as_owner(
    job: &str,
    args: JsonAny,
    row: &db::config_store::ConfigRow,
    ctx: &ToolCtx,
) -> Result<()> {
    let caller = job_caller(row)?;
    let mut job_ctx = ctx.clone();
    job_ctx.set_caller(Some(caller.clone()));
    job_ctx.set_verified_caller(Some(caller));
    dispatch::dispatch(job, args.0, &job_ctx).await?;
    Ok(())
}

#[must_use]
pub fn spawn(ctx: Arc<ToolCtx>) -> tokio::task::JoinHandle<()> {
    let daemon_start = time::now();
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "scheduler.run",
            initial_delay: Duration::from_secs(5),
            interval: TICK_INTERVAL,
            record: periodic::Record::Every,
        },
        periodic::boxed(move || {
            let ctx = Arc::clone(&ctx);
            async move { tick(&ctx, daemon_start).await }
        }),
    )
}

async fn tick(ctx: &ToolCtx, daemon_start: Timestamp) -> Result<()> {
    let rows = db::pool::Db::process()
        .read(|conn| db::config_store::list(conn, Some("schedule"), None))?;

    let now = time::now();

    for row in rows {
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

        let args = parsed
            .args
            .unwrap_or_else(|| JsonAny(serde_json::json!({})));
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

        drop(db::pool::Db::process().write(|conn| {
            db::scheduler_runs::record(
                conn,
                db::scheduler_runs::RunRecord {
                    job_name: &job_name,
                    started_at: &started_at.to_rfc3339(),
                    finished_at: &finished_at.to_rfc3339(),
                    ok,
                    error: error.as_deref(),
                    duration_ms: i64::try_from(t0.elapsed().as_millis()).unwrap_or(i64::MAX),
                },
            )
        }));
    }
    Ok(())
}

fn is_due(
    schedule: &Schedule,
    job_name: &str,
    daemon_start: Timestamp,
    now: Timestamp,
) -> Result<bool> {
    let last = db::pool::Db::process().read(|conn| db::scheduler_runs::last(conn, job_name))?;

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
        let s = Schedule::parse("0 * * * *").unwrap();
        assert!(s.next_from_now().is_some());
    }

    #[test]
    fn is_due_returns_false_for_recently_run_job() {
        let schedule = Schedule::parse("@hourly").unwrap();
        let now = time::now();
        assert!(!schedule.is_due(now, now));
    }

    fn saved(json: &str, role: &str) -> db::config_store::ConfigRow {
        db::pool::Db::process()
            .write(|conn| {
                db::config_store::set(
                    conn,
                    &db::config_store::local_system_id(conn),
                    db::config_store::RowKey {
                        host_owner: &db::config_store::local_system_id(conn),
                        noun: "schedule",
                        name: "nightly",
                    },
                    json,
                    "u-ann",
                )
                .unwrap();
                db::schedule_owners::set(
                    conn,
                    &db::schedule_owners::ScheduleOwner {
                        name: "nightly".to_owned(),
                        user_id: "u-ann".into(),
                        role: role.into(),
                        row_sha256: db::schedule_owners::digest(
                            &db::config_store::local_system_id(conn),
                            "nightly",
                            json,
                        ),
                        custody_cleared: true,
                    },
                )
                .unwrap();
                db::config_store::get(conn, "schedule", "nightly")
            })
            .unwrap()
            .unwrap()
    }

    #[test]
    fn jobs_run_as_their_owner_never_above_the_owners_current_role() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("sched.db"), || {
            db::pool::Db::process()
                .write(|conn| {
                    identities::users::insert(
                        conn,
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

                    let demoted = job_caller(&saved(json, "admin")).unwrap();
                    assert_eq!(
                        (
                            demoted.user_id.as_str(),
                            demoted.role.as_str(),
                            demoted.can_mutate
                        ),
                        ("u-ann", "member", false)
                    );
                    assert_eq!(job_caller(&saved(json, "read")).unwrap().role, "read");
                    assert!(job_caller(&saved(json, "bogus")).is_err());

                    assert!(ownerless_reason(&saved(json, "admin")).is_none());
                    db::config_store::set(
                        conn,
                        &db::config_store::local_system_id(conn),
                        db::config_store::RowKey {
                            host_owner: &db::config_store::local_system_id(conn),
                            noun: "schedule",
                            name: "legacy",
                        },
                        json,
                        "cli",
                    )
                    .unwrap();
                    let legacy = db::config_store::get(conn, "schedule", "legacy")
                        .unwrap()
                        .unwrap();
                    assert!(
                        ownerless_reason(&legacy)
                            .unwrap()
                            .contains("no local owner")
                    );

                    conn.execute("DELETE FROM users WHERE id = 'u-ann'", [])
                        .unwrap();
                    assert!(job_caller(&saved(json, "admin")).is_err());
                    Ok(())
                })
                .unwrap();
        });
    }

    #[test]
    fn a_peer_planted_schedule_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("sched.db"), || {
            db::pool::Db::process().write(|conn| {
            identities::users::insert(
                conn,
                &identities::users::NewUser {
                    id: "u-ann",
                    username: "ann",
                    password_hash: "x",
                    role: "admin",
                    now: "2026-01-01T00:00:00Z",
                },
            )
            .unwrap();
            saved(r#"{"job":"x.y","cron":"@hourly"}"#, "admin");
            conn.execute(
                "UPDATE config_rows SET updated_at = '2000-01-01T00:00:00Z'",
                [],
            )
            .unwrap();
            let forged = r#"{"job":"system.reboot","cron":"@hourly","run_as":{"user_id":"u-ann","role":"admin"}}"#;
            let forged_at = time::now().to_rfc3339();
            db::testing::replicated_config_row(
                conn,
                db::config_store::RowKey {
                    host_owner: &db::config_store::local_system_id(conn),
                    noun: "schedule",
                    name: "nightly",
                },
                forged,
                &forged_at,
            )
            .unwrap();
            let row = db::config_store::get(conn, "schedule", "nightly")
                .unwrap()
                .unwrap();
            assert_eq!(row.json, forged);
            assert!(job_caller(&row).is_err());
            Ok(())
            })
            .unwrap();
        });
    }
}
