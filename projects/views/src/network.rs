use derive_tool::orca_tool;

use crate::args::{
    EmptyArgs, EntityArgs, MigrationIdArgs, MigrationPlanArgs, ResolveArgs, RoutePlanArgs,
    RouterArgs, SystemArgs,
};
use crate::mocked::Fixtures;
use crate::model::{
    DnsView, EntityRoutes, InterfaceList, MigrationOptions, MigrationView, Plan, Resolution,
    RouteIndex, RouterView,
};

static FIXTURES: Fixtures = Fixtures::new("network", include_str!("../mock/network.json"));

#[orca_tool(
    id = "019b2e5d-1d0a-747f-aa27-a8265f8cbf0a",
    domain = "route",
    verb = "index",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1591: serves the route.index view model from fixtures."
)]
fn route_index_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<RouteIndex> {
    crate::mocked::serve(&FIXTURES, "route.index", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "route.index", issue: 1591 }
}

#[orca_tool(
    id = "019b2e5f-3e25-7ca8-82d1-e9665fda8282",
    domain = "route",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1591: serves the route.view view model from fixtures."
)]
fn route_view_mock(args: EntityArgs, ctx: &contract::ToolCtx) -> anyhow::Result<EntityRoutes> {
    crate::mocked::serve(&FIXTURES, "route.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "route.view", issue: 1591 }
}

#[orca_tool(
    id = "019b2e4b-bc24-705f-b995-b2c553f18473",
    domain = "route",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1591: serves the route.plan view model from fixtures."
)]
fn route_plan_mock(args: RoutePlanArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Plan> {
    crate::mocked::serve(&FIXTURES, "route.plan", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "route.plan", issue: 1591 }
}

#[orca_tool(
    id = "019b2df9-a427-7766-a0b0-35175e538460",
    domain = "network.interface",
    verb = "list",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1627: serves the network.interface.list view model from fixtures."
)]
fn network_interface_list_mock(
    args: SystemArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<InterfaceList> {
    crate::mocked::serve(&FIXTURES, "network.interface.list", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "network.interface.list", issue: 1627 }
}

#[orca_tool(
    id = "019b2dcf-0825-779b-8a0d-9d1f577ebc59",
    domain = "network.router",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1627: serves the network.router.view view model from fixtures."
)]
fn network_router_view_mock(
    args: RouterArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<RouterView> {
    crate::mocked::serve(&FIXTURES, "network.router.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "network.router.view", issue: 1627 }
}

#[orca_tool(
    id = "019b2e10-f1eb-7003-92cb-175e56b0b1fb",
    domain = "dns",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1627: serves the dns.view view model from fixtures."
)]
fn dns_view_mock(args: EmptyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<DnsView> {
    crate::mocked::serve(&FIXTURES, "dns.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "dns.view", issue: 1627 }
}

#[orca_tool(
    id = "019b2df4-c83d-7927-8493-ebe8576db6cd",
    domain = "dns",
    verb = "resolve",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1627: serves the dns.resolve view model from fixtures."
)]
fn dns_resolve_mock(args: ResolveArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Resolution> {
    crate::mocked::serve(&FIXTURES, "dns.resolve", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "dns.resolve", issue: 1627 }
}

#[orca_tool(
    id = "019b2e58-e304-7a40-b80f-4aa655f38a4e",
    domain = "network.migration",
    verb = "options",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1627: serves the network.migration.options view model from fixtures."
)]
fn network_migration_options_mock(
    args: EmptyArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MigrationOptions> {
    crate::mocked::serve(&FIXTURES, "network.migration.options", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "network.migration.options", issue: 1627 }
}

#[orca_tool(
    id = "019b2e42-6219-733a-88e7-fcd95c8a9177",
    domain = "network.migration",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1627: serves the network.migration.plan view model from fixtures."
)]
fn network_migration_plan_mock(
    args: MigrationPlanArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MigrationView> {
    crate::mocked::serve(&FIXTURES, "network.migration.plan", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "network.migration.plan", issue: 1627 }
}

#[orca_tool(
    id = "019b2e04-4526-7a5c-a75d-8ca55e87924f",
    domain = "network.migration",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1627: serves the network.migration.view view model from fixtures."
)]
fn network_migration_view_mock(
    args: MigrationIdArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MigrationView> {
    crate::mocked::serve(&FIXTURES, "network.migration.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "network.migration.view", issue: 1627 }
}

#[cfg(test)]
mod tests {
    use crate::args::{
        EmptyArgs, EntityArgs, MigrationIdArgs, MigrationPlanArgs, ResolveArgs, RoutePlanArgs,
        RouterArgs, SystemArgs,
    };
    use crate::model::{
        DnsView, EntityRoutes, InterfaceList, MigrationOptions, MigrationView, Plan, Resolution,
        RouteIndex, RouterView,
    };

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<EmptyArgs, RouteIndex>(&super::FIXTURES, "route.index");
        crate::mocked::assert_typed::<EntityArgs, EntityRoutes>(&super::FIXTURES, "route.view");
        crate::mocked::assert_typed::<RoutePlanArgs, Plan>(&super::FIXTURES, "route.plan");
        crate::mocked::assert_typed::<SystemArgs, InterfaceList>(
            &super::FIXTURES,
            "network.interface.list",
        );
        crate::mocked::assert_typed::<RouterArgs, RouterView>(
            &super::FIXTURES,
            "network.router.view",
        );
        crate::mocked::assert_typed::<EmptyArgs, DnsView>(&super::FIXTURES, "dns.view");
        crate::mocked::assert_typed::<ResolveArgs, Resolution>(&super::FIXTURES, "dns.resolve");
        crate::mocked::assert_typed::<EmptyArgs, MigrationOptions>(
            &super::FIXTURES,
            "network.migration.options",
        );
        crate::mocked::assert_typed::<MigrationPlanArgs, MigrationView>(
            &super::FIXTURES,
            "network.migration.plan",
        );
        crate::mocked::assert_typed::<MigrationIdArgs, MigrationView>(
            &super::FIXTURES,
            "network.migration.view",
        );
    }
}
