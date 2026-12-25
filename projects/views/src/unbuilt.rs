use derive_tool::orca_tool;

use crate::args::{
    DraftOpenArgs, DraftValuesArgs, MigrationIdArgs, MigrationPlanArgs, MountRankArgs,
    MountSourceArgs, NoViewArgs, ReplicationEditorArgs, ReplicationPlanArgs, ResolveArgs,
    RoutePlanArgs, RouterArgs, ScopeArgs, SystemArgs,
};
use crate::model::{
    DiskList, DnsView, Draft, InterfaceList, MigrationOptions, MigrationView, NameResolution,
    PlanView, ReplicationEditor, RouterView, SeamPage, SourceCheck,
};
use crate::source::not_built;

#[orca_tool(
    id = "019b57a2-6850-7f11-aa80-af3e5cfb962a",
    domain = "draft",
    verb = "open",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Opens a server-driven editor. The service editor needs ServiceSpec composition (orca#1602) and the deploy editor needs DeployProvider matching (orca#1618)."
)]
fn draft_open_verb(_args: DraftOpenArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<Draft> {
    not_built(
        "draft.open",
        1617,
        "Opens a server-driven editor. The service editor needs ServiceSpec composition (orca#1602) and the deploy editor needs DeployProvider matching (orca#1618).",
    )
}
#[orca_tool(
    id = "019b57a2-421b-7553-be1b-6874514da4b5",
    domain = "draft",
    verb = "update",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Moves an open editor to a step and validates it. No editor can open until its source is built."
)]
fn draft_update_verb(_args: DraftValuesArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<Draft> {
    not_built(
        "draft.update",
        1617,
        "Moves an open editor to a step and validates it. No editor can open until its source is built.",
    )
}
#[orca_tool(
    id = "019b578c-cc51-79c5-8066-398d5841b23d",
    domain = "draft",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Plans an open editor's values. No editor can open until its source is built."
)]
fn draft_plan_verb(_args: DraftValuesArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<PlanView> {
    not_built(
        "draft.plan",
        1617,
        "Plans an open editor's values. No editor can open until its source is built.",
    )
}
#[orca_tool(
    id = "019b57eb-31d4-7be5-b92b-c5f8583a9fb8",
    domain = "storage.disk",
    verb = "list",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Lists every disk with SMART and uses. No provider reports a disk inventory yet."
)]
fn storage_disk_list_verb(_args: ScopeArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<DiskList> {
    not_built(
        "storage.disk.list",
        1585,
        "Lists every disk with SMART and uses. No provider reports a disk inventory yet.",
    )
}
#[orca_tool(
    id = "019b57f2-0eaa-7e94-9a55-b91e5deb9bdb",
    domain = "storage.mount",
    verb = "rank",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Re-ranks a share's sources. Ranking is not a verb on the storage seam yet."
)]
fn storage_mount_rank_verb(
    _args: MountRankArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<PlanView> {
    not_built(
        "storage.mount.rank",
        1587,
        "Re-ranks a share's sources. Ranking is not a verb on the storage seam yet.",
    )
}
#[orca_tool(
    id = "019b5797-cea7-7b38-8aac-12645f938b96",
    domain = "storage.mount",
    verb = "probe",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Probes one source of a mount. A per-source probe is not exposed by the storage seam yet."
)]
fn storage_mount_probe_verb(
    _args: MountSourceArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<SourceCheck> {
    not_built(
        "storage.mount.probe",
        1587,
        "Probes one source of a mount. A per-source probe is not exposed by the storage seam yet.",
    )
}
#[orca_tool(
    id = "019b5811-f4c5-7c6c-97d4-26d75c7db265",
    domain = "storage.replication",
    verb = "editor",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Opens the replication editor. No engine adapter declares its capabilities (two-way, several members, ignores) or settings, so the editor has nothing true to offer."
)]
fn storage_replication_editor_verb(
    _args: ReplicationEditorArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ReplicationEditor> {
    not_built(
        "storage.replication.editor",
        1588,
        "Opens the replication editor. No engine adapter declares its capabilities (two-way, several members, ignores) or settings, so the editor has nothing true to offer.",
    )
}
#[orca_tool(
    id = "019b580f-d236-71b8-8ff2-79c558728df7",
    domain = "storage.replication",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Plans a replication edit. No engine adapter can apply an edited spec, so there is no dry run to plan."
)]
fn storage_replication_plan_verb(
    _args: ReplicationPlanArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<PlanView> {
    not_built(
        "storage.replication.plan",
        1588,
        "Plans a replication edit. No engine adapter can apply an edited spec, so there is no dry run to plan.",
    )
}
#[orca_tool(
    id = "019b5804-e324-705f-b995-b2c553f18473",
    domain = "route",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Plans a route edit. No verb writes an entity's routes with a dry run; realizers only realize and withdraw one route."
)]
fn route_plan_verb(_args: RoutePlanArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<PlanView> {
    not_built(
        "route.plan",
        1591,
        "Plans a route edit. No verb writes an entity's routes with a dry run; realizers only realize and withdraw one route.",
    )
}
#[orca_tool(
    id = "019b57b2-cb27-7766-a0b0-35175e538460",
    domain = "network.interface",
    verb = "list",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Lists a system's links, bridges, VLANs and tunnels. No network seam reports interfaces yet."
)]
fn network_interface_list_verb(
    _args: SystemArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<InterfaceList> {
    not_built(
        "network.interface.list",
        1627,
        "Lists a system's links, bridges, VLANs and tunnels. No network seam reports interfaces yet.",
    )
}
#[orca_tool(
    id = "019b5788-2f25-779b-8a0d-9d1f577ebc59",
    domain = "network.router",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Shows a router's WANs, VLANs, DHCP, forwards and rules. The network seam is not built yet."
)]
fn network_router_view_verb(
    _args: RouterArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<RouterView> {
    not_built(
        "network.router.view",
        1627,
        "Shows a router's WANs, VLANs, DHCP, forwards and rules. The network seam is not built yet.",
    )
}
#[orca_tool(
    id = "019b57ca-18eb-7003-92cb-175e56b0b1fb",
    domain = "dns",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Lists DNS records across providers. The dns seam is not built yet."
)]
fn dns_view_verb(_args: NoViewArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<DnsView> {
    not_built(
        "dns.view",
        1627,
        "Lists DNS records across providers. The dns seam is not built yet.",
    )
}
#[orca_tool(
    id = "019b57ad-ef3d-7927-8493-ebe8576db6cd",
    domain = "dns",
    verb = "resolve",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Resolves a name in every context. The dns seam is not built yet."
)]
fn dns_resolve_verb(
    _args: ResolveArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<NameResolution> {
    not_built(
        "dns.resolve",
        1627,
        "Resolves a name in every context. The dns seam is not built yet.",
    )
}
#[orca_tool(
    id = "019b5812-0a04-7a40-b80f-4aa655f38a4e",
    domain = "network.migration",
    verb = "options",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Lists provider migrations. Like-provider export and import is not built yet."
)]
fn network_migration_options_verb(
    _args: NoViewArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MigrationOptions> {
    not_built(
        "network.migration.options",
        1627,
        "Lists provider migrations. Like-provider export and import is not built yet.",
    )
}
#[orca_tool(
    id = "019b57fb-8919-733a-88e7-fcd95c8a9177",
    domain = "network.migration",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Starts a provider migration. Like-provider export and import is not built yet."
)]
fn network_migration_plan_verb(
    _args: MigrationPlanArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MigrationView> {
    not_built(
        "network.migration.plan",
        1627,
        "Starts a provider migration. Like-provider export and import is not built yet.",
    )
}
#[orca_tool(
    id = "019b57bd-6c26-7a5c-a75d-8ca55e87924f",
    domain = "network.migration",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "Shows a provider migration. Like-provider export and import is not built yet."
)]
fn network_migration_view_verb(
    _args: MigrationIdArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MigrationView> {
    not_built(
        "network.migration.view",
        1627,
        "Shows a provider migration. Like-provider export and import is not built yet.",
    )
}

#[orca_tool(
    id = "019b580a-4f47-7144-a91b-3f6d5e2aaf2d",
    domain = "acquire",
    verb = "overview",
    role = "read",
    execute_gated = false,
    data_mutation = false,
    description = "The download queue, wanted items and download clients. The acquire and download seams are not built yet."
)]
fn acquire_overview_verb(_args: NoViewArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    not_built(
        "acquire.overview",
        1623,
        "The acquire and download seams are not built yet.",
    )
}
