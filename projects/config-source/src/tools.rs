use anyhow::Context;
use contract::plan::{ExecutionPlan, PlannedChange};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authority::Approver;
use crate::fleet_docs::{self, FleetDocumentCheck};
use crate::git::Git;
use crate::pipeline::{HeldPlan, RunOutcome, RunReport};
use crate::repo::{self, ConfigRepo, ConfigRepoUpsertArgs};
use crate::signers::{self, SignerBinding};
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
        description = "The commit that was reviewed. Required unless `dryRun`; refused unless the checkout is at exactly this commit."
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
#[serde(untagged)]
#[schemars(
    description = "The run's report, or under `dryRun` the plan `plan.apply` runs by `planId`."
)]
pub enum ApplyOutput {
    Report(RunReport),
    Plan(ExecutionPlan),
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SignerListOutput {
    pub signers: Vec<SignerBinding>,
}

#[derive(Debug, Clone, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignerUpsertArgs {
    #[arg(
        long,
        help = "The principal git reports for a verified signature, as listed in the allowed-signers file."
    )]
    #[schemars(
        description = "The principal git reports for a verified signature, as listed in the allowed-signers file."
    )]
    pub principal: String,
    #[arg(long, help = "Id of the orca user, a UUIDv7.")]
    #[schemars(description = "Id of the orca user, a UUIDv7.")]
    pub user_id: utils::id::Id,
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone)]
pub struct SignerDeleteArgs {
    #[arg(long)]
    #[orca(description = "The principal to unbind.")]
    pub principal: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct SignerDeleteOutput {
    pub removed: bool,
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
    role = "admin",
    description = "Report the config repo: its setting, the checkout's head, the last applied commit, any commit held for an approver, and daemon liveness. Read-only."
)]
async fn config_source_status(
    _args: SourceArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<StatusOutput> {
    let (repo, schemas, applied_commit, held, live_config_rows) =
        db::pool::Db::process().read(|conn| {
            Ok((
                repo::load(conn)?,
                db::config_store::list_schemas(conn)?.len(),
                store::applied_commit(conn)?,
                store::held(conn)?,
                db::config_store::count(conn)?,
            ))
        })?;
    let unit_ops = dispatch::unit_surface::unit_ops().len();
    let (daemon_live, liveness) = liveness_verdict(schemas, unit_ops);
    let checkout = match &repo {
        Some(r) => checkout_state(r, ctx).await,
        None => CheckoutState::default(),
    };
    Ok(StatusOutput {
        daemon_live,
        liveness,
        repo,
        checkout_present: checkout.present,
        head: checkout.head,
        applied_commit,
        held,
        live_config_rows,
        schemas_registered: schemas,
        live_unit_ops: unit_ops,
    })
}

#[derive(Debug, Clone, Default)]
struct CheckoutState {
    present: bool,
    head: Option<String>,
}

static CHECKOUTS: std::sync::LazyLock<contract::swr::Swr<CheckoutState>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::new(std::time::Duration::from_secs(30)));

async fn checkout_state(repo: &ConfigRepo, ctx: &contract::ToolCtx) -> CheckoutState {
    let key = format!("{}|{}|{}", repo.url, repo.branch, repo.checkout.display());
    let repo = repo.clone();
    let env = sync::child_env(&ctx.config.env);
    let cached = CHECKOUTS
        .read(&key, move || {
            let (repo, env) = (repo.clone(), env.clone());
            async move {
                tokio::task::spawn_blocking(move || {
                    let present = repo::checkout_present(&repo);
                    let head = present
                        .then(|| Git::new(&repo, env, None).head().ok())
                        .flatten();
                    CheckoutState { present, head }
                })
                .await
                .map_err(anyhow::Error::from)
            }
        })
        .await;
    cached.value.as_deref().cloned().unwrap_or_default()
}

#[orca_tool(
    id = "e7551c05-a8cb-76c7-baef-b1f687372df4",
    domain = "config.source",
    verb = "diff",
    role = "admin",
    description = "Plan the checkout's head without applying it: every object it creates, updates, adopts or deletes on this system, the authority each needs, the commit that introduced it and whether that commit carries the authority, and every problem in the commit at once. Also validates every fleet-wide document under `config/_fleet/`. Read-only."
)]
fn config_source_diff(_args: SourceArgs, ctx: &contract::ToolCtx) -> anyhow::Result<DiffOutput> {
    let repo = db::pool::Db::process().read(sync::configured)?;
    let git = Git::new(&repo, sync::child_env(&ctx.config.env), None);
    sync::serialized(|| {
        let head = git.head()?;
        let tree = git.tree(&head, crate::pipeline::CONFIG_DIR)?;
        let report = db::pool::Db::process().read(|conn| {
            sync::run_head(
                conn,
                &git,
                &repo,
                &head,
                Sync {
                    actor: &actor(ctx),
                    approver: None,
                    reviewed: None,
                    dry_run: true,
                },
            )
        })?;
        Ok(DiffOutput {
            report,
            fleet_documents: fleet_docs::check_tree(&tree),
        })
    })
}

#[orca_tool(
    id = "6f93966a-da57-743f-8884-2391f3358510",
    domain = "config.source",
    verb = "pull",
    role = "admin",
    description = "Fast-forward the checkout to the configured branch, cloning it when absent. Applies nothing; the watcher or `config.source.apply` does."
)]
fn config_source_pull(_args: SourceArgs, ctx: &contract::ToolCtx) -> anyhow::Result<PullOutput> {
    let repo = db::pool::Db::process().read(sync::configured)?;
    let git = sync::open_git(&repo, &ctx.config.env)?;
    let previous = repo::checkout_present(&repo)
        .then(|| git.head().ok())
        .flatten();
    let head = sync::serialized(|| sync::pull(&git, &repo, &actor(ctx)))?;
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
    description = "Validate, plan and apply the checkout's head on this system. Every problem is reported at once and nothing applies while any remain. A change whose introducing commit lacks the authority it needs is held. An approver with that authority lifts the hold by calling this with `commit` set to the held commit; the approval covers exactly the commits that introduced the held changes. `dryRun` plans without applying."
)]
fn config_source_apply(args: ApplyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<ApplyOutput> {
    let inputs = serde_json::to_value(&args)?;
    let repo = db::pool::Db::process().read(sync::configured)?;
    let git = Git::new(&repo, sync::child_env(&ctx.config.env), None);
    let approver = ctx.caller().map(|c| Approver {
        user_id: c.user_id,
        username: c.username,
        role: c.role,
    });
    let ApplyArgs { commit } = args;
    sync::serialized(|| {
        let head = git.head()?;
        reviewed_head(&head, commit.as_deref(), ctx.dry_run())?;
        let report = sync::run_pooled(
            &git,
            &repo,
            &head,
            Sync {
                actor: &actor(ctx),
                approver,
                reviewed: commit.as_deref(),
                dry_run: ctx.dry_run(),
            },
        )?;
        Ok(if ctx.dry_run() {
            ApplyOutput::Plan(execution_plan(inputs, &report))
        } else {
            ApplyOutput::Report(report)
        })
    })
}

fn reviewed_head(head: &str, commit: Option<&str>, dry_run: bool) -> anyhow::Result<()> {
    match commit {
        Some(reviewed) if reviewed != head => {
            anyhow::bail!("the checkout is at {head}, not the reviewed {reviewed}; review it again")
        }
        Some(_) => Ok(()),
        None if dry_run => Ok(()),
        None => anyhow::bail!(
            "applying needs `commit` set to the reviewed head {head}; review it with `dryRun` first"
        ),
    }
}

fn execution_plan(inputs: utils::json::ConfigJson, report: &RunReport) -> ExecutionPlan {
    let changes = report
        .plan
        .changes
        .iter()
        .map(|c| {
            let action = serde_json::to_value(c.action)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            let authorized = if c.authorized {
                "authorized"
            } else {
                "not authorized"
            };
            PlannedChange::new(c.key.to_string(), action).with_detail(format!(
                "{} {authorized}; introduced by {}",
                c.needs_label(),
                c.introduced_by
            ))
        })
        .collect();
    let mut plan = ExecutionPlan::generic("config.source.apply", inputs.into())
        .detailed(crate::pipeline::summary(&report.plan), changes);
    for problem in &report.plan.problems {
        plan = plan.refuse(problem.path.clone(), problem.message.clone());
    }
    if report.outcome == RunOutcome::Held {
        plan = plan.refuse(
            report.plan.commit.clone(),
            "a change needs more authority than its commit carries; a super-admin approves it with `commit` set to this commit",
        );
    }
    plan
}

#[orca_tool(
    id = "c2415f82-fc4d-78bb-b8cf-6679d3c69c18",
    domain = "config.source",
    verb = "sync",
    role = "admin",
    description = "Do what the watcher does now: pull, then validate, plan and apply or hold the new head with only the authority of the commits that introduced each change. A head that is already applied, held or rejected is left alone."
)]
fn config_source_sync(_args: SourceArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SyncReport> {
    sync::sync(&actor(ctx), &ctx.config.env)
}

#[orca_tool(
    id = "01a2ae24-e7ab-7ba8-892d-7d6780c1b126",
    domain = "config.source.signer",
    verb = "list",
    role = "admin",
    description = "Every signing principal bound to an orca user. A verified commit carries the bound user's authority; an unbound signer carries none."
)]
fn config_source_signer_list(
    _args: SourceArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SignerListOutput> {
    let signers = db::pool::Db::process().read(signers::list)?;
    Ok(SignerListOutput { signers })
}

#[orca_tool(
    id = "01a2ae24-e7ac-7f32-b22f-f7d3fd91aad0",
    domain = "config.source.signer",
    verb = "upsert",
    role = "super-admin",
    local_only = true,
    description = "Bind a signing principal from the allowed-signers file to an orca user, so commits it signs carry that user's authority. Kept on this system only; it never replicates."
)]
fn config_source_signer_upsert(
    args: SignerUpsertArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SignerBinding> {
    let SignerUpsertArgs { principal, user_id } = args;
    db::pool::Db::process().write(|conn| signers::bind(conn, &principal, &user_id, &actor(ctx)))
}

#[orca_tool(
    id = "01a2ae24-e7ac-71dc-9b86-deeba2571f82",
    domain = "config.source.signer",
    verb = "delete",
    role = "super-admin",
    local_only = true,
    description = "Remove a signing principal's binding; commits it signs then carry no authority."
)]
fn config_source_signer_delete(
    args: SignerDeleteArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SignerDeleteOutput> {
    let SignerDeleteArgs { principal } = args;
    let removed =
        db::pool::Db::process().write(|conn| signers::unbind(conn, &principal, &actor(ctx)))?;
    Ok(SignerDeleteOutput { removed })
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
    description = "Set the config repo this system watches and applies. Every problem in the setting is reported at once. The signing rules decide who can authorize elevated and billable changes, so this needs `super-admin`."
)]
fn config_source_repo_upsert(
    args: ConfigRepoUpsertArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<RepoUpsertOutput> {
    let repo = ConfigRepo::try_from(args)
        .map_err(|problems| anyhow::anyhow!("invalid config repo: {}", problems.join("; ")))?;
    db::pool::Db::process()
        .write(|conn| repo::replace(conn, &repo, &actor(ctx)))
        .context("save the config repo setting")?;
    crate::watcher::nudge();
    Ok(RepoUpsertOutput { repo })
}

fn actor(ctx: &contract::ToolCtx) -> String {
    ctx.caller()
        .map_or_else(|| sync::WATCHER.to_owned(), |c| c.username)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{ChangeAction, ObjectChange, SourcePlan};
    use contract::config_format::{ObjectKey, RequiredAuthority};

    fn report(outcome: RunOutcome) -> RunReport {
        let mut plan = SourcePlan::default();
        "c-1".clone_into(&mut plan.commit);
        plan.changes.push(ObjectChange {
            key: ObjectKey {
                host_owner: "h".to_owned(),
                noun: "service".to_owned(),
                name: "media-1".to_owned(),
            },
            action: ChangeAction::Delete,
            authority: RequiredAuthority::Elevated,
            path: "config/h/services.toml".to_owned(),
            introduced_by: "c-1".to_owned(),
            attributed: true,
            authorized: outcome != RunOutcome::Held,
            live_before: None,
        });
        RunReport {
            outcome,
            plan,
            identities: Vec::new(),
            approver: None,
        }
    }

    #[test]
    fn an_apply_needs_the_reviewed_commit() {
        assert!(reviewed_head("c-1", None, false).is_err());
        assert!(reviewed_head("c-1", Some("c-2"), false).is_err());
        assert!(reviewed_head("c-1", Some("c-1"), false).is_ok());
        assert!(reviewed_head("c-1", None, true).is_ok());
    }

    #[test]
    fn a_dry_run_is_a_detailed_plan_that_plan_apply_can_run() {
        let inputs = serde_json::json!({ "commit": "c-1" });
        let planned = execution_plan(inputs.clone(), &report(RunOutcome::Planned));
        assert!(planned.detailed);
        assert!(planned.refusals.is_empty());
        assert_eq!(planned.changes.len(), 1);
        assert_eq!(planned.changes[0].action, "delete");
        assert!(planned.summary.contains("c-1"));
        let held = execution_plan(inputs, &report(RunOutcome::Held));
        assert_eq!(
            held.refusals.len(),
            1,
            "a held plan is refused by plan.apply"
        );
    }
}
