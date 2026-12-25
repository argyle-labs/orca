use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("secret", include_str!("../mock/secret.json"));

#[orca_tool(
    id = "019b2de2-6e35-75b7-a5a8-8a4550798bf0",
    domain = "secret",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1625: serves the secret.overview view model from fixtures."
)]
fn secret_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "secret.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "secret.overview", issue: 1625 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "secret.overview");
    }
}
