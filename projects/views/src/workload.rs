use derive_tool::orca_tool;

use crate::args::{ScopeArgs, WorkloadIdArgs};
use crate::mocked::Fixtures;
use crate::model::SeamPage;

static FIXTURES: Fixtures = Fixtures::new("workload", include_str!("../mock/workload.json"));

#[orca_tool(
    id = "019b2e3d-a89a-7c11-8958-57055deb971a",
    domain = "workload",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1618: serves the workload.overview view model from fixtures."
)]
fn workload_overview_mock(args: ScopeArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "workload.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "workload.overview", issue: 1618 }
}

#[orca_tool(
    id = "019b2e12-a426-75b5-83ea-db4956a2abfa",
    domain = "workload",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1618: serves the workload.view view model from fixtures."
)]
fn workload_view_mock(args: WorkloadIdArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    crate::mocked::serve(&FIXTURES, "workload.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "workload.view", issue: 1618 }
}

#[cfg(test)]
mod tests {
    use crate::args::{ScopeArgs, WorkloadIdArgs};
    use crate::model::SeamPage;

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<ScopeArgs, SeamPage>(&super::FIXTURES, "workload.overview");
        crate::mocked::assert_typed::<WorkloadIdArgs, SeamPage>(&super::FIXTURES, "workload.view");
    }
}
