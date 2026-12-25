use derive_tool::orca_tool;

use crate::args::{EmptyArgs, ServiceIdArgs};
use crate::mocked::Fixtures;
use crate::model::{ServiceList, ServiceView};

static FIXTURES: Fixtures = Fixtures::new("service", include_str!("../mock/service.json"));

#[orca_tool(
    id = "019b2e1b-d5a8-7813-9a2e-d198592082ce",
    domain = "service",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1602: serves the service.overview view model from fixtures."
)]
fn service_overview_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<ServiceList> {
    crate::mocked::serve(&FIXTURES, "service.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "service.overview", issue: 1602 }
}

#[orca_tool(
    id = "019b2e65-5f88-7a32-a75d-e7eb51158373",
    domain = "service",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1602: serves the service.view view model from fixtures."
)]
fn service_view_mock(args: ServiceIdArgs, ctx: &contract::ToolCtx) -> anyhow::Result<ServiceView> {
    crate::mocked::serve(&FIXTURES, "service.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "service.view", issue: 1602 }
}

#[cfg(test)]
mod tests {
    use crate::args::{EmptyArgs, ServiceIdArgs};
    use crate::model::{ServiceList, ServiceView};

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, ServiceList>(&super::FIXTURES, "service.overview");
        crate::mocked::assert_typed::<ServiceIdArgs, ServiceView>(&super::FIXTURES, "service.view");
    }
}
