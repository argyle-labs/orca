use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("library", include_str!("../mock/library.json"));

#[orca_tool(
    id = "019b2e4b-654a-7f50-9d94-83345fa5806f",
    domain = "library",
    verb = "overview",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1622: serves the library.overview view model from fixtures."
)]
fn library_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "library.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "library.overview", issue: 1622 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "library.overview");
    }
}
