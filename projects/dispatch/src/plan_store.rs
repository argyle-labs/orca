#![expect(
    clippy::disallowed_types,
    reason = "a recorded plan replays the verb's own JSON args through dispatch"
)]

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Result;
use contract::plan::{Confirmation, DRY_RUN_FIELD, ExecutionPlan, PlanRefusal, PlannedChange};
use contract::{OrcaError, Risk, ToolCtx};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utils::id::Id;

use crate::verb_meta::VerbMeta;

pub const PLAN_TTL: Duration = Duration::from_mins(10);
const MAX_PLANS: usize = 1024;

struct RecordedPlan {
    tool: String,
    args: Value,
    caller: Option<String>,
    changes: Vec<PlannedChange>,
    confirmation: Confirmation,
    refusals: Vec<PlanRefusal>,
    expires_at_ms: i64,
}

static PLANS: LazyLock<Mutex<HashMap<Id, RecordedPlan>>> = LazyLock::new(Default::default);

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "The outcome of applying a reviewed plan.")]
pub struct PlanApplied {
    pub plan_id: Id,
    pub tool: String,
    #[schemars(description = "The verb's own output.")]
    pub result: contract::JsonAny,
}

pub(crate) fn record(tool: &str, args: &Value, ctx: &ToolCtx, result: Value) -> Value {
    let Ok(mut plan) = serde_json::from_value::<ExecutionPlan>(result.clone()) else {
        return result;
    };
    let Ok(plan_id) = uuid::Uuid::new_v4().to_string().parse::<Id>() else {
        return result;
    };
    let verb_risk = VerbMeta::lookup(tool).map_or(Risk::Medium, |m| m.risk);
    plan.risk = plan.risk.max(verb_risk);
    plan.confirmation = confirmation_for(&plan);
    let expires_at_ms = utils::time::now_millis_since_epoch().saturating_add(ttl_ms());
    plan.expires_at_ms = Some(expires_at_ms);
    plan.plan_id = Some(plan_id.clone());
    let Ok(out) = serde_json::to_value(&plan) else {
        return result;
    };
    let mut replay = args.clone();
    if let Some(obj) = replay.as_object_mut() {
        obj.remove(DRY_RUN_FIELD);
    }
    insert(
        plan_id,
        RecordedPlan {
            tool: tool.to_owned(),
            args: replay,
            caller: caller_of(ctx),
            changes: plan.changes,
            confirmation: plan.confirmation,
            refusals: plan.refusals,
            expires_at_ms,
        },
    );
    out
}

fn ttl_ms() -> i64 {
    i64::try_from(PLAN_TTL.as_millis()).unwrap_or(i64::MAX)
}

fn confirmation_for(plan: &ExecutionPlan) -> Confirmation {
    if plan.risk < Risk::High {
        return Confirmation::Click;
    }
    let phrase = plan
        .changes
        .first()
        .map_or_else(|| plan.tool.clone(), |c| c.target.clone());
    Confirmation::Typed { phrase }
}

fn caller_of(ctx: &ToolCtx) -> Option<String> {
    ctx.verified_caller().map(|c| c.user_id.clone())
}

fn plans() -> std::sync::MutexGuard<'static, HashMap<Id, RecordedPlan>> {
    PLANS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn insert(plan_id: Id, plan: RecordedPlan) {
    let now = utils::time::now_millis_since_epoch();
    let mut plans = plans();
    plans.retain(|_, p| p.expires_at_ms > now);
    while plans.len() >= MAX_PLANS {
        let Some(oldest) = plans
            .iter()
            .min_by_key(|(_, p)| p.expires_at_ms)
            .map(|(id, _)| id.clone())
        else {
            break;
        };
        plans.remove(&oldest);
    }
    plans.insert(plan_id, plan);
}

fn expired(plan_id: &Id) -> OrcaError {
    OrcaError::not_found(format!(
        "plan {plan_id} is unknown or expired; run the verb with `dryRun: true` to plan again"
    ))
    .with_code("plan_expired")
}

fn take_live(plan_id: &Id, now: i64, caller: Option<&String>) -> Option<RecordedPlan> {
    let mut plans = plans();
    let live = plans
        .get(plan_id)
        .is_some_and(|p| p.expires_at_ms > now && p.caller.as_ref() == caller);
    let taken = live.then(|| plans.remove(plan_id)).flatten();
    drop(plans);
    taken
}

fn take_for(plan_id: &Id, ctx: &ToolCtx, confirmation: Option<&str>) -> Result<RecordedPlan> {
    let now = utils::time::now_millis_since_epoch();
    let caller = caller_of(ctx);
    let Some(plan) = take_live(plan_id, now, caller.as_ref()) else {
        return Err(expired(plan_id).into());
    };
    if let Some(refusal) = plan.refusals.first() {
        return Err(OrcaError::conflict(format!(
            "plan {plan_id} cannot be applied: {}: {}",
            refusal.item, refusal.reason
        ))
        .with_code("plan_refused")
        .into());
    }
    if let Confirmation::Typed { phrase } = &plan.confirmation
        && confirmation != Some(phrase.as_str())
    {
        let err = OrcaError::unprocessable(format!(
            "plan {plan_id} needs the confirmation phrase `{phrase}`"
        ))
        .with_code("confirmation_mismatch")
        .with_field("confirmation");
        plans().insert(plan_id.clone(), plan);
        return Err(err.into());
    }
    Ok(plan)
}

pub async fn apply(plan_id: &Id, confirmation: Option<&str>, ctx: &ToolCtx) -> Result<PlanApplied> {
    let plan = take_for(plan_id, ctx, confirmation)?;
    let mut probe = plan.args.clone();
    if let Some(obj) = probe.as_object_mut() {
        obj.insert(DRY_RUN_FIELD.to_owned(), Value::Bool(true));
    }
    let fresh = crate::registry::dispatch_unrecorded(&plan.tool, probe, ctx).await?;
    let fresh: ExecutionPlan = serde_json::from_value(fresh).map_err(|e| {
        OrcaError::internal(format!(
            "{}: a fresh dry run did not return a plan: {e}",
            plan.tool
        ))
    })?;
    if fresh.changes != plan.changes || !fresh.refusals.is_empty() {
        return Err(OrcaError::conflict(format!(
            "plan {plan_id} is stale: {} would now do something else; plan again",
            plan.tool
        ))
        .with_code("plan_stale")
        .into());
    }
    let result = crate::registry::dispatch(&plan.tool, plan.args, ctx).await?;
    Ok(PlanApplied {
        plan_id: plan_id.clone(),
        tool: plan.tool,
        result: result.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan_for(tool: &str, changes: Vec<PlannedChange>) -> Value {
        let plan = ExecutionPlan::generic(tool, json!({ "x": 1 }).into());
        let plan = if changes.is_empty() {
            plan
        } else {
            plan.detailed("would change", changes)
        };
        serde_json::to_value(plan).expect("plan")
    }

    fn ctx() -> ToolCtx {
        tool_registry::test_ctx()
    }

    fn id_of(out: &Value) -> Id {
        serde_json::from_value(out["planId"].clone()).expect("planId")
    }

    #[test]
    fn a_plan_result_is_recorded_with_id_risk_confirmation_and_expiry() {
        let out = record(
            "planstore.gizmo.delete",
            &json!({ "x": 1, "dryRun": true }),
            &ctx(),
            plan_for("planstore.gizmo.delete", vec![]),
        );
        assert!(out["planId"].is_string());
        assert_eq!(out["risk"], "medium");
        assert_eq!(out["confirmation"], json!({ "kind": "click" }));
        assert!(out["expiresAtMs"].as_i64().unwrap() > utils::time::now_millis_since_epoch());
        let recorded = plans().remove(&id_of(&out)).expect("recorded");
        assert_eq!(recorded.args, json!({ "x": 1 }));
    }

    #[test]
    fn a_non_plan_result_passes_through_unrecorded() {
        let result = json!({ "dryRun": true, "deleted": 0 });
        let out = record("planstore.other", &json!({}), &ctx(), result.clone());
        assert_eq!(out, result);
    }

    #[test]
    fn a_high_risk_plan_needs_its_target_typed() {
        let mut plan = ExecutionPlan::generic("planstore.disk.format", json!({}).into()).detailed(
            "would format",
            vec![PlannedChange::new("frigg/nvme1n1", "format")],
        );
        plan.risk = Risk::High;
        assert_eq!(
            confirmation_for(&plan),
            Confirmation::Typed {
                phrase: "frigg/nvme1n1".into()
            }
        );
    }

    #[test]
    fn an_unknown_plan_is_expired() {
        let id: Id = uuid::Uuid::new_v4().to_string().parse().expect("id");
        let err = take_for(&id, &ctx(), None).err().expect("refused");
        let oe = err.downcast_ref::<OrcaError>().expect("orca error");
        assert_eq!(oe.code.as_deref(), Some("plan_expired"));
    }

    fn recorded(confirmation: Confirmation, refusals: Vec<PlanRefusal>, expires_in: i64) -> Id {
        let id: Id = uuid::Uuid::new_v4().to_string().parse().expect("id");
        insert(
            id.clone(),
            RecordedPlan {
                tool: "planstore.gizmo.delete".into(),
                args: json!({}),
                caller: None,
                changes: Vec::new(),
                confirmation,
                refusals,
                expires_at_ms: utils::time::now_millis_since_epoch() + expires_in,
            },
        );
        id
    }

    fn code_of(err: &anyhow::Error) -> Option<String> {
        err.downcast_ref::<OrcaError>().and_then(|e| e.code.clone())
    }

    #[test]
    fn an_expired_plan_is_refused() {
        let id = recorded(Confirmation::Click, Vec::new(), -1);
        let err = take_for(&id, &ctx(), None).err().expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_expired"));
    }

    #[test]
    fn a_plan_with_refusals_is_refused_and_dropped() {
        let refusal = PlanRefusal {
            item: "gateway/br0".into(),
            reason: "remote session".into(),
        };
        let id = recorded(Confirmation::Click, vec![refusal], 60_000);
        let err = take_for(&id, &ctx(), None).err().expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_refused"));
        assert!(!plans().contains_key(&id));
    }

    #[test]
    fn a_wrong_phrase_is_refused_and_the_plan_kept_for_a_retry() {
        let phrase = Confirmation::Typed {
            phrase: "frigg/nvme1n1".into(),
        };
        let id = recorded(phrase, Vec::new(), 60_000);
        let err = take_for(&id, &ctx(), Some("frigg")).err().expect("refused");
        let oe = err.downcast_ref::<OrcaError>().expect("orca error");
        assert_eq!(oe.code.as_deref(), Some("confirmation_mismatch"));
        assert_eq!(oe.kind.http_status(), 422);
        assert!(take_for(&id, &ctx(), Some("frigg/nvme1n1")).is_ok());
        assert!(!plans().contains_key(&id));
    }

    #[test]
    fn a_plan_is_applied_once() {
        let id = recorded(Confirmation::Click, Vec::new(), 60_000);
        assert!(take_for(&id, &ctx(), None).is_ok());
        let err = take_for(&id, &ctx(), None).err().expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_expired"));
    }
}
