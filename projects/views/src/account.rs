use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("account", include_str!("../mock/account.json"));

#[orca_tool(
    id = "019b2df2-4ba5-7d0d-8b71-28135eda9052",
    domain = "account",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1621: serves the account.overview view model from fixtures."
)]
fn account_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "account.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "account.overview", issue: 1621 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "account.overview");
    }
}
