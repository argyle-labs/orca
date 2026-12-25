use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("notify", include_str!("../mock/notify.json"));

#[orca_tool(
    id = "019b2e4b-ecd3-7a4c-8df5-32f450c6bace",
    domain = "notify",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1624: serves the notify.overview view model from fixtures."
)]
fn notify_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "notify.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "notify.overview", issue: 1624 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "notify.overview");
    }
}
