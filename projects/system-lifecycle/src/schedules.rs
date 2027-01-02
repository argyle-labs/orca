use anyhow::Result;
use contract::JsonAny;
use contract::ToolCtx;
use contract::api::Mutation;
use contract::paging::{Page, PageParams};
use contract::resource::{SubList, SubResource, SubResourceDecl};
use mesh::systems::SystemKey;
use orca::tool_registry::resource::{PostArgs, SubListArgs, SubListTool, SubPostTool};
use system::schedule::Schedule;
use utils::BoxFuture;

#[orca::object(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
struct ScheduleRow {
    job: String,
    cron: String,
    args: Option<JsonAny>,
}

#[orca::object(
    sublist_of = "systems/schedules",
    description = "A job this system runs on a cron schedule, with its next and last run."
)]
pub struct SystemSchedule {
    pub name: String,
    #[orca(description = "The tool the schedule runs.")]
    pub job: String,
    pub cron: String,
    #[orca(
        optional,
        description = "Next run (RFC 3339, UTC); `null` when the cron does not parse."
    )]
    pub next_run: Option<String>,
    #[orca(optional)]
    pub last_run_ok: Option<bool>,
    #[orca(optional)]
    pub last_run_started: Option<String>,
    #[orca(optional)]
    pub last_run_error: Option<String>,
    #[orca(
        optional,
        description = "Why the scheduler refuses to run it; re-save it to take ownership."
    )]
    pub ownerless: Option<String>,
}

fn on_this_system(key: &SystemKey) -> bool {
    key.id.as_str() == system::host_identity::machine_id()
}

fn next_run(cron: &str) -> Option<String> {
    Schedule::parse(cron)
        .ok()?
        .next_from_now()
        .map(|t| t.to_rfc3339())
}

fn schedules_here() -> Result<Vec<SystemSchedule>> {
    let (rows, runs) = db::pool::Db::process().read(|conn| {
        Ok((
            db::config_store::list(conn, Some("schedule"), None)?,
            db::scheduler_runs::last_per_job(conn)?,
        ))
    })?;
    Ok(rows
        .into_iter()
        .filter(|row| !row.is_replica)
        .filter_map(|row| {
            let parsed: ScheduleRow = serde_json::from_str(&row.json).ok()?;
            let run = runs.iter().find(|r| r.job_name == parsed.job);
            Some(SystemSchedule {
                ownerless: crate::scheduler::ownerless_reason(&row),
                name: row.name,
                next_run: next_run(&parsed.cron),
                last_run_ok: run.map(|r| r.ok),
                last_run_started: run.map(|r| r.started_at.clone()),
                last_run_error: run.and_then(|r| r.error.clone()),
                job: parsed.job,
                cron: parsed.cron,
            })
        })
        .collect())
}

impl SubList for SystemSchedule {
    type Of = mesh::MeshInstance;
    type Item = Self;

    fn list(key: SystemKey, page: PageParams, ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            if !on_this_system(&key) {
                let id = key.id.to_string();
                let args = SubListArgs {
                    key,
                    cursor: page.cursor,
                    limit: page.limit,
                };
                return dispatch::cli::exec_remote::<SubListTool<Self>>(&id, args, ctx).await;
            }
            Ok(Page::from_slice(schedules_here()?, &page))
        })
    }
}

#[orca::object(args, no_default, description = "Run one schedule now, out of band.")]
pub struct RunScheduleBody {
    #[arg(long)]
    #[orca(description = "The schedule's name, from `systems/{id}/schedules`.")]
    pub name: String,
}

#[orca::object(description = "What an out-of-band schedule run did.")]
pub struct ScheduleRun {
    pub job: String,
    pub ok: bool,
    pub duration_ms: i64,
    #[orca(optional)]
    pub error: Option<String>,
}

#[orca::object(plain, sub_of = "systems/run_schedule")]
#[derive(Debug, Clone, Copy)]
pub struct SystemRunSchedule;

async fn run_here(name: &str, ctx: &ToolCtx) -> Result<ScheduleRun> {
    let row = db::pool::Db::process()
        .read(|conn| db::config_store::get(conn, "schedule", name))?
        .ok_or_else(|| anyhow::anyhow!("no schedule named '{name}'"))?;
    let parsed: ScheduleRow = serde_json::from_str(&row.json)
        .map_err(|e| anyhow::anyhow!("malformed schedule row: {e}"))?;
    anyhow::ensure!(
        mesh::custody_cleared(ctx) || !dispatch::tool_roles::is_custody(&parsed.job),
        "schedule job '{}' is a custody tool; a mesh caller must present a CA proof",
        parsed.job
    );
    let args = parsed.args.map_or_else(|| serde_json::json!({}), |j| j.0);
    let t0 = std::time::Instant::now();
    let outcome = dispatch::dispatch(&parsed.job, args, ctx).await;
    Ok(ScheduleRun {
        job: parsed.job,
        ok: outcome.is_ok(),
        duration_ms: i64::try_from(t0.elapsed().as_millis()).unwrap_or(i64::MAX),
        error: outcome.err().map(|e| format!("{e:#}")),
    })
}

impl SubResource for SystemRunSchedule {
    type Of = mesh::MeshInstance;
    type Body = RunScheduleBody;
    type Output = ScheduleRun;

    fn post(
        key: SystemKey,
        body: RunScheduleBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<ScheduleRun>>> {
        Box::pin(async move {
            if !on_this_system(&key) {
                let id = key.id.to_string();
                return dispatch::cli::exec_remote::<SubPostTool<Self>>(
                    &id,
                    PostArgs { key, body },
                    ctx,
                )
                .await;
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "systems",
                    key.id.as_str(),
                    format!("schedule `{}` would run now", body.name),
                    "create",
                ));
            }
            Ok(Mutation::Applied {
                value: run_here(&body.name, ctx).await?,
            })
        })
    }
}
