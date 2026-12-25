use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use contract::plan::{Confirmation, ExecutionPlan, PlannedChange};
use contract::{OrcaError, Risk, ToolCtx};
use derive_tool::orca_tool;
use serde::Serialize;
use uuid::Uuid;

use crate::args::ActionPlanArgs;
use crate::build::{status, txt, word};
use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, PlanChange, PlanConfirmation, PlanGroup, PlanView,
    RefusalView, Status, Tone, Wording,
};
use crate::source::may;

const MAX_OFFERS: usize = 4096;

#[derive(Debug, Clone)]
struct Offer {
    verb: String,
    args: String,
    offered_at: i64,
}

#[derive(Debug, Default)]
struct Offers {
    by_key: HashMap<String, Uuid>,
    by_id: HashMap<Uuid, Offer>,
}

static OFFERS: LazyLock<Mutex<Offers>> = LazyLock::new(Mutex::default);

#[derive(Serialize)]
struct DryRunArgs<'a, A> {
    #[serde(flatten)]
    args: &'a A,
    #[serde(rename = "dryRun")]
    dry_run: bool,
}

fn plannable(verb: &str) -> bool {
    dispatch::execute_gated_names().contains(&verb)
        || dispatch::tool_roles::plugin_execute_gated(verb)
}

fn remember(verb: &str, args: String) -> Uuid {
    let key = format!("{verb}\u{0}{args}");
    let now = utils::time::now_millis_since_epoch();
    let mut offers = OFFERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(id) = offers.by_key.get(&key).copied() {
        if let Some(o) = offers.by_id.get_mut(&id) {
            o.offered_at = now;
        }
        return id;
    }
    if offers.by_id.len() >= MAX_OFFERS
        && let Some(oldest) = offers
            .by_id
            .iter()
            .min_by_key(|(_, o)| o.offered_at)
            .map(|(id, _)| *id)
    {
        offers.by_id.remove(&oldest);
        offers.by_key.retain(|_, id| *id != oldest);
    }
    let id = Uuid::now_v7();
    offers.by_key.insert(key, id);
    offers.by_id.insert(
        id,
        Offer {
            verb: verb.to_owned(),
            args,
            offered_at: now,
        },
    );
    drop(offers);
    id
}

fn offered(id: Uuid) -> Option<Offer> {
    OFFERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .by_id
        .get(&id)
        .cloned()
}

#[derive(Debug)]
pub(crate) struct PlanAction<'a> {
    pub(crate) verb: &'a str,
    pub(crate) label: &'a str,
    pub(crate) aria: Wording,
    pub(crate) intent: ActionIntent,
}

#[must_use]
pub(crate) fn plan<A: Serialize>(
    ctx: &ToolCtx,
    action: PlanAction<'_>,
    args: &A,
) -> Option<AllowedAction> {
    let PlanAction {
        verb,
        label,
        aria,
        intent,
    } = action;
    if !plannable(verb) || !may(ctx, dispatch::tool_roles::required_role(verb)) {
        return None;
    }
    let raw = serde_json::to_string(&DryRunArgs {
        args,
        dry_run: true,
    })
    .ok()?;
    Some(AllowedAction {
        id: remember(verb, raw).to_string(),
        label: txt(label),
        aria_label: aria,
        intent,
        available: true,
        reason: None,
        opens: ActionOpens::Plan,
    })
}

fn risk_status(risk: Risk) -> Status {
    match risk {
        Risk::Low => status("low risk", Tone::Info),
        Risk::Medium => status("medium risk", Tone::Warning),
        Risk::High => status("high risk", Tone::Error),
    }
}

fn change_tone(action: &str) -> Tone {
    match action {
        "create" | "add" => Tone::Success,
        "delete" | "remove" | "destroy" | "format" | "wipe" => Tone::Error,
        "restart" | "stop" | "overwrite" | "replace" => Tone::Warning,
        _ => Tone::Info,
    }
}

fn provider_of(tool: &str) -> String {
    tool.split('.').next().unwrap_or(tool).to_owned()
}

fn groups(tool: &str, changes: &[PlannedChange]) -> Vec<PlanGroup> {
    let mut out: Vec<PlanGroup> = Vec::new();
    for c in changes {
        let change = PlanChange {
            id: Uuid::now_v7(),
            badge: status(&c.action, change_tone(&c.action)),
            provider: provider_of(tool),
            subject: txt(&c.target),
            summary: txt(c.detail.as_deref().unwrap_or(&c.action)),
            before: None,
            after: None,
        };
        match out.iter_mut().find(|g| g.title == c.action) {
            Some(g) => g.changes.push(change),
            None => out.push(PlanGroup {
                id: Uuid::now_v7(),
                title: c.action.clone(),
                changes: vec![change],
            }),
        }
    }
    out
}

pub(crate) fn view_plan(verb: &str, plan: ExecutionPlan) -> anyhow::Result<PlanView> {
    let Some(plan_id) = plan.plan_id else {
        return Err(OrcaError::forbidden(
            "this plan was not recorded: a plan belongs to the signed-in person who asked for it",
        )
        .with_code("plan_caller_required")
        .into());
    };
    let id = Uuid::parse_str(plan_id.as_str())
        .map_err(|e| OrcaError::internal(format!("plan id {plan_id} is not a UUID: {e}")))?;
    let summary = if plan.detailed {
        txt(&match plan.changes.len() {
            1 => "1 change".to_owned(),
            n => format!("{n} changes"),
        })
    } else {
        vec![
            word("Applying runs "),
            word(&plan.tool),
            word(" exactly as planned. This verb does not list its changes in advance yet."),
        ]
    };
    Ok(PlanView {
        id,
        title: txt(&plan.summary),
        summary,
        risk: risk_status(plan.risk),
        confirm_intent: if plan.risk == Risk::High {
            ActionIntent::Destructive
        } else {
            ActionIntent::Primary
        },
        role: dispatch::tool_roles::required_role(verb).to_owned(),
        groups: groups(&plan.tool, &plan.changes),
        refusals: plan
            .refusals
            .iter()
            .map(|r| RefusalView {
                id: Uuid::now_v7(),
                subject: txt(&r.item),
                reason: txt(&r.reason),
            })
            .collect(),
        confirmation: match plan.confirmation {
            Confirmation::Click => PlanConfirmation::Click,
            Confirmation::Typed { phrase } => PlanConfirmation::Typed {
                prompt: vec![word("Type "), word(&phrase), word(" to confirm")],
                phrase,
            },
        },
        rollback: None,
        permanent: None,
        config: None,
        origin: None,
        expires_at: plan.expires_at_ms.unwrap_or_default(),
    })
}

#[orca_tool(
    id = "019b581c-9bf7-7925-88e7-503454859528",
    domain = "action",
    verb = "plan",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "Plans an action a view offered: runs that action's verb as a dry run for the caller and answers the plan plan.apply runs. The verb's own role and ownership checks apply."
)]
async fn action_plan_verb(args: ActionPlanArgs, ctx: &ToolCtx) -> anyhow::Result<PlanView> {
    let ActionPlanArgs { action_id, values } = args;
    let Some(offer) = offered(action_id) else {
        return Err(OrcaError::not_found(
            "this action is no longer offered; reload the page to see what can be done now",
        )
        .with_code("action.unknown")
        .into());
    };
    if !values.is_empty() {
        return Err(OrcaError::invalid("this action takes no values")
            .with_field("values")
            .into());
    }
    let raw = dispatch::dispatch(&offer.verb, serde_json::from_str(&offer.args)?, ctx).await?;
    let planned: ExecutionPlan = serde_json::from_value(raw)
        .map_err(|e| OrcaError::internal(format!("{} did not answer a plan: {e}", offer.verb)))?;
    view_plan(&offer.verb, planned)
}

#[cfg(test)]
mod tests {
    use contract::plan::{ExecutionPlan, PlannedChange};

    #[test]
    fn the_same_offer_keeps_its_id_and_a_new_one_gets_another() {
        let a = super::remember("test.gizmo.run", r#"{"kind":"a","dryRun":true}"#.to_owned());
        let b = super::remember("test.gizmo.run", r#"{"kind":"a","dryRun":true}"#.to_owned());
        let c = super::remember("test.gizmo.run", r#"{"kind":"b","dryRun":true}"#.to_owned());
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.get_version_num(), 7);
        assert_eq!(super::offered(a).unwrap().verb, "test.gizmo.run");
    }

    #[test]
    fn an_unrecorded_plan_is_refused_and_a_recorded_one_is_grouped() {
        let generic = ExecutionPlan::generic("test.gizmo.run", serde_json::json!({}).into());
        assert!(super::view_plan("test.gizmo.run", generic.clone()).is_err());
        let mut recorded = generic.detailed(
            "would run",
            vec![
                PlannedChange::new("frigg/jellyfin", "restart"),
                PlannedChange::new("frigg/plex", "restart"),
            ],
        );
        recorded.plan_id = Some(utils::id::new().parse().unwrap());
        let plan = super::view_plan("test.gizmo.run", recorded).unwrap();
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].changes.len(), 2);
    }
}
