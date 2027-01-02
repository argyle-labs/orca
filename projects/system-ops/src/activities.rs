use contract::api::{Health, HealthState, Mutation};
use contract::plan::{Confirmation, PlanRefusal, PlannedChange};
use contract::remediation::ManualSteps;
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{ActionItem, ActionState, OrcaError, ToolCtx};
use contract::{Severity, diagnostics::finding};
use dispatch::plan_store::RecordedPlanView;
use utils::BoxFuture;
use utils::id::Id;
use utils::time::Timestamp;

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "What an activity is."
)]
pub enum ActivityKind {
    #[orca(
        description = "Steps orca needs a person to carry out before it retries a blocked call."
    )]
    Action,
    #[orca(description = "A plan a dry run recorded, waiting to be applied.")]
    Plan,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "Where a patch moves an activity."
)]
pub enum ActivityTransition {
    #[orca(
        description = "Carry it out: an action saves its values, runs its check and retries the blocked call; a plan is applied."
    )]
    Completed,
    #[orca(description = "Drop it without running anything.")]
    Dismissed,
}

#[orca::object(
    description = "Something waiting on a person: an action a blocked call raised, or a plan a dry run recorded.",
    filter(name = ActivityFilter, description = "Which activities a list returns."),
    sort(name = ActivitySortKey, description = "What an activity list is ordered by."),
    resource = "activities",
    view(group = Overview, order = 3),
    verbs(list, get, patch),
)]
pub struct ActivityItem {
    pub id: Id,
    #[orca(filter)]
    pub kind: ActivityKind,
    #[orca(filter)]
    pub state: ActionState,
    #[orca(filter, search, description = "The tool the activity runs.")]
    pub tool: String,
    #[orca(search)]
    pub detail: String,
    #[orca(optional)]
    pub code: Option<String>,
    #[orca(optional, description = "An action's steps.")]
    pub steps: Option<ManualSteps>,
    #[orca(description = "A plan's changes.")]
    pub changes: Vec<PlannedChange>,
    #[orca(description = "Why parts of a plan cannot be applied.")]
    pub refusals: Vec<PlanRefusal>,
    #[orca(optional, description = "What completing a plan needs.")]
    pub confirmation: Option<Confirmation>,
    #[orca(optional, description = "Who made the call.")]
    pub principal: Option<String>,
    #[orca(optional)]
    pub outcome: Option<String>,
    #[orca(sort)]
    pub created_at: Timestamp,
    #[orca(sort(default))]
    pub updated_at: Timestamp,
    #[orca(optional, description = "When a plan expires.")]
    pub expires_at: Option<Timestamp>,
    #[orca(
        optional,
        description = "The output of the call a completing patch ran; only on that patch's reply."
    )]
    pub result: Option<contract::JsonAny>,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[orca::object(args, no_default, description = "Address an activity by id.")]
pub struct ActivityKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(
    args,
    default,
    no_debug,
    description = "Complete or dismiss an activity."
)]
pub struct ActivityChanges {
    #[arg(long)]
    #[orca(optional)]
    pub state: Option<ActivityTransition>,
    #[arg(long = "value")]
    #[orca(
        default,
        description = "Completing an action: the plain values it asks for, as `name=value`."
    )]
    pub values: Vec<String>,
    #[arg(long = "secret-value")]
    #[orca(
        default,
        description = "Completing an action: the secret values it asks for, as `name=value`. Never returned or stored in a plan."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub secret_values: Vec<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Completing a plan: the phrase its `confirmation` asks for, when it is `typed`."
    )]
    pub confirmation: Option<String>,
}

impl std::fmt::Debug for ActivityChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivityChanges")
            .field("state", &self.state)
            .field("values", &self.values)
            .field("secret_values", &"<redacted>")
            .field("confirmation", &self.confirmation)
            .finish()
    }
}

const fn calm() -> Health {
    Health {
        state: HealthState::Ok,
        findings: Vec::new(),
    }
}

fn of_action(item: ActionItem) -> anyhow::Result<ActivityItem> {
    let health = if item.state == ActionState::Pending {
        Health {
            state: HealthState::Degraded,
            findings: vec![
                finding(
                    "waiting",
                    item.id.clone(),
                    Severity::Info,
                    format!(
                        "A call to `{}` waits on a person: {}",
                        item.tool, item.detail
                    ),
                    "",
                )
                .fix(item.steps.clone()),
            ],
        }
    } else {
        calm()
    };
    Ok(ActivityItem {
        id: item.id.parse()?,
        kind: ActivityKind::Action,
        state: item.state,
        tool: item.tool,
        detail: item.detail,
        code: item.code,
        steps: Some(item.steps),
        changes: Vec::new(),
        refusals: Vec::new(),
        confirmation: None,
        principal: item.principal,
        outcome: item.outcome,
        created_at: Timestamp::at_unix_millis(item.created_at),
        updated_at: Timestamp::at_unix_millis(item.updated_at),
        expires_at: None,
        result: None,
        health,
    })
}

fn of_plan(plan: RecordedPlanView) -> ActivityItem {
    let expires = Timestamp::at_unix_millis(plan.expires_at_ms);
    let created = expires.minus(dispatch::plan_store::PLAN_TTL);
    ActivityItem {
        id: plan.plan_id,
        kind: ActivityKind::Plan,
        state: ActionState::Pending,
        tool: plan.tool,
        detail: plan.summary,
        code: None,
        steps: None,
        changes: plan.changes,
        refusals: plan.refusals,
        confirmation: Some(plan.confirmation),
        principal: None,
        outcome: None,
        created_at: created,
        updated_at: created,
        expires_at: Some(expires),
        result: None,
        health: calm(),
    }
}

fn admin(ctx: &ToolCtx) -> bool {
    ctx.verified_caller()
        .is_some_and(|c| dispatch::tool_roles::satisfies(&c.role, "admin"))
}

fn listed(ctx: &ToolCtx) -> anyhow::Result<Vec<ActivityItem>> {
    let mut items = if admin(ctx) {
        db::pool::Db::process()
            .read(|conn| db::action_items::list(conn, None))?
            .into_iter()
            .map(of_action)
            .collect::<anyhow::Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    items.extend(dispatch::plan_store::held_by(ctx).into_iter().map(of_plan));
    Ok(items)
}

fn find(id: &Id, ctx: &ToolCtx) -> anyhow::Result<ActivityItem> {
    listed(ctx)?
        .into_iter()
        .find(|a| a.id == *id)
        .ok_or_else(|| {
            OrcaError::not_found(format!("no activity has the id `{id}`"))
                .with_code(contract::ErrorCode::ActivitiesNotFound)
                .into()
        })
}

fn action_item(id: &Id) -> anyhow::Result<Option<ActionItem>> {
    db::pool::Db::process().read(|conn| db::action_items::get(conn, id.as_str()))
}

fn action_now(id: &Id) -> anyhow::Result<ActivityItem> {
    action_item(id)?
        .ok_or_else(|| OrcaError::not_found(format!("no activity has the id `{id}`")))
        .map_err(anyhow::Error::from)
        .and_then(of_action)
}

async fn complete(
    current: ActivityItem,
    changes: ActivityChanges,
    ctx: &ToolCtx,
) -> anyhow::Result<ActivityItem> {
    match current.kind {
        ActivityKind::Plan => {
            let applied =
                dispatch::plan_store::apply(&current.id, changes.confirmation.as_deref(), ctx)
                    .await?;
            Ok(ActivityItem {
                state: ActionState::Completed,
                result: Some(applied.result),
                ..current
            })
        }
        ActivityKind::Action => {
            let item = action_item(&current.id)?.ok_or_else(|| {
                OrcaError::not_found(format!("no activity has the id `{}`", current.id))
            })?;
            let plain = crate::action_items::parse_values(&changes.values)?;
            let secret = crate::action_items::parse_values(&changes.secret_values)?;
            let retried = crate::action_items::complete(item, &plain, &secret, ctx).await?;
            Ok(ActivityItem {
                result: retried.map(Into::into),
                ..action_now(&current.id)?
            })
        }
    }
}

fn dismiss(current: ActivityItem, ctx: &ToolCtx) -> anyhow::Result<ActivityItem> {
    match current.kind {
        ActivityKind::Plan => {
            if !dispatch::plan_store::dismiss(&current.id, ctx) {
                return Err(OrcaError::not_found(format!(
                    "plan `{}` already expired or was applied",
                    current.id
                ))
                .with_code(contract::ErrorCode::PlanExpired)
                .into());
            }
            Ok(ActivityItem {
                state: ActionState::Dismissed,
                ..current
            })
        }
        ActivityKind::Action => {
            crate::action_items::dismiss(current.id.as_str())?;
            action_now(&current.id)
        }
    }
}

impl ResourceStore<Self> for ActivityItem {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async move { Ok((listed(ctx)?, Vec::new())) })
    }
}

impl Resource for ActivityItem {
    type Item = Self;
    type Filter = ActivityFilter;
    type SortKey = ActivitySortKey;
    type Store = Self;
    type Key = ActivityKey;
    type Draft = contract::api::Singleton;
    type Changes = ActivityChanges;

    const WRITE_ROLE: &'static str = "any";

    fn check_bulk_changes(changes: &ActivityChanges) -> anyhow::Result<()> {
        if !changes.secret_values.is_empty() {
            return Err(OrcaError::invalid_field(
                "secretValues",
                "secret values go in a patch of one activity, never a bulk patch",
            ));
        }
        Ok(())
    }

    fn get(key: ActivityKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { find(&key.id, ctx) })
    }

    fn patch(
        key: ActivityKey,
        changes: ActivityChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = find(&key.id, ctx)?;
            let Some(to) = changes.state else {
                return Err(OrcaError::invalid_field(
                    "state",
                    "give `completed` or `dismissed`",
                ));
            };
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("the {} `{}` would be {to:?}", current.tool, current.detail)
                        .to_lowercase(),
                    "set",
                ));
            }
            let value = match to {
                ActivityTransition::Completed => complete(current, changes, ctx).await?,
                ActivityTransition::Dismissed => dismiss(current, ctx)?,
            };
            Ok(Mutation::Applied { value })
        })
    }
}
