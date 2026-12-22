//! Schedule tools — operator view + control over the in-process scheduler.
//!
//! Schedule rows live in `config_rows` (noun = `schedule`); the scheduler
//! loop reads them every minute (see `server::scheduler`). These verbs
//! give operators visibility and an "invoke now" escape hatch.
//!
//! No `install` verb: schedules are in-process. Setting a `schedule` row
//! via `orca config upsert schedule …` is the install step.
//!
//! Lives in `db` (the crate that owns the rows) — proof-of-shape for
//! content crates carrying their own tools. The body calls
//! `crate::config_store` / `crate::scheduler_runs` directly without going
//! through any service trait.

use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleEntry {
    #[schemars(description = "Row name (the `name` column in config_rows).")]
    pub name: String,
    #[schemars(description = "Canonical tool name to invoke (e.g. `host.backup.run`).")]
    pub job: String,
    #[schemars(description = "Cron expression as stored.")]
    pub cron: String,
    #[schemars(description = "Next firing time (RFC3339, UTC) if the cron parses, else null.")]
    pub next_run: Option<String>,
    #[schemars(description = "host_owner of the schedule row.")]
    pub host_owner: String,
    #[schemars(description = "True if this is a replica from another owner.")]
    pub is_replica: bool,
}

#[derive::orca_struct(args)]
#[derive(Debug)]
pub struct ScheduleListArgs {
    #[arg(long)]
    #[orca(description = "Filter by host_owner.")]
    pub host: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListOutput {
    pub schedules: Vec<ScheduleEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total schedules across all pages.")]
    pub total: Option<u64>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct JobStatus {
    pub job_name: String,
    pub last_run_started: Option<String>,
    pub last_run_finished: Option<String>,
    pub last_run_ok: Option<bool>,
    pub last_run_error: Option<String>,
    pub last_run_duration_ms: Option<i64>,
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which facet `schedule.detail` reports. `status` (per-job last-run history) is the only view today; more fold in here as the enum grows."
)]
pub enum ScheduleDetailView {
    #[default]
    Status,
}

#[derive::orca_struct(args)]
#[derive(Debug)]
pub struct ScheduleStatusArgs {
    #[arg(long, value_enum, default_value = "status")]
    #[serde(default)]
    #[orca(description = "Which facet to report. Defaults to `status`.")]
    pub view: ScheduleDetailView,
    #[orca(description = "If provided, return only this job's status.")]
    pub job: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct ScheduleStatusOutput {
    pub jobs: Vec<JobStatus>,
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug)]
pub struct ScheduleOwnerListArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct OwnerlessSchedule {
    pub name: String,
    pub job: String,
    pub reason: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct ScheduleOwnerListOutput {
    pub ownerless: Vec<OwnerlessSchedule>,
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(
    description = "The `schedule.create` action. Only `run` today; the discriminant keeps the surface six-verb-uniform."
)]
pub enum ScheduleCreateAction {
    #[default]
    #[orca(description = "Invoke the row's job immediately, out-of-band from the loop.")]
    Run,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct ScheduleRunArgs {
    #[arg(long, value_enum, default_value = "run")]
    #[serde(default)]
    #[schemars(description = "Which create action to run. Defaults to `run`.")]
    #[arg(help = "Which create action to run. Defaults to `run`.")]
    pub action: ScheduleCreateAction,
    #[schemars(
        description = "Schedule row name (the `name` in config_rows). Invokes the row's `job` immediately, out-of-band from the scheduler loop."
    )]
    #[arg(
        help = "Schedule row name (the `name` in config_rows). Invokes the row's `job` immediately, out-of-band from the scheduler loop."
    )]
    pub name: String,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRunOutput {
    pub job: String,
    pub ok: bool,
    pub duration_ms: i64,
    pub error: Option<String>,
}

// ── Native support ───────────────────────────────────────────────────────────

mod native_support {
    use serde::Deserialize;

    use contract::JsonAny;
    use utils::schedule::Schedule;

    #[derive(Deserialize)]
    pub(super) struct ScheduleRow {
        pub job: String,
        pub cron: String,
        #[serde(default)]
        pub args: Option<JsonAny>,
    }

    /// The next firing time of `cron_expr` as an RFC 3339 string, or `None` if
    /// the expression is invalid or has no future occurrence. Cron parsing
    /// (including 5-field normalization) and the datetime lib are hidden behind
    /// `utils::schedule`.
    pub(super) fn next_run(cron_expr: &str) -> Option<String> {
        Schedule::parse(cron_expr)
            .ok()?
            .next_from_now()
            .map(|t| t.to_rfc3339())
    }
}

// ── Tools ────────────────────────────────────────────────────────────────────

#[orca_tool(
    id = "005706de-75a2-7fd2-b0b3-943af4197213",
    domain = "schedule",
    verb = "list",
    description = "List schedule rows with their next firing time."
)]
fn schedule_list(
    args: ScheduleListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ScheduleListOutput> {
    let conn = db::open_default()?;
    let rows = db::config_store::list(&conn, Some("schedule"), args.host.as_deref())?;
    let schedules: Vec<ScheduleEntry> = rows
        .into_iter()
        .filter_map(|row| {
            let parsed: native_support::ScheduleRow = serde_json::from_str(&row.json).ok()?;
            Some(ScheduleEntry {
                name: row.name,
                next_run: native_support::next_run(&parsed.cron),
                job: parsed.job,
                cron: parsed.cron,
                host_owner: row.host_owner,
                is_replica: row.is_replica,
            })
        })
        .collect();
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(schedules, &params);
    Ok(ScheduleListOutput {
        schedules: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[orca_tool(
    id = "1584ed5b-b9ee-7507-b55c-d4cf9fb2e1ba",
    domain = "schedule",
    verb = "detail",
    description = "Show per-job last-run status from the scheduler_runs history. `view=status` (the default and only view) reports the run history."
)]
fn schedule_status(
    args: ScheduleStatusArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ScheduleStatusOutput> {
    let ScheduleDetailView::Status = args.view;
    let conn = db::open_default()?;
    let runs = match args.job {
        Some(job) => db::scheduler_runs::last(&conn, &job)?
            .into_iter()
            .collect::<Vec<_>>(),
        None => db::scheduler_runs::last_per_job(&conn)?,
    };
    let jobs = runs
        .into_iter()
        .map(|r| JobStatus {
            job_name: r.job_name,
            last_run_started: Some(r.started_at),
            last_run_finished: Some(r.finished_at),
            last_run_ok: Some(r.ok),
            last_run_error: r.error,
            last_run_duration_ms: Some(r.duration_ms),
        })
        .collect();
    Ok(ScheduleStatusOutput { jobs })
}

#[orca_tool(
    id = "e600a7c1-8727-7291-bbcf-7031dcef8368",
    domain = "schedule.owner",
    verb = "list",
    role = "admin",
    remote_admin = true,
    description = "List this host's schedules that the scheduler refuses to run for want of a valid local owner. Re-save each one to take ownership; nothing is assigned."
)]
fn schedule_owner_list(
    _args: ScheduleOwnerListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ScheduleOwnerListOutput> {
    let conn = db::open_default()?;
    let rows = db::config_store::list(&conn, Some("schedule"), None)?;
    drop(conn);
    let ownerless = rows
        .into_iter()
        .filter(|row| !row.is_replica)
        .filter_map(|row| {
            let reason = crate::scheduler::ownerless_reason(&row)?;
            let job = serde_json::from_str::<native_support::ScheduleRow>(&row.json)
                .map_or_else(|_| String::new(), |p| p.job);
            Some(OwnerlessSchedule {
                name: row.name,
                job,
                reason,
            })
        })
        .collect();
    Ok(ScheduleOwnerListOutput { ownerless })
}

#[orca_tool(
    id = "60601db1-933a-7842-b736-2061454206fb",
    domain = "schedule",
    verb = "create",
    description = "[MUTATES STATE] Invoke a scheduled job immediately, out-of-band from the loop. Useful for testing schedule wiring without waiting for the next firing. `action=run` (the default and only action) runs the row's job now."
)]
async fn schedule_run(
    args: ScheduleRunArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ScheduleRunOutput> {
    let ScheduleCreateAction::Run = args.action;
    let conn = db::open_default()?;
    let row = db::config_store::get(&conn, "schedule", &args.name)?
        .ok_or_else(|| anyhow::anyhow!("no schedule named '{}'", args.name))?;
    drop(conn);

    let parsed: native_support::ScheduleRow = serde_json::from_str(&row.json)
        .map_err(|e| anyhow::anyhow!("malformed schedule row: {e}"))?;
    anyhow::ensure!(
        mesh::custody_cleared(ctx) || !dispatch::tool_roles::is_custody(&parsed.job),
        "schedule job '{}' is a custody tool; a mesh caller must present a CA proof",
        parsed.job
    );

    // Dispatch the scheduled job through the shared inventory. The free-fn
    // dispatcher walks `inventory::iter::<ToolRegistration>` directly — no
    // service-bag handoff. CLI invocations still work because the inventory
    // slice is populated at link time regardless of daemon state.
    let args_value = parsed.args.map_or_else(|| serde_json::json!({}), |j| j.0);
    let t0 = std::time::Instant::now();
    let outcome = dispatch::dispatch(&parsed.job, args_value, ctx).await;
    let duration_ms = i64::try_from(t0.elapsed().as_millis()).unwrap_or(i64::MAX);
    let (ok, error) = match &outcome {
        Ok(_) => (true, None),
        Err(e) => (false, Some(format!("{e:#}"))),
    };
    Ok(ScheduleRunOutput {
        job: parsed.job,
        ok,
        duration_ms,
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_tools_register_from_db_crate() {
        let names = dispatch::names();
        assert!(names.contains(&"schedule.list"), "got: {names:?}");
        assert!(names.contains(&"schedule.detail"), "got: {names:?}");
        assert!(names.contains(&"schedule.create"), "got: {names:?}");
        assert!(names.contains(&"schedule.owner.list"), "got: {names:?}");
    }

    #[test]
    fn schedule_run_over_the_mesh_refuses_a_custody_job_without_a_ca_proof() {
        let dir = tempfile::tempdir().unwrap();
        system::host_identity::init(dir.path()).ok();
        db::with_thread_db_path(&dir.path().join("sched.db"), || {
            let conn = db::open_default().unwrap();
            db::config_store::set(
                &conn,
                "h",
                db::config_store::RowKey {
                    host_owner: "h",
                    noun: "schedule",
                    name: "nightly",
                },
                r#"{"job":"x.custody_job","cron":"@hourly"}"#,
                "u",
            )
            .unwrap();
            drop(conn);
            let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(
                contract::config::Config::load().unwrap(),
            ));
            ctx.register_service(mesh::RelayingPeer("peer-a".into()));
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let Err(err) = rt.block_on(schedule_run(
                ScheduleRunArgs {
                    name: "nightly".into(),
                    action: ScheduleCreateAction::Run,
                },
                &ctx,
            )) else {
                panic!("a custody job ran for a mesh caller without a CA proof");
            };
            assert!(err.to_string().contains("CA proof"), "got: {err}");
        });
    }
}
