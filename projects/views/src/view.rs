use derive_tool::orca_tool;

use crate::args::{
    ActionPlanArgs, DraftOpenArgs, DraftValuesArgs, EmptyArgs, LogArgs, NavSearchArgs,
    PlanApplyArgs,
};
use crate::mocked::Fixtures;
use crate::model::{Draft, LogView, NavResults, NavView, Plan, PlanApplyOutput};

static FIXTURES: Fixtures = Fixtures::new("view", include_str!("../mock/view.json"));

#[orca_tool(
    id = "019b2dd3-67d2-741c-a31e-848c556a871a",
    domain = "nav",
    verb = "view",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1617: serves the nav.view view model from fixtures."
)]
fn nav_view_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<NavView> {
    crate::mocked::serve(&FIXTURES, "nav.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "nav.view", issue: 1617 }
}

#[orca_tool(
    id = "019b2e08-da46-73cc-ad35-1aad56a38a97",
    domain = "nav",
    verb = "search",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1617: serves the nav.search view model from fixtures."
)]
fn nav_search_mock(args: NavSearchArgs, ctx: &contract::ToolCtx) -> anyhow::Result<NavResults> {
    crate::mocked::serve(&FIXTURES, "nav.search", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "nav.search", issue: 1617 }
}

#[orca_tool(
    id = "019b2dfd-5efe-7632-97f6-f66c52138f90",
    domain = "plan",
    verb = "apply",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1590: serves the plan.apply view model from fixtures."
)]
fn plan_apply_mock(
    args: PlanApplyArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<PlanApplyOutput> {
    crate::mocked::serve(&FIXTURES, "plan.apply", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "plan.apply", issue: 1590 }
}

#[orca_tool(
    id = "019b2e63-74f7-7925-88e7-503454859528",
    domain = "action",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1590: serves the action.plan view model from fixtures."
)]
fn action_plan_mock(args: ActionPlanArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Plan> {
    crate::mocked::serve(&FIXTURES, "action.plan", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "action.plan", issue: 1590 }
}

#[orca_tool(
    id = "019b2df4-8c8b-7185-9548-be7a596085fe",
    domain = "log",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1617: serves the log.view view model from fixtures."
)]
fn log_view_mock(args: LogArgs, ctx: &contract::ToolCtx) -> anyhow::Result<LogView> {
    crate::mocked::serve(&FIXTURES, "log.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "log.view", issue: 1617 }
}

#[orca_tool(
    id = "019b2de9-4150-7f11-aa80-af3e5cfb962a",
    domain = "draft",
    verb = "open",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1617: serves the draft.open view model from fixtures."
)]
fn draft_open_mock(args: DraftOpenArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Draft> {
    crate::mocked::serve(&FIXTURES, "draft.open", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "draft.open", issue: 1617 }
}

#[orca_tool(
    id = "019b2de9-1b1b-7553-be1b-6874514da4b5",
    domain = "draft",
    verb = "update",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1617: serves the draft.update view model from fixtures."
)]
fn draft_update_mock(args: DraftValuesArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Draft> {
    crate::mocked::serve(&FIXTURES, "draft.update", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "draft.update", issue: 1617 }
}

#[orca_tool(
    id = "019b2dd3-a551-79c5-8066-398d5841b23d",
    domain = "draft",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1617: serves the draft.plan view model from fixtures."
)]
fn draft_plan_mock(args: DraftValuesArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Plan> {
    crate::mocked::serve(&FIXTURES, "draft.plan", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "draft.plan", issue: 1617 }
}

#[cfg(test)]
mod tests {
    use crate::args::{
        ActionPlanArgs, DraftOpenArgs, DraftValuesArgs, EmptyArgs, LogArgs, NavSearchArgs,
        PlanApplyArgs,
    };
    use crate::model::{Draft, LogView, NavResults, NavView, Plan, PlanApplyOutput};

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, NavView>(&super::FIXTURES, "nav.view");
        crate::mocked::assert_typed::<NavSearchArgs, NavResults>(&super::FIXTURES, "nav.search");
        crate::mocked::assert_typed::<PlanApplyArgs, PlanApplyOutput>(
            &super::FIXTURES,
            "plan.apply",
        );
        crate::mocked::assert_typed::<ActionPlanArgs, Plan>(&super::FIXTURES, "action.plan");
        crate::mocked::assert_typed::<LogArgs, LogView>(&super::FIXTURES, "log.view");
        crate::mocked::assert_typed::<DraftOpenArgs, Draft>(&super::FIXTURES, "draft.open");
        crate::mocked::assert_typed::<DraftValuesArgs, Draft>(&super::FIXTURES, "draft.update");
        crate::mocked::assert_typed::<DraftValuesArgs, Plan>(&super::FIXTURES, "draft.plan");
    }
}
