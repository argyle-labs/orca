use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("acquire", include_str!("../mock/acquire.json"));

#[orca_tool(
    id = "019b2e51-2847-7144-a91b-3f6d5e2aaf2d",
    domain = "acquire",
    verb = "overview",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1623: serves the acquire.overview view model from fixtures."
)]
fn acquire_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "acquire.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "acquire.overview", issue: 1623 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "acquire.overview");
    }
}
