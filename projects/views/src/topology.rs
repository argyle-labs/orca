use derive_tool::orca_tool;

use crate::args::{FilterArgs, NodeArgs};
use crate::mocked::Fixtures;
use crate::model::{SeamPage, TopologyView};

static FIXTURES: Fixtures = Fixtures::new("topology", include_str!("../mock/topology.json"));

#[orca_tool(
    id = "019b2e38-0f4f-77b5-b27b-e28753c2bcaa",
    domain = "topology",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1619: serves the topology.view view model from fixtures."
)]
fn topology_view_mock(args: FilterArgs, ctx: &contract::ToolCtx) -> anyhow::Result<TopologyView> {
    crate::mocked::serve(&FIXTURES, "topology.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "topology.view", issue: 1619 }
}

#[orca_tool(
    id = "019b2e29-050d-77dc-b486-8ac55afb847f",
    domain = "topology",
    verb = "node",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1619: serves the topology.node view model from fixtures."
)]
fn topology_node_mock(args: NodeArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "topology.node", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "topology.node", issue: 1619 }
}

#[cfg(test)]
mod tests {
    use crate::args::{FilterArgs, NodeArgs};
    use crate::model::{SeamPage, TopologyView};

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<FilterArgs, TopologyView>(&super::FIXTURES, "topology.view");
        crate::mocked::assert_typed::<NodeArgs, SeamPage>(&super::FIXTURES, "topology.node");
    }
}
