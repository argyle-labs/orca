use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("change", include_str!("../mock/change.json"));

#[orca_tool(
    id = "019b2df0-9fa2-703f-a2f7-de175bd4a362",
    domain = "change",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1628: serves the change.overview view model from fixtures."
)]
fn change_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "change.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "change.overview", issue: 1628 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "change.overview");
    }
}
