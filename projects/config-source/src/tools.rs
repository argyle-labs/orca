use crate::pipeline::{RunOutcome, RunReport};
use crate::repo;
use crate::sync;
use contract::plan::{ExecutionPlan, PlannedChange};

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

#[must_use]
pub fn actor(ctx: &contract::ToolCtx) -> String {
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
            "a held plan is refused by activities.patch"
        );
    }
}
