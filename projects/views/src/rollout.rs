use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("rollout", include_str!("../mock/rollout.json"));

#[orca_tool(
    id = "019b2e46-3326-7f37-bf27-b3fe56b0aac2",
    domain = "rollout",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1554: serves the rollout.overview view model from fixtures."
)]
fn rollout_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "rollout.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "rollout.overview", issue: 1554 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "rollout.overview");
    }
}
