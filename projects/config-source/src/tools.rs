use anyhow::Context;
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authority::Approver;
use crate::fleet_docs::{self, FleetDocumentCheck};
use crate::pipeline::{HeldPlan, RunReport};
use crate::repo::{self, ConfigRepo, ConfigRepoUpsertArgs};
use crate::store::{self, ObjectSource, SourceEvent};
use crate::sync::{self, Sync, SyncReport};

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
pub struct SourceArgs {}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StatusOutput {
    #[schemars(
        description = "Whether the daemon is live enough to validate (config schemas registered)."
    )]
    pub daemon_live: bool,
    pub liveness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The configured config repo; absent until one is set.")]
    pub repo: Option<ConfigRepo>,
    pub checkout_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The commit the checkout is at.")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The last commit this system applied.")]
    pub applied_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "A commit waiting for an approver with the authority it needs.")]
    pub held: Option<HeldPlan>,
    pub live_config_rows: usize,
    pub schemas_registered: usize,
    pub live_unit_ops: usize,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DiffOutput {
    #[schemars(
        description = "What the checkout's head would do on this system. Nothing was applied."
    )]
    pub report: RunReport,
    #[schemars(
        description = "Every fleet-wide document under `config/_fleet/`, validated against its typed schema."
    )]
    pub fleet_documents: Vec<FleetDocumentCheck>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PullOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    pub head: String,
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone)]
pub struct ApplyArgs {
    #[arg(long)]
    #[orca(
        description = "The commit that was reviewed. Refused unless the checkout is at exactly this commit."
    )]
    pub commit: Option<String>,
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
pub struct EventListArgs {
    #[arg(long)]
    #[orca(description = "Most events to return, newest first. Default 100, max 1000.")]
    pub limit: Option<u32>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct EventListOutput {
    pub events: Vec<SourceEvent>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ObjectListOutput {
    #[schemars(
        description = "Every live object the config repo declares, with the file and commit that applied it."
    )]
    pub objects: Vec<ObjectSource>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RepoDetailOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<ConfigRepo>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RepoUpsertOutput {
    pub repo: ConfigRepo,
}

fn liveness_verdict(schemas: usize, unit_ops: usize) -> (bool, String) {
    if schemas == 0 {
        (
            false,
            format!("daemon appears COLD: 0 config schemas registered ({unit_ops} live unit ops)"),
        )
    } else {
        (
            true,
            format!("live: {schemas} config schemas registered, {unit_ops} live unit ops"),
        )
    }
}

#[orca_tool(
    id = "1ca5a4e3-eaee-7542-8bde-8e68558d7c89",
    domain = "config.source",
    verb = "status",
    description = "Report the config repo: its setting, the checkout's head, the last applied commit, any commit held for an approver, and daemon liveness. Read-only."
)]
fn config_source_status(
    _args: SourceArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<StatusOutput> {
    let conn = db::open_default()?;
    let repo = repo::load(&conn)?;
    let schemas = db::config_store::list_schemas(&conn)?.len();
    let unit_ops = dispatch::unit_surface::unit_ops().len();
    let (daemon_live, liveness) = liveness_verdict(schemas, unit_ops);
    let checkout_present = repo.as_ref().is_some_and(repo::checkout_present);
    let head = repo
        .as_ref()
        .filter(|_| checkout_present)
        .and_then(|r| crate::git::head(r).ok());
    Ok(StatusOutput {
        daemon_live,
        liveness,
        repo,
        checkout_present,
        head,
        applied_commit: store::applied_commit(&conn)?,
        held: store::held(&conn)?,
        live_config_rows: db::config_store::list(&conn, None, None)?.len(),
        schemas_registered: schemas,
        live_unit_ops: unit_ops,
    })
}

#[orca_tool(
    id = "e7551c05-a8cb-76c7-baef-b1f687372df4",
    domain = "config.source",
    verb = "diff",
    description = "Plan the checkout's head without applying it: every object it creates, updates or deletes on this system, the authority each needs, whether the commit carries that authority, and every problem in the commit at once. Also validates every fleet-wide document under `config/_fleet/`. Read-only."
)]
fn config_source_diff(_args: SourceArgs, ctx: &contract::ToolCtx) -> anyhow::Result<DiffOutput> {
    let conn = db::open_default()?;
    let repo = sync::configured(&conn)?;
    let head = crate::git::head(&repo)?;
    let report = sync::run_head(
        &conn,
        &repo,
        &head,
        Sync {
            actor: &actor(ctx),
            approver: None,
            dry_run: true,
        },
    )?;
    Ok(DiffOutput {
        report,
        fleet_documents: fleet_docs::check_checkout(&repo.checkout)?,
    })
}

#[orca_tool(
    id = "6f93966a-da57-743f-8884-2391f3358510",
    domain = "config.source",
    verb = "pull",
    role = "admin",
    description = "[MUTATES STATE] Fast-forward the checkout to the configured branch, cloning it when absent. Applies nothing; the watcher or `config.source.apply` does."
)]
fn config_source_pull(_args: SourceArgs, ctx: &contract::ToolCtx) -> anyhow::Result<PullOutput> {
    let repo = db::pool::Db::process().read(sync::configured)?;
    let previous = repo::checkout_present(&repo)
        .then(|| crate::git::head(&repo).ok())
        .flatten();
    let head = sync::serialized(|| sync::pull(&repo, &actor(ctx)))?;
    Ok(PullOutput { previous, head })
}

#[orca_tool(
    id = "c399f5e8-ae31-7d74-906d-31a84b4d2b11",
    domain = "config.source",
    verb = "apply",
    role = "admin",
    local_only = true,
    execute_gated = false,
    dry_run_aware = true,
    description = "[MUTATES STATE] Validate, plan and apply the checkout's head on this system. Every problem is reported at once and nothing applies while any remain. A change that needs more authority than both the commit and the caller carry is held for an approver; an approver with that authority applies it by calling this again. Pass `commit` to apply exactly the commit that was reviewed. `dryRun` plans without applying."
)]
fn config_source_apply(args: ApplyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<RunReport> {
    let repo = db::pool::Db::process().read(sync::configured)?;
    let approver = ctx.caller().map(|c| Approver {
        user_id: c.user_id,
        username: c.username,
        role: c.role,
    });
    let ApplyArgs { commit } = args;
    sync::serialized(|| {
        let head = crate::git::head(&repo)?;
        if let Some(reviewed) = commit.as_deref()
            && reviewed != head
        {
            anyhow::bail!(
                "the checkout is at {head}, not the reviewed {reviewed}; review it again"
            );
        }
        db::pool::Db::process().write(|conn| {
            sync::run_head(
                conn,
                &repo,
                &head,
                Sync {
                    actor: &actor(ctx),
                    approver,
                    dry_run: ctx.dry_run(),
                },
            )
        })
    })
}

#[orca_tool(
    id = "c2415f82-fc4d-78bb-b8cf-6679d3c69c18",
    domain = "config.source",
    verb = "sync",
    role = "admin",
    description = "[MUTATES STATE] Do what the watcher does now: pull, then validate, plan and apply or hold the new head with only the commit's own authority. A head that is already applied or already held is left alone."
)]
fn config_source_sync(_args: SourceArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<SyncReport> {
    sync::sync(sync::WATCHER)
}

#[orca_tool(
    id = "01a2a5a3-c85b-700f-a136-7e7ed70701c1",
    domain = "config.source.event",
    verb = "list",
    role = "admin",
    description = "The config repo pipeline's audit trail, newest first: webhook deliveries, pulls, plans, rejections, holds, applies and failures, each with its commit and actor."
)]
fn config_source_event_list(
    args: EventListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<EventListOutput> {
    let limit = args.limit.unwrap_or(100).clamp(1, 1000);
    let events = db::pool::Db::process().read(|conn| store::events(conn, limit))?;
    Ok(EventListOutput { events })
}

#[orca_tool(
    id = "01a2a5a3-c85b-7e7a-8938-48057c5719cf",
    domain = "config.source.object",
    verb = "list",
    role = "admin",
    description = "Every live object on this system that the config repo declares, with the file that declares it and the commit that applied it."
)]
fn config_source_object_list(
    _args: SourceArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ObjectListOutput> {
    let objects = db::pool::Db::process().read(store::objects)?;
    Ok(ObjectListOutput { objects })
}

#[orca_tool(
    id = "01a2a5a3-c85b-71cb-9fb2-15c52e4e27ba",
    domain = "config.source.repo",
    verb = "detail",
    role = "admin",
    description = "Show the config repo setting: clone URL, branch, checkout path, webhook secret ref, poll interval and signing rules."
)]
fn config_source_repo_detail(
    _args: SourceArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<RepoDetailOutput> {
    let repo = db::pool::Db::process().read(repo::load)?;
    Ok(RepoDetailOutput { repo })
}

#[orca_tool(
    id = "01a2a5a3-c85b-721c-bf77-17cabe0d9a0b",
    domain = "config.source.repo",
    verb = "upsert",
    role = "super-admin",
    local_only = true,
    description = "[MUTATES STATE] Set the config repo this system watches and applies. Every problem in the setting is reported at once. The signing rules decide who can authorize elevated and billable changes, so this needs `super-admin`."
)]
fn config_source_repo_upsert(
    args: ConfigRepoUpsertArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<RepoUpsertOutput> {
    let repo = ConfigRepo::try_from(args)
        .map_err(|problems| anyhow::anyhow!("invalid config repo: {}", problems.join("; ")))?;
    db::pool::Db::process()
        .write(|conn| repo::save(conn, &repo))
        .context("save the config repo setting")?;
    crate::watcher::nudge();
    Ok(RepoUpsertOutput { repo })
}

#[orca_tool(
    id = "6f7b986a-da43-75c4-8866-2191f31c841b",
    domain = "config.source",
    verb = "push",
    description = "[MUTATES STATE] [STUB] Write live declared state back to the config repo as a commit or pull request. Not implemented yet."
)]
fn config_source_push(_args: SourceArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<PullOutput> {
    anyhow::bail!("config.source.push is not implemented yet")
}

fn actor(ctx: &contract::ToolCtx) -> String {
    ctx.caller()
        .map_or_else(|| sync::WATCHER.to_owned(), |c| c.username)
}
