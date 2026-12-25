use derive_tool::orca_tool;

use crate::args::EmptyArgs;
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("backup", include_str!("../mock/backup.json"));

#[orca_tool(
    id = "019b2e57-1955-7bf2-94db-5ee457bb93c5",
    domain = "backup",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1620: serves the backup.overview view model from fixtures."
)]
fn backup_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "backup.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "backup.overview", issue: 1620 }
}

#[cfg(test)]
mod tests {
    use crate::args::EmptyArgs;
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "backup.overview");
    }
}
