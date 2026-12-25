use derive_tool::orca_tool;

use crate::args::{EmptyArgs, PluginIdArgs};
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("plugin", include_str!("../mock/plugin.json"));

#[orca_tool(
    id = "019b2ddb-cb1a-7daa-8e7d-6fec5c4e99f7",
    domain = "plugin",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1626: serves the plugin.overview view model from fixtures."
)]
fn plugin_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "plugin.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "plugin.overview", issue: 1626 }
}

#[orca_tool(
    id = "019b2dec-0be1-7349-b84d-a82d58c99404",
    domain = "plugin",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1626: serves the plugin.view view model from fixtures."
)]
fn plugin_view_mock(args: PluginIdArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "plugin.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "plugin.view", issue: 1626 }
}

#[cfg(test)]
mod tests {
    use crate::args::{EmptyArgs, PluginIdArgs};
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, SeamPage>(&super::FIXTURES, "plugin.overview");
        crate::mocked::assert_typed::<PluginIdArgs, SeamPage>(&super::FIXTURES, "plugin.view");
    }
}
