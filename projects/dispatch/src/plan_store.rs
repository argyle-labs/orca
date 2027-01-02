#![expect(
    clippy::disallowed_types,
    reason = "a recorded plan replays the verb's own JSON args through dispatch"
)]

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use utils::sync::LockExt;

use anyhow::Result;
use contract::plan::{Confirmation, DRY_RUN_FIELD, ExecutionPlan, PlanRefusal, PlannedChange};
use contract::{OrcaError, Risk, ToolCtx};
use serde_json::Value;
use utils::id::Id;

use crate::verb_meta::VerbMeta;

pub const PLAN_TTL: Duration = Duration::from_mins(10);
const MAX_PLANS: usize = 1024;
const MAX_PLANS_PER_CALLER: usize = 16;
const MAX_PLAN_ARGS_BYTES: usize = 64 * 1024;

struct RecordedPlan {
    tool: String,
    args: Value,
    owner: String,
    peer: Option<String>,
    summary: String,
    inputs: Option<Value>,
    revision: Option<String>,
    changes: Vec<PlannedChange>,
    confirmation: Confirmation,
    refusals: Vec<PlanRefusal>,
    expires_at_ms: i64,
}

static PLANS: LazyLock<Mutex<HashMap<Id, RecordedPlan>>> = LazyLock::new(Default::default);

#[orca::object(description = "The outcome of applying a reviewed plan.")]
pub struct PlanApplied {
    pub plan_id: Id,
    pub tool: String,
    #[orca(description = "The verb's own output.")]
    pub result: contract::JsonAny,
}

#[derive(Debug, Clone)]
pub struct RecordedPlanView {
    pub plan_id: Id,
    pub tool: String,
    pub summary: String,
    pub changes: Vec<PlannedChange>,
    pub confirmation: Confirmation,
    pub refusals: Vec<PlanRefusal>,
    pub expires_at_ms: i64,
}

#[must_use]
pub fn held_by(ctx: &ToolCtx) -> Vec<RecordedPlanView> {
    let Some(owner) = ctx.verified_caller().map(|c| c.user_id.clone()) else {
        return Vec::new();
    };
    let now = utils::time::now_millis_since_epoch();
    plans()
        .iter()
        .filter(|(_, p)| p.owner == owner && p.expires_at_ms > now)
        .map(|(plan_id, p)| RecordedPlanView {
            plan_id: plan_id.clone(),
            tool: p.tool.clone(),
            summary: p.summary.clone(),
            changes: p.changes.clone(),
            confirmation: p.confirmation.clone(),
            refusals: p.refusals.clone(),
            expires_at_ms: p.expires_at_ms,
        })
        .collect()
}

#[must_use]
pub fn dismiss(plan_id: &Id, ctx: &ToolCtx) -> bool {
    let Some(owner) = ctx.verified_caller().map(|c| c.user_id.clone()) else {
        return false;
    };
    let now = utils::time::now_millis_since_epoch();
    take_live(plan_id, now, &owner).is_some()
}

fn recordable_owner(ctx: &ToolCtx) -> Option<String> {
    let caller = ctx.verified_caller()?;
    (!ctx.relayed() && ctx.call_chain().is_empty() && !caller.user_id.is_empty())
        .then(|| caller.user_id.clone())
}

fn redact_secret_args(tool: &str, inputs: &mut Value) {
    let Some(obj) = inputs.as_object_mut() else {
        return;
    };
    for field in VerbMeta::secret_args_of(tool) {
        if let Some(v) = obj.get_mut(&field).filter(|v| !v.is_null()) {
            *v = Value::String(scrub::REDACTED.to_owned());
        }
    }
}

fn redact_all(inputs: &mut Value) {
    if let Some(obj) = inputs.as_object_mut() {
        obj.values_mut()
            .for_each(|v| *v = Value::String(scrub::REDACTED.to_owned()));
    }
}

fn holds_plaintext_secret(tool: &str, args: &Value) -> bool {
    VerbMeta::secret_args_of(tool)
        .iter()
        .any(|field| args.get(field).is_some_and(Value::is_string))
}

const PLAN_FIELD: &str = "plan";

fn plan_in(result: &Value) -> serde_json::Result<ExecutionPlan> {
    serde_json::from_value(result.get(PLAN_FIELD).unwrap_or(result).clone())
}

pub(crate) fn record(tool: &str, args: &Value, ctx: &ToolCtx, mut result: Value) -> Value {
    let Ok(plan) = plan_in(&result) else {
        return result;
    };
    let Ok(recorded) = serde_json::to_value(record_plan(tool, args, ctx, plan)) else {
        return result;
    };
    match result.get_mut(PLAN_FIELD) {
        Some(slot) => {
            *slot = recorded;
            result
        }
        None => recorded,
    }
}

fn record_plan(tool: &str, args: &Value, ctx: &ToolCtx, mut plan: ExecutionPlan) -> ExecutionPlan {
    let private = crate::registry::sensitive(tool);
    if private {
        redact_all(&mut plan.inputs.0);
    }
    redact_secret_args(tool, &mut plan.inputs.0);
    let verb_risk = VerbMeta::lookup(tool).map_or(Risk::Medium, |m| m.risk);
    plan.risk = plan.risk.max(verb_risk);
    plan.confirmation = confirmation_for(&plan, args, ctx);
    let frozen = plan
        .plan_id
        .as_ref()
        .map(|id| serde_json::json!({ "planId": id }));
    let pinned = plan.replay.take().map(|r| r.0).or(frozen);
    let inputs = pinned.is_none().then(|| plan.inputs.0.clone());
    let mut replay = pinned.unwrap_or_else(|| args.clone());
    if let Some(obj) = replay.as_object_mut() {
        obj.remove(DRY_RUN_FIELD);
    }
    let recordable = recordable_owner(ctx).filter(|_| {
        !private
            && !holds_plaintext_secret(tool, &replay)
            && serde_json::to_vec(&replay).is_ok_and(|b| b.len() <= MAX_PLAN_ARGS_BYTES)
    });
    let plan_id = recordable.and_then(|owner| {
        let plan_id = plan.plan_id.clone().unwrap_or_else(Id::mint);
        let expires_at_ms = utils::time::now_millis_since_epoch().saturating_add(ttl_ms());
        let recorded = RecordedPlan {
            tool: tool.to_owned(),
            args: replay,
            owner,
            peer: ctx.peer().map(str::to_owned),
            summary: plan.summary.clone(),
            inputs,
            revision: plan.revision.clone(),
            changes: plan.changes.clone(),
            confirmation: plan.confirmation.clone(),
            refusals: plan.refusals.clone(),
            expires_at_ms,
        };
        insert(plan_id.clone(), recorded).then_some((plan_id, expires_at_ms))
    });
    if let Some((id, expires_at_ms)) = plan_id {
        plan.plan_id = Some(id);
        plan.expires_at = Some(utils::time::Timestamp::at_unix_millis(expires_at_ms));
    }
    plan
}

fn ttl_ms() -> i64 {
    i64::try_from(PLAN_TTL.as_millis()).unwrap_or(i64::MAX)
}

fn confirmation_for(plan: &ExecutionPlan, args: &Value, ctx: &ToolCtx) -> Confirmation {
    if plan.risk < Risk::High {
        return Confirmation::Click;
    }
    let system = args
        .get(crate::SYSTEM_ID_KEY)
        .and_then(Value::as_str)
        .or_else(|| ctx.peer())
        .unwrap_or("this-system");
    let target = plan
        .changes
        .first()
        .map_or_else(|| plan.tool.clone(), |c| c.target.clone());
    Confirmation::Typed {
        phrase: format!("{target}@{system}"),
    }
}

fn plans() -> std::sync::MutexGuard<'static, HashMap<Id, RecordedPlan>> {
    PLANS.locked()
}

fn insert(plan_id: Id, plan: RecordedPlan) -> bool {
    let now = utils::time::now_millis_since_epoch();
    let mut plans = plans();
    plans.retain(|_, p| p.expires_at_ms > now);
    let mut own: Vec<(Id, i64)> = plans
        .iter()
        .filter(|(_, p)| p.owner == plan.owner)
        .map(|(id, p)| (id.clone(), p.expires_at_ms))
        .collect();
    own.sort_by_key(|(_, expires)| *expires);
    let excess = (own.len() + 1).saturating_sub(MAX_PLANS_PER_CALLER);
    for (id, _) in own.into_iter().take(excess) {
        plans.remove(&id);
    }
    let admitted = plans.len() < MAX_PLANS;
    if admitted {
        plans.insert(plan_id, plan);
    }
    drop(plans);
    admitted
}

fn expired(plan_id: &Id) -> OrcaError {
    OrcaError::not_found(format!(
        "plan {plan_id} is unknown or expired; run the verb with `dryRun: true` to plan again"
    ))
    .with_code(contract::ErrorCode::PlanExpired)
}

fn take_live(plan_id: &Id, now: i64, owner: &str) -> Option<RecordedPlan> {
    let mut plans = plans();
    let live = plans
        .get(plan_id)
        .is_some_and(|p| p.expires_at_ms > now && p.owner == owner);
    let taken = live.then(|| plans.remove(plan_id)).flatten();
    drop(plans);
    taken
}

fn take_for(plan_id: &Id, ctx: &ToolCtx, confirmation: Option<&str>) -> Result<RecordedPlan> {
    let Some(owner) = ctx.verified_caller().map(|c| c.user_id.clone()) else {
        return Err(OrcaError::forbidden(
            "applying a plan needs a signed-in caller: plans belong to the user who made them",
        )
        .with_code(contract::ErrorCode::PlanCallerRequired)
        .into());
    };
    let now = utils::time::now_millis_since_epoch();
    let Some(plan) = take_live(plan_id, now, &owner) else {
        return Err(expired(plan_id).into());
    };
    if let Some(refusal) = plan.refusals.first() {
        return Err(OrcaError::conflict(format!(
            "plan {plan_id} cannot be applied: {}: {}",
            refusal.item, refusal.reason
        ))
        .with_code(contract::ErrorCode::PlanRefused)
        .into());
    }
    if let Confirmation::Typed { phrase } = &plan.confirmation
        && confirmation != Some(phrase.as_str())
    {
        let err = OrcaError::unprocessable(format!(
            "plan {plan_id} needs the confirmation phrase `{phrase}`"
        ))
        .with_code(contract::ErrorCode::ConfirmationMismatch)
        .with_field("confirmation");
        plans().insert(plan_id.clone(), plan);
        return Err(err.into());
    }
    Ok(plan)
}

fn stale(plan_id: &Id, tool: &str) -> anyhow::Error {
    OrcaError::conflict(format!(
        "plan {plan_id} is stale: {tool} would now do something else; plan again"
    ))
    .with_code(contract::ErrorCode::PlanStale)
    .into()
}

pub async fn apply(plan_id: &Id, confirmation: Option<&str>, ctx: &ToolCtx) -> Result<PlanApplied> {
    let plan = take_for(plan_id, ctx, confirmation)?;
    if ctx.peer().is_some_and(|p| plan.peer.as_deref() != Some(p)) {
        return Err(OrcaError::conflict(format!(
            "plan {plan_id} was planned for another system; plan again for this one"
        ))
        .with_code(contract::ErrorCode::PlanRoutingChanged)
        .into());
    }
    let mut routed = ctx.clone();
    routed.set_peer(plan.peer.clone());
    let mut probe = plan.args.clone();
    if let Some(obj) = probe.as_object_mut() {
        obj.insert(DRY_RUN_FIELD.to_owned(), Value::Bool(true));
    }
    let fresh = crate::registry::dispatch_preview(&plan.tool, probe, &routed).await?;
    let mut fresh = plan_in(&fresh).map_err(|e| {
        OrcaError::internal(format!(
            "{}: a fresh dry run did not return a plan: {e}",
            plan.tool
        ))
    })?;
    redact_secret_args(&plan.tool, &mut fresh.inputs.0);
    if fresh.changes != plan.changes
        || fresh.summary != plan.summary
        || fresh.revision != plan.revision
        || plan.inputs.is_some_and(|inputs| fresh.inputs.0 != inputs)
        || !fresh.refusals.is_empty()
    {
        return Err(stale(plan_id, &plan.tool));
    }
    let result = crate::registry::dispatch(&plan.tool, plan.args, &routed).await?;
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

    fn plan_for(tool: &str) -> Value {
        serde_json::to_value(ExecutionPlan::generic(tool, json!({ "x": 1 }).into())).expect("plan")
    }

    fn ctx_for(user: &str) -> ToolCtx {
        let mut ctx = tool_registry::test_ctx();
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: user.to_owned(),
            username: user.to_owned(),
            role: "admin".to_owned(),
            can_mutate: true,
            tool_domain: None,
        }));
        ctx
    }

    fn new_id() -> Id {
        Id::mint()
    }

    fn code_of(err: &anyhow::Error) -> Option<String> {
        err.downcast_ref::<OrcaError>()
            .and_then(|e| e.code.as_ref().map(ToString::to_string))
    }

    fn recorded(
        owner: &str,
        confirmation: Confirmation,
        refusals: Vec<PlanRefusal>,
        expires_in: i64,
    ) -> Id {
        let id = new_id();
        assert!(insert(
            id.clone(),
            RecordedPlan {
                tool: "planstore.gizmo.delete".into(),
                args: json!({}),
                owner: owner.into(),
                peer: None,
                summary: String::new(),
                inputs: Some(json!({})),
                revision: None,
                changes: Vec::new(),
                confirmation,
                refusals,
                expires_at_ms: utils::time::now_millis_since_epoch() + expires_in,
            },
        ));
        id
    }

    #[test]
    fn a_pinned_plan_records_its_replay_args_instead_of_the_call() {
        let pinned = ExecutionPlan::generic("planstore.gizmo.prune", json!({}).into())
            .replaying(json!({ "items": ["a"], "dryRun": true }).into());
        let out = record(
            "planstore.gizmo.prune",
            &json!({ "dryRun": true }),
            &ctx_for("rec-pin"),
            serde_json::to_value(pinned).expect("plan"),
        );
        assert!(out.get("replay").is_none(), "{out}");
        let id: Id = serde_json::from_value(out["planId"].clone()).expect("planId");
        let recorded = plans().remove(&id).expect("recorded");
        assert_eq!(recorded.args, json!({ "items": ["a"] }));
    }

    #[test]
    fn a_plan_result_is_recorded_for_its_caller_with_risk_confirmation_and_expiry() {
        let out = record(
            "planstore.gizmo.tune",
            &json!({ "x": 1, "dryRun": true }),
            &ctx_for("rec-a"),
            plan_for("planstore.gizmo.tune"),
        );
        assert_eq!(out["risk"], "medium");
        assert_eq!(out["confirmation"], json!({ "kind": "click" }));
        let expires: utils::time::Timestamp =
            serde_json::from_value(out["expiresAt"].clone()).expect("expiresAt");
        assert!(expires > utils::time::now());
        let id: Id = serde_json::from_value(out["planId"].clone()).expect("planId");
        let recorded = plans().remove(&id).expect("recorded");
        assert_eq!(recorded.args, json!({ "x": 1 }));
        assert_eq!(recorded.owner, "rec-a");
    }

    #[test]
    fn a_plan_without_a_verified_top_level_caller_is_not_recorded() {
        let anonymous = record(
            "planstore.gizmo.tune",
            &json!({}),
            &tool_registry::test_ctx(),
            plan_for("planstore.gizmo.tune"),
        );
        assert!(anonymous.get("planId").is_none());
        let mut nested = ctx_for("rec-nested");
        nested.set_call_chain(vec!["outer.verb".into()]);
        let nested = record(
            "planstore.gizmo.tune",
            &json!({}),
            &nested,
            plan_for("planstore.gizmo.tune"),
        );
        assert!(nested.get("planId").is_none());
    }

    #[test]
    fn oversized_args_are_not_recorded() {
        let big = json!({ "blob": "x".repeat(MAX_PLAN_ARGS_BYTES + 1) });
        let out = record(
            "planstore.gizmo.tune",
            &big,
            &ctx_for("rec-big"),
            plan_for("planstore.gizmo.tune"),
        );
        assert!(out.get("planId").is_none());
    }

    #[test]
    fn a_non_plan_result_passes_through_unrecorded() {
        let result = json!({ "dryRun": true, "deleted": 0 });
        let out = record(
            "planstore.other",
            &json!({}),
            &ctx_for("rec-b"),
            result.clone(),
        );
        assert_eq!(out, result);
    }

    #[test]
    fn a_high_risk_generic_plan_needs_target_and_system_typed() {
        let mut plan = ExecutionPlan::generic("planstore.disk.format", json!({}).into());
        plan.risk = Risk::High;
        let args = json!({ "systemId": "019f0000-0000-7000-8000-000000000001" });
        assert_eq!(
            confirmation_for(&plan, &args, &ctx_for("rec-c")),
            Confirmation::Typed {
                phrase: "planstore.disk.format@019f0000-0000-7000-8000-000000000001".into()
            }
        );
        let plan = plan.detailed(
            "would format",
            vec![PlannedChange::new("frigg/nvme1n1", "format")],
        );
        let mut plan = plan;
        plan.risk = Risk::High;
        assert_eq!(
            confirmation_for(&plan, &json!({}), &ctx_for("rec-c")),
            Confirmation::Typed {
                phrase: "frigg/nvme1n1@this-system".into()
            }
        );
    }

    #[test]
    fn one_caller_filling_its_quota_evicts_only_its_own_oldest_plans() {
        let other = recorded("quota-other", Confirmation::Click, Vec::new(), 60_000);
        let first = recorded("quota-noisy", Confirmation::Click, Vec::new(), 1_000);
        for _ in 0..MAX_PLANS_PER_CALLER {
            recorded("quota-noisy", Confirmation::Click, Vec::new(), 60_000);
        }
        let (kept_other, kept_first, noisy) = {
            let plans = plans();
            (
                plans.contains_key(&other),
                plans.contains_key(&first),
                plans.values().filter(|p| p.owner == "quota-noisy").count(),
            )
        };
        assert!(kept_other, "another caller's plan survives");
        assert!(!kept_first, "the noisy caller's oldest is evicted");
        assert_eq!(noisy, MAX_PLANS_PER_CALLER);
    }

    #[test]
    fn another_users_plan_is_expired_for_them() {
        let id = recorded("owner-x", Confirmation::Click, Vec::new(), 60_000);
        let err = take_for(&id, &ctx_for("owner-y"), None)
            .err()
            .expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_expired"));
        assert!(take_for(&id, &ctx_for("owner-x"), None).is_ok());
    }

    #[test]
    fn apply_without_a_caller_is_refused() {
        let id = recorded("owner-z", Confirmation::Click, Vec::new(), 60_000);
        let err = take_for(&id, &tool_registry::test_ctx(), None)
            .err()
            .expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_caller_required"));
    }

    #[test]
    fn an_unknown_or_expired_plan_is_refused() {
        let err = take_for(&new_id(), &ctx_for("exp"), None)
            .err()
            .expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_expired"));
        let id = recorded("exp", Confirmation::Click, Vec::new(), -1);
        let err = take_for(&id, &ctx_for("exp"), None).err().expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_expired"));
    }

    #[test]
    fn a_plan_with_refusals_is_refused_and_dropped() {
        let refusal = PlanRefusal {
            item: "gateway/br0".into(),
            reason: "remote session".into(),
        };
        let id = recorded("ref", Confirmation::Click, vec![refusal], 60_000);
        let err = take_for(&id, &ctx_for("ref"), None).err().expect("refused");
        assert_eq!(code_of(&err).as_deref(), Some("plan_refused"));
        assert!(!plans().contains_key(&id));
    }

    #[test]
    fn a_wrong_phrase_is_refused_and_the_plan_kept_for_a_retry() {
        let phrase = Confirmation::Typed {
            phrase: "frigg/nvme1n1@this-system".into(),
        };
        let id = recorded("phr", phrase, Vec::new(), 60_000);
        let err = take_for(&id, &ctx_for("phr"), Some("frigg"))
            .err()
            .expect("refused");
        let oe = err.downcast_ref::<OrcaError>().expect("orca error");
        assert_eq!(oe.code.as_deref(), Some("confirmation_mismatch"));
        assert_eq!(oe.kind.http_status(), 422);
        assert!(take_for(&id, &ctx_for("phr"), Some("frigg/nvme1n1@this-system")).is_ok());
        let err = take_for(&id, &ctx_for("phr"), Some("frigg/nvme1n1@this-system"))
            .err()
            .expect("once");
        assert_eq!(code_of(&err).as_deref(), Some("plan_expired"));
    }
}
