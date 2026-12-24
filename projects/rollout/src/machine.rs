use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::plan::{PlanState, RollTargetStatus, RolloutPlan};

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "An operator control on a roll plan.")]
pub enum ControlAction {
    #[default]
    #[orca(
        description = "Stop rolling after the system in flight; nothing further applies until resumed."
    )]
    Pause,
    #[orca(
        description = "Continue a paused or halted plan in its windows. On a halted plan the failed systems of the current ring are retried."
    )]
    Resume,
    #[orca(description = "Abandon this release; it will not roll. Terminal.")]
    Skip,
    #[orca(
        description = "Roll the next ring now, ignoring maintenance windows. Retries failed systems on a halted plan. Needs `confirm`."
    )]
    Force,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "What one audited rollout step was.")]
pub enum AuditAction {
    Planned,
    Apply,
    HealthGate,
    Rollback,
    Halted,
    Completed,
    Paused,
    Resumed,
    Skipped,
    Forced,
}

impl From<ControlAction> for AuditAction {
    fn from(action: ControlAction) -> Self {
        match action {
            ControlAction::Pause => Self::Paused,
            ControlAction::Resume => Self::Resumed,
            ControlAction::Skip => Self::Skipped,
            ControlAction::Force => Self::Forced,
        }
    }
}

fn retry_failures(plan: &mut RolloutPlan) {
    let Some(ring) = plan.current_ring().and_then(|i| plan.rings.get_mut(i)) else {
        return;
    };
    for target in ring.targets.iter_mut().filter(|t| t.status.is_failure()) {
        target.status = RollTargetStatus::Pending;
        target.reason = None;
    }
    plan.halt_reason = None;
}

pub fn apply_control(plan: &mut RolloutPlan, action: ControlAction) -> Result<(), String> {
    let refuse = |state: PlanState| {
        Err(format!(
            "cannot {} a plan that is {}",
            format!("{action:?}").to_lowercase(),
            state.as_str()
        ))
    };
    let state = plan.state;
    if state.is_terminal() {
        return refuse(state);
    }
    match (action, state) {
        (ControlAction::Pause, PlanState::Scheduled | PlanState::Rolling | PlanState::Halted) => {
            plan.state = PlanState::Paused;
        }
        (ControlAction::Resume, PlanState::Paused | PlanState::Halted) => {
            retry_failures(plan);
            plan.state = PlanState::Scheduled;
        }
        (ControlAction::Skip, _) => plan.state = PlanState::Skipped,
        (ControlAction::Force, PlanState::Scheduled | PlanState::Paused | PlanState::Halted) => {
            retry_failures(plan);
            plan.state = PlanState::Scheduled;
            plan.forced = true;
        }
        (ControlAction::Pause | ControlAction::Resume | ControlAction::Force, _) => {
            return refuse(state);
        }
    }
    plan.updated_at = utils::time::now_rfc3339();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingOutcome {
    Advanced,
    Waiting,
    Halted,
}

pub fn settle(plan: &mut RolloutPlan) -> RingOutcome {
    plan.updated_at = utils::time::now_rfc3339();
    let failed = plan
        .rings
        .iter()
        .flat_map(|r| r.targets.iter())
        .find(|t| t.status.is_failure());
    if let Some(t) = failed {
        plan.halt_reason = Some(format!(
            "{} failed: {}",
            t.host,
            t.reason.as_deref().unwrap_or("no reason recorded")
        ));
        if plan.state != PlanState::Paused {
            plan.state = PlanState::Halted;
        }
        return RingOutcome::Halted;
    }
    if plan.current_ring().is_none() {
        plan.state = PlanState::Completed;
        plan.forced = false;
        return RingOutcome::Advanced;
    }
    let ring_open = plan
        .current_ring()
        .and_then(|i| plan.rings.get(i))
        .is_some_and(|r| {
            r.targets
                .iter()
                .any(|t| t.status != RollTargetStatus::Pending)
        });
    if plan.state == PlanState::Rolling {
        plan.state = PlanState::Scheduled;
    }
    if ring_open {
        RingOutcome::Waiting
    } else {
        plan.forced = false;
        RingOutcome::Advanced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::tests::orca_plan;

    #[test]
    fn controls_follow_the_state_machine() {
        let mut plan = orca_plan();
        apply_control(&mut plan, ControlAction::Pause).unwrap();
        assert_eq!(plan.state, PlanState::Paused);
        assert!(apply_control(&mut plan, ControlAction::Pause).is_err());
        apply_control(&mut plan, ControlAction::Resume).unwrap();
        assert_eq!(plan.state, PlanState::Scheduled);
        assert!(apply_control(&mut plan, ControlAction::Resume).is_err());
        apply_control(&mut plan, ControlAction::Force).unwrap();
        assert!(plan.forced);
        apply_control(&mut plan, ControlAction::Skip).unwrap();
        assert_eq!(plan.state, PlanState::Skipped);
        for action in [
            ControlAction::Pause,
            ControlAction::Resume,
            ControlAction::Skip,
            ControlAction::Force,
        ] {
            let err = apply_control(&mut plan, action).unwrap_err();
            assert!(err.contains("skipped"), "{err}");
        }
    }

    #[test]
    fn a_failure_halts_and_resume_retries_only_the_failed() {
        let mut plan = orca_plan();
        plan.rings[0].targets[0].status = RollTargetStatus::RolledBack;
        plan.rings[0].targets[0].reason = Some("health gate timed out".to_owned());
        assert_eq!(settle(&mut plan), RingOutcome::Halted);
        assert_eq!(plan.state, PlanState::Halted);
        assert!(
            plan.halt_reason
                .as_deref()
                .unwrap()
                .contains("media failed: health gate")
        );
        apply_control(&mut plan, ControlAction::Resume).unwrap();
        assert_eq!(plan.rings[0].targets[0].status, RollTargetStatus::Pending);
        assert_eq!(plan.halt_reason, None);
        assert_eq!(plan.state, PlanState::Scheduled);
    }

    #[test]
    fn a_failure_never_overwrites_a_pause() {
        let mut plan = orca_plan();
        plan.state = PlanState::Paused;
        plan.rings[0].targets[0].status = RollTargetStatus::Failed;
        assert_eq!(settle(&mut plan), RingOutcome::Halted);
        assert_eq!(plan.state, PlanState::Paused);
        assert!(plan.halt_reason.is_some());
    }

    #[test]
    fn settling_tracks_ring_progress_and_completion() {
        let mut plan = orca_plan();
        plan.state = PlanState::Rolling;
        plan.forced = true;
        plan.rings[0].targets[0].status = RollTargetStatus::Healthy;
        assert_eq!(settle(&mut plan), RingOutcome::Waiting);
        assert_eq!(plan.state, PlanState::Scheduled);
        assert!(plan.forced, "a force lasts until its ring is done");
        plan.rings[0].targets[1].status = RollTargetStatus::Withdrawn;
        assert_eq!(
            settle(&mut plan),
            RingOutcome::Advanced,
            "a withdrawn target counts as done"
        );
        assert_eq!(plan.state, PlanState::Scheduled);
        assert!(!plan.forced, "a force ends with its ring");
        plan.rings[1].targets[0].status = RollTargetStatus::Healthy;
        assert_eq!(settle(&mut plan), RingOutcome::Advanced);
        assert_eq!(plan.state, PlanState::Completed);
    }
}
