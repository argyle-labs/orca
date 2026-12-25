use std::path::Path;

use anyhow::{Context, Result};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system::system_id::SystemId;
use system::update_state::Channel;

use crate::machine::{ControlAction, apply_control};
use crate::plan::{PlanState, RollTargetStatus, RolloutPlan};
use crate::policy::{POLICY_FILE, PolicyDocument, RolloutPolicy, UpdateMode};
use crate::release::Artifact;
use crate::roll::{AuditEntry, AuditOutcome, DbBook, update_plan};
use crate::roster::{self, RosterEntry};
use crate::store::{self, AppliedPolicy, PolicyActor};

const HANDOVER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
pub struct PolicyDetailArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PolicyDetailOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The applied policy. Absent until one is applied from meerkat.")]
    pub policy: Option<PolicyView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why there is no policy, when there is none.")]
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PolicyView {
    #[schemars(
        description = "sha256 of the applied document; every plan and audit entry records it."
    )]
    pub revision: String,
    #[schemars(description = "Where the document was applied from.")]
    pub origin: String,
    pub applied_at: String,
    #[schemars(
        description = "The operator who applied it. Automatic rolls act with their authority."
    )]
    pub applied_by: String,
    pub document: PolicyDocument,
    #[schemars(
        description = "What the policy means for every system in the fleet roster and every system it names, in roll order."
    )]
    pub systems: Vec<SystemPolicyView>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SystemPolicyView {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The system's hostname from the fleet roster; absent when the policy names a system the roster does not know."
    )]
    pub host: Option<String>,
    pub update: UpdateMode,
    pub channel: Channel,
    #[schemars(
        description = "The ring it rolls in: `canary`, a named ring, `fleet` for systems in no ring, or `controller` for the controller, which always rolls last on its own."
    )]
    pub ring: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The UTC maintenance window that gates it; absent means it never updates automatically."
    )]
    pub window: Option<String>,
}

#[derive::orca_struct(args)]
#[derive(Debug)]
pub struct PolicyApplyArgs {
    #[arg(long)]
    #[orca(
        description = "The sha256 revision that was reviewed (from a dry run). When given, the apply is refused unless the committed document is exactly that revision."
    )]
    pub revision: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PolicyApplyOutcome {
    #[schemars(description = "Dry run: the document is valid and would be applied.")]
    Validated,
    #[schemars(description = "The document is now the applied policy.")]
    Applied,
    #[schemars(
        description = "The applied policy already has this revision; the applying operator is recorded as its authority."
    )]
    Unchanged,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PolicyChangeKind {
    Added,
    Removed,
    Changed,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One difference between the applied policy and the document being applied."
)]
pub struct PolicyChange {
    #[schemars(
        description = "`controller`, `defaults`, `canary`, `window`, `ring`, `system` or `plugin`."
    )]
    pub section: String,
    #[schemars(
        description = "The window, ring or plugin name, or the system id; empty for a single section."
    )]
    pub item: String,
    pub change: PolicyChangeKind,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoverOutcome {
    #[schemars(description = "The system held a policy naming another controller and dropped it.")]
    Retired,
    #[schemars(description = "The system holds no rollout policy.")]
    NotHeld,
    #[schemars(description = "The system already holds a policy naming this controller.")]
    Kept,
    #[schemars(description = "The system could not be reached; it may still hold a stale policy.")]
    Unreachable,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HandoverResult {
    pub host: String,
    pub outcome: HandoverOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PolicyApplyOutput {
    pub outcome: PolicyApplyOutcome,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_revision: Option<String>,
    #[schemars(description = "The file the policy was read from.")]
    pub origin: String,
    #[schemars(
        description = "What changes relative to the applied policy; everything is `added` on a first apply."
    )]
    pub changes: Vec<PolicyChange>,
    #[schemars(
        description = "Every other system asked to drop a policy naming a different controller, so only one controller ever rolls."
    )]
    pub handover: Vec<HandoverResult>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct PolicyRetireArgs {
    #[arg(long, help = "The id of the system that is now the controller.")]
    #[schemars(description = "The id of the system that is now the controller.")]
    pub controller: SystemId,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRetireOutput {
    pub outcome: HandoverOutcome,
}

#[orca_tool(
    id = "01a2a548-1b36-7bd7-b984-4776ebfac2db",
    domain = "rollout.policy",
    verb = "detail",
    description = "Show the applied fleet update policy: the meerkat document, its revision, who applied it, and what it means for every system (update mode, channel, ring, UTC maintenance window). Read-only."
)]
fn rollout_policy_detail(
    _args: PolicyDetailArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PolicyDetailOutput> {
    let Some(applied) = db::pool::Db::process().read(store::load_policy)? else {
        return Ok(PolicyDetailOutput {
            policy: None,
            note: Some(
                "no rollout policy applied; commit config/_fleet/rollout.toml to the config repo and run `orca rollout policy apply` on the controller"
                    .to_owned(),
            ),
        });
    };
    Ok(PolicyDetailOutput {
        policy: Some(policy_view(&applied, &roster::fleet_roster())),
        note: None,
    })
}

fn committed_policy(ctx: &contract::ToolCtx) -> Result<(String, String)> {
    let repo = db::pool::Db::process().read(config_source::sync::configured)?;
    let git =
        config_source::git::Git::new(&repo, config_source::sync::child_env(&ctx.config.env), None);
    let head = git.head()?;
    let tree = git.tree(&head, config_source::pipeline::CONFIG_DIR)?;
    let path = config_source::fleet_docs::fleet_document_path(Path::new(""), POLICY_FILE);
    if let Some(problem) = tree.problems.iter().find(|p| Path::new(&p.path) == path) {
        anyhow::bail!("{}: {}", problem.path, problem.message);
    }
    let file = tree
        .files
        .into_iter()
        .find(|f| f.path == path)
        .with_context(|| format!("the config repo has no {} at {head}", path.display()))?;
    Ok((file.text, format!("{}@{head}", path.display())))
}

#[orca_tool(
    id = "01a2a548-1b3a-7f10-9b1f-b9597d0da168",
    domain = "rollout.policy",
    verb = "apply",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Validate and apply the fleet update policy committed at the config repo's head (`config/_fleet/rollout.toml`, read from the commit, never a working tree), on the controller it names. Every problem in the document is reported at once and nothing is applied unless it is all valid. Returns the revision and what changes; pass that revision back as `--revision` to apply exactly what was reviewed. The applying operator's authority is what automatic rolls act with, so re-applying an unchanged document renews it. Other systems holding a policy for a different controller drop it. `dryRun` validates and diffs without applying."
)]
async fn rollout_policy_apply(
    args: PolicyApplyArgs,
    ctx: &contract::ToolCtx,
) -> Result<PolicyApplyOutput> {
    let PolicyApplyArgs { revision } = args;
    let (source, origin) = committed_policy(ctx)?;
    let policy = RolloutPolicy::parse(&source)?;
    if let Some(reviewed) = revision.as_deref()
        && reviewed != policy.revision()
    {
        anyhow::bail!(
            "the document at {origin} is revision {}, not the reviewed {reviewed}; review it again",
            policy.revision()
        );
    }
    let previous = db::pool::Db::process()
        .read(store::load_policy)
        .ok()
        .flatten();
    let changes = diff(
        previous.as_ref().map(|p| p.policy.document()),
        policy.document(),
    );
    let previous_revision = previous.as_ref().map(|p| p.policy.revision().to_owned());
    let mut out = PolicyApplyOutput {
        outcome: PolicyApplyOutcome::Validated,
        revision: policy.revision().to_owned(),
        previous_revision,
        origin,
        changes,
        handover: Vec::new(),
    };
    if ctx.dry_run() {
        return Ok(out);
    }
    let local = system::host_identity::try_machine_id().unwrap_or_default();
    anyhow::ensure!(
        policy.document().controller.as_str() == local,
        "this system ({local}) is not the controller the policy names ({}); apply it there",
        policy.document().controller
    );
    let caller = ctx.caller().context(
        "applying a rollout policy needs an authenticated operator: automatic rolls act with the applier's authority",
    )?;
    let actor = PolicyActor {
        user_id: caller.user_id,
        username: caller.username,
    };
    db::pool::Db::process().write(|conn| store::save_policy(conn, &source, &out.origin, &actor))?;
    out.outcome = if out.previous_revision.as_deref() == Some(policy.revision()) {
        PolicyApplyOutcome::Unchanged
    } else {
        PolicyApplyOutcome::Applied
    };
    out.handover = hand_over(&policy.document().controller, ctx).await;
    Ok(out)
}

#[orca_tool(
    id = "01a2a548-1b3f-7292-b04b-ddd62bb2fc4f",
    domain = "rollout.policy",
    verb = "retire",
    role = "admin",
    description = "Drop this system's rollout policy unless it names `controller`. Sent by `rollout.policy.apply` to every other system when a controller is named, so a former controller stops rolling."
)]
fn rollout_policy_retire(
    args: PolicyRetireArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PolicyRetireOutput> {
    let PolicyRetireArgs { controller } = args;
    let outcome = db::pool::Db::process().write(|conn| store::retire_policy(conn, &controller))?;
    Ok(PolicyRetireOutput { outcome })
}

async fn hand_over(controller: &SystemId, ctx: &contract::ToolCtx) -> Vec<HandoverResult> {
    let Ok(targets) = mesh::fleet_targets::fleet_targets() else {
        return Vec::new();
    };
    let calls = targets.iter().filter(|t| !t.is_local).map(|t| async move {
        let args = PolicyRetireArgs {
            controller: controller.clone(),
        };
        let call = system_lifecycle::fleet_update::dispatch_at::<RolloutPolicyRetire>(t, args, ctx);
        let (outcome, detail) = match tokio::time::timeout(HANDOVER_TIMEOUT, call).await {
            Ok(Ok(out)) => (out.outcome, None),
            Ok(Err(e)) => (HandoverOutcome::Unreachable, Some(format!("{e:#}"))),
            Err(_) => (
                HandoverOutcome::Unreachable,
                Some(format!("no answer within {}s", HANDOVER_TIMEOUT.as_secs())),
            ),
        };
        HandoverResult {
            host: t.host.clone(),
            outcome,
            detail,
        }
    });
    futures::future::join_all(calls).await
}

fn keyed_changes<T: PartialEq>(
    section: &str,
    before: &[T],
    after: &[T],
    key: impl Fn(&T) -> String,
) -> Vec<PolicyChange> {
    let change = |item: String, change| PolicyChange {
        section: section.to_owned(),
        item,
        change,
    };
    let mut out = Vec::new();
    for b in before {
        match after.iter().find(|a| key(a) == key(b)) {
            None => out.push(change(key(b), PolicyChangeKind::Removed)),
            Some(a) if a != b => out.push(change(key(b), PolicyChangeKind::Changed)),
            Some(_) => {}
        }
    }
    for a in after
        .iter()
        .filter(|a| !before.iter().any(|b| key(b) == key(a)))
    {
        out.push(change(key(a), PolicyChangeKind::Added));
    }
    out
}

#[must_use]
pub fn diff(before: Option<&PolicyDocument>, after: &PolicyDocument) -> Vec<PolicyChange> {
    let empty = PolicyDocument {
        controller: after.controller.clone(),
        defaults: crate::policy::FleetDefaults::default(),
        windows: Vec::new(),
        canary: None,
        rings: Vec::new(),
        systems: Vec::new(),
        plugins: Vec::new(),
    };
    let first = before.is_none();
    let b = before.unwrap_or(&empty);
    let mut out = Vec::new();
    if first || b.controller != after.controller {
        out.push(PolicyChange {
            section: "controller".to_owned(),
            item: after.controller.to_string(),
            change: if first {
                PolicyChangeKind::Added
            } else {
                PolicyChangeKind::Changed
            },
        });
    }
    if first || b.defaults != after.defaults {
        out.push(PolicyChange {
            section: "defaults".to_owned(),
            item: String::new(),
            change: if first {
                PolicyChangeKind::Added
            } else {
                PolicyChangeKind::Changed
            },
        });
    }
    let canary = |d: &PolicyDocument| d.canary.iter().cloned().collect::<Vec<_>>();
    out.extend(keyed_changes("canary", &canary(b), &canary(after), |_| {
        String::new()
    }));
    out.extend(keyed_changes("window", &b.windows, &after.windows, |w| {
        w.name.clone()
    }));
    out.extend(keyed_changes("ring", &b.rings, &after.rings, |r| {
        r.name.clone()
    }));
    out.extend(keyed_changes("system", &b.systems, &after.systems, |s| {
        s.id.to_string()
    }));
    out.extend(keyed_changes("plugin", &b.plugins, &after.plugins, |p| {
        p.name.clone()
    }));
    out
}

pub(crate) fn policy_view(applied: &AppliedPolicy, roster: &[RosterEntry]) -> PolicyView {
    let policy = &applied.policy;
    let doc = policy.document();
    let mut ids: Vec<SystemId> = roster.iter().map(|r| r.id.clone()).collect();
    for id in policy.named_systems() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let mut order: Vec<&str> = policy.rings().iter().map(|r| r.name).collect();
    order.push(crate::policy::FLEET_RING);
    order.push(crate::policy::CONTROLLER_RING);
    let mut systems: Vec<SystemPolicyView> = ids
        .iter()
        .map(|id| {
            let eff = policy.effective(id);
            let ring = if id == &doc.controller {
                crate::policy::CONTROLLER_RING
            } else {
                eff.ring
            };
            SystemPolicyView {
                id: id.to_string(),
                host: roster.iter().find(|r| &r.id == id).map(|r| r.host.clone()),
                update: eff.update,
                channel: eff.channel,
                ring: ring.to_owned(),
                window: eff.window.map(|w| w.name.clone()),
            }
        })
        .collect();
    systems.sort_by_key(|s| {
        (
            order
                .iter()
                .position(|r| *r == s.ring)
                .unwrap_or(order.len()),
            s.host.clone().unwrap_or_default(),
        )
    });
    PolicyView {
        revision: policy.revision().to_owned(),
        origin: applied.origin.clone(),
        applied_at: applied.applied_at.clone(),
        applied_by: applied.actor.username.clone(),
        document: doc.clone(),
        systems,
    }
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Which plans to list.")]
pub enum PlanScope {
    #[default]
    #[orca(description = "Plans still in play: scheduled, rolling, paused or halted.")]
    Active,
    #[orca(description = "Finished plans: completed, skipped or superseded.")]
    History,
    #[orca(description = "Every plan.")]
    All,
}

impl PlanScope {
    const fn states(self) -> &'static [PlanState] {
        match self {
            Self::Active => &[
                PlanState::Scheduled,
                PlanState::Rolling,
                PlanState::Paused,
                PlanState::Halted,
            ],
            Self::History => &[
                PlanState::Completed,
                PlanState::Skipped,
                PlanState::Superseded,
            ],
            Self::All => &[],
        }
    }
}

const DEFAULT_PLAN_LIMIT: usize = 50;
const MAX_PLAN_LIMIT: usize = 500;

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
pub struct RolloutListArgs {
    #[arg(long, value_enum, default_value_t)]
    #[serde(default)]
    #[orca(description = "Active plans (default), finished ones, or all.")]
    pub scope: PlanScope,
    #[arg(long)]
    #[orca(description = "Most plans to return, newest first (default 50, at most 500).")]
    pub limit: Option<usize>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<usize>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlanSummary {
    pub id: String,
    pub artifact: Artifact,
    pub channel: Channel,
    pub version: String,
    pub state: PlanState,
    pub created_at: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The ring rolling or next to roll; absent once every ring is done.")]
    pub current_ring: Option<String>,
    pub targets: usize,
    pub healthy: usize,
    #[schemars(description = "Targets that failed, rolled back, or failed to roll back.")]
    pub failed: usize,
    pub held: usize,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseWatch {
    pub artifact: Artifact,
    pub channel: Channel,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Newest release seen on this channel.")]
    pub latest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Why the last check or verification failed, when it did.")]
    pub error: Option<String>,
    pub checked_at: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RolloutListOutput {
    pub plans: Vec<PlanSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Cursor for the next page, absent on the last page.")]
    pub next_cursor: Option<usize>,
    #[schemars(description = "Plans in this scope across every page.")]
    pub total: usize,
    #[schemars(description = "What the controller last saw on every release feed it watches.")]
    pub releases: Vec<ReleaseWatch>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct RolloutDetailArgs {
    #[arg(help = "The plan id, from `rollout list`.")]
    #[schemars(description = "The plan id, from `rollout list`.")]
    pub id: utils::id::Id,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RolloutDetailOutput {
    pub plan: RolloutPlan,
    #[schemars(description = "Every audited step of this plan, oldest first.")]
    pub audit: Vec<AuditEntry>,
}

fn summarize(plan: &RolloutPlan) -> PlanSummary {
    let failed = plan
        .rings
        .iter()
        .flat_map(|r| r.targets.iter())
        .filter(|t| t.status.is_failure())
        .count();
    PlanSummary {
        id: plan.id.to_string(),
        artifact: plan.artifact.clone(),
        channel: plan.channel,
        version: plan.version.clone(),
        state: plan.state,
        created_at: plan.created_at.clone(),
        updated_at: plan.updated_at.clone(),
        current_ring: plan
            .current_ring()
            .and_then(|i| plan.rings.get(i))
            .map(|r| r.name.clone()),
        targets: plan.target_count(),
        healthy: plan.count(RollTargetStatus::Healthy),
        failed,
        held: plan.held.len(),
    }
}

#[orca_tool(
    id = "01a2a548-1b43-764f-b0f4-5758d29e1758",
    domain = "rollout",
    verb = "list",
    description = "List recorded roll plans with their progress, and what the controller last saw on each release feed it watches. `--scope history` lists finished plans. Read-only; answers from the controller's records."
)]
fn rollout_list(args: RolloutListArgs, _ctx: &contract::ToolCtx) -> Result<RolloutListOutput> {
    let limit = args
        .limit
        .unwrap_or(DEFAULT_PLAN_LIMIT)
        .clamp(1, MAX_PLAN_LIMIT);
    let offset = args.cursor.unwrap_or(0);
    let states = args.scope.states();
    let (plans, total, releases) = db::pool::Db::process().read(|conn| {
        Ok((
            store::list_plans(
                conn,
                store::PlanPage {
                    states,
                    limit,
                    offset,
                },
            )?,
            store::count_plans(conn, states)?,
            store::list_releases(conn)?,
        ))
    })?;
    let next = offset + plans.len();
    Ok(RolloutListOutput {
        plans: plans.iter().map(|p| summarize(&p.plan)).collect(),
        next_cursor: (next < total).then_some(next),
        total,
        releases: releases
            .into_iter()
            .map(|r| ReleaseWatch {
                artifact: r.artifact,
                channel: r.channel,
                latest: r.latest,
                error: r.error,
                checked_at: r.checked_at,
            })
            .collect(),
    })
}

#[orca_tool(
    id = "01a2a548-1b48-7208-b689-b7b55e595a98",
    domain = "rollout",
    verb = "detail",
    description = "One roll plan in full: the verified release, the policy revision it came from, every ring and target with its status, and every held system with the reason. Read-only."
)]
fn rollout_detail(
    args: RolloutDetailArgs,
    _ctx: &contract::ToolCtx,
) -> Result<RolloutDetailOutput> {
    let RolloutDetailArgs { id } = args;
    let id = id.to_string();
    let (stored, audit) = db::pool::Db::process()
        .read(|conn| Ok((store::get_plan(conn, &id)?, store::list_audit(conn, &id)?)))?;
    let stored = stored.with_context(|| format!("no rollout plan {id}"))?;
    Ok(RolloutDetailOutput {
        plan: stored.plan,
        audit,
    })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct RolloutControlArgs {
    #[arg(help = "The plan id, from `rollout list`.")]
    #[schemars(description = "The plan id, from `rollout list`.")]
    pub id: utils::id::Id,
    #[arg(long, value_enum, default_value_t, help = "What to do to the plan.")]
    #[serde(default)]
    #[schemars(description = "What to do to the plan.")]
    pub action: ControlAction,
    #[arg(
        long,
        help = "Confirm a `force`. Without it, `force` only describes what it would do and changes nothing."
    )]
    #[serde(default)]
    #[schemars(
        description = "Confirm a `force`. Without it, `force` only describes what it would do and changes nothing."
    )]
    pub confirm: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ControlOutcome {
    #[schemars(description = "The plan changed; the controller acts on it within a minute.")]
    Applied,
    #[schemars(description = "Dry run: the action is allowed and would be applied.")]
    Previewed,
    #[schemars(description = "A `force` needs `confirm`; nothing changed.")]
    NeedsConfirmation,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RolloutControlOutput {
    pub outcome: ControlOutcome,
    #[schemars(description = "The plan's state after the action (unchanged unless `applied`).")]
    pub state: PlanState,
    pub message: String,
}

fn force_warning(plan: &RolloutPlan) -> String {
    let ring = plan
        .current_ring()
        .and_then(|i| plan.rings.get(i))
        .map_or_else(
            || "no ring".to_owned(),
            |r| {
                let hosts: Vec<&str> = r.targets.iter().map(|t| t.host.as_str()).collect();
                format!("ring `{}` ({})", r.name, hosts.join(", "))
            },
        );
    format!(
        "force rolls {} {} to {ring} now, outside any maintenance window; re-send with `confirm` to proceed",
        plan.artifact.label(),
        plan.version
    )
}

#[orca_tool(
    id = "01a2a548-1b4c-7700-a24c-562320a6cf73",
    domain = "rollout",
    verb = "control",
    role = "admin",
    execute_gated = false,
    dry_run_aware = true,
    description = "Pause, resume, skip or force a roll plan. `pause` stops after the system in flight; `resume` continues in maintenance windows and retries the failed systems of a halted ring; `skip` abandons the release; `force` rolls the next ring now, ignoring windows, and needs `confirm`. Changes the recorded plan only; the controller acts on it within a minute. `dryRun` checks the action without changing anything."
)]
fn rollout_control(
    args: RolloutControlArgs,
    ctx: &contract::ToolCtx,
) -> Result<RolloutControlOutput> {
    let RolloutControlArgs {
        id,
        action,
        confirm,
    } = args;
    let id = id.to_string();
    let book = DbBook;
    let mut preview = book_plan(&id)?;
    let before = preview.state;
    apply_control(&mut preview, action).map_err(anyhow::Error::msg)?;
    if action == ControlAction::Force && !confirm {
        return Ok(RolloutControlOutput {
            outcome: ControlOutcome::NeedsConfirmation,
            state: before,
            message: force_warning(&preview),
        });
    }
    if ctx.dry_run() {
        return Ok(RolloutControlOutput {
            outcome: ControlOutcome::Previewed,
            state: before,
            message: format!(
                "would move the plan from {} to {}",
                before.as_str(),
                preview.state.as_str()
            ),
        });
    }
    let mut refusal = None;
    let changed = update_plan(&book, &id, |plan| match apply_control(plan, action) {
        Ok(()) => true,
        Err(e) => {
            refusal = Some(e);
            false
        }
    })?;
    if let Some(e) = refusal {
        anyhow::bail!(e);
    }
    let plan = changed.with_context(|| format!("no rollout plan {id}"))?;
    let actor = ctx.caller().map(|c| c.username).unwrap_or_default();
    let entry = AuditEntry::for_plan(&plan, &actor, action.into(), AuditOutcome::Ok);
    crate::roll::PlanBook::audit(&book, &entry)?;
    Ok(RolloutControlOutput {
        outcome: ControlOutcome::Applied,
        state: plan.state,
        message: format!(
            "plan moved from {} to {}",
            before.as_str(),
            plan.state.as_str()
        ),
    })
}

fn book_plan(id: &str) -> Result<RolloutPlan> {
    Ok(db::pool::Db::process()
        .read(|conn| store::get_plan(conn, id))?
        .with_context(|| format!("no rollout plan {id}"))?
        .plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLLER: &str = "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a";
    const NAS: &str = "01a2a399-c9ff-7c4f-acc3-6f0aba71b0b7";

    fn doc(extra: &str) -> PolicyDocument {
        RolloutPolicy::parse(&format!("controller = \"{CONTROLLER}\"\n{extra}"))
            .unwrap()
            .document()
            .clone()
    }

    #[test]
    fn a_first_apply_lists_everything_as_added() {
        let after = doc(&format!(
            "[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\n"
        ));
        let changes = diff(None, &after);
        let sections: Vec<(&str, PolicyChangeKind)> = changes
            .iter()
            .map(|c| (c.section.as_str(), c.change))
            .collect();
        assert!(sections.contains(&("controller", PolicyChangeKind::Added)));
        assert!(sections.contains(&("ring", PolicyChangeKind::Added)));
    }

    #[test]
    fn a_reapply_lists_only_what_changed() {
        let before = doc(&format!(
            "[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\n"
        ));
        let after = doc(&format!(
            "[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\nsoakMinutes = 30\n[[ring]]\nname = \"late\"\nsystems = [\"{CONTROLLER}\"]\n"
        ));
        let changes = diff(Some(&before), &after);
        assert_eq!(
            changes,
            vec![
                PolicyChange {
                    section: "ring".to_owned(),
                    item: "servers".to_owned(),
                    change: PolicyChangeKind::Changed,
                },
                PolicyChange {
                    section: "ring".to_owned(),
                    item: "late".to_owned(),
                    change: PolicyChangeKind::Added,
                },
            ]
        );
        assert!(diff(Some(&after), &after).is_empty());
    }
}
