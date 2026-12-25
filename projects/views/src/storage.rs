use derive_tool::orca_tool;

use crate::args::{
    MountIdArgs, MountRankArgs, MountSourceArgs, ReplicationEditorArgs, ReplicationPlanArgs,
    ScopeArgs,
};
use crate::mocked::Fixtures;
use crate::model::{
    DiskList, MountDetail, MountList, Plan, ReplicationEditor, ReplicationList, SourceProbe,
    StorageOverview,
};

static FIXTURES: Fixtures = Fixtures::new("storage", include_str!("../mock/storage.json"));

#[orca_tool(
    id = "019b2e5f-a42e-7b5f-aad6-11875ba6805a",
    domain = "storage",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1589: serves the storage.overview view model from fixtures."
)]
fn storage_overview_mock(
    args: ScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<StorageOverview> {
    crate::mocked::serve(&FIXTURES, "storage.overview", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.overview", issue: 1589 }
}

#[orca_tool(
    id = "019b2e32-0ad4-7be5-b92b-c5f8583a9fb8",
    domain = "storage.disk",
    verb = "list",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1585: serves the storage.disk.list view model from fixtures."
)]
fn storage_disk_list_mock(args: ScopeArgs, ctx: &contract::ToolCtx) -> anyhow::Result<DiskList> {
    crate::mocked::serve(&FIXTURES, "storage.disk.list", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.disk.list", issue: 1585 }
}

#[orca_tool(
    id = "019b2e49-d146-731d-8ca2-32df55008658",
    domain = "storage.mount",
    verb = "summary",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1586: serves the storage.mount.summary view model from fixtures."
)]
fn storage_mount_summary_mock(
    args: ScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MountList> {
    crate::mocked::serve(&FIXTURES, "storage.mount.summary", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.mount.summary", issue: 1586 }
}

#[orca_tool(
    id = "019b2e02-0037-7c75-8dd3-891e5d6a8256",
    domain = "storage.mount",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1586: serves the storage.mount.view view model from fixtures."
)]
fn storage_mount_view_mock(
    args: MountIdArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MountDetail> {
    crate::mocked::serve(&FIXTURES, "storage.mount.view", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.mount.view", issue: 1586 }
}

#[orca_tool(
    id = "019b2e38-e7aa-7e94-9a55-b91e5deb9bdb",
    domain = "storage.mount",
    verb = "rank",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1587: serves the storage.mount.rank view model from fixtures."
)]
fn storage_mount_rank_mock(args: MountRankArgs, ctx: &contract::ToolCtx) -> anyhow::Result<Plan> {
    crate::mocked::serve(&FIXTURES, "storage.mount.rank", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.mount.rank", issue: 1587 }
}

#[orca_tool(
    id = "019b2dde-a7a7-7b38-8aac-12645f938b96",
    domain = "storage.mount",
    verb = "probe",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1587: serves the storage.mount.probe view model from fixtures."
)]
fn storage_mount_probe_mock(
    args: MountSourceArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SourceProbe> {
    crate::mocked::serve(&FIXTURES, "storage.mount.probe", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.mount.probe", issue: 1587 }
}

#[orca_tool(
    id = "019b2de9-1ab6-7b1c-b8b3-b3cb5be0b041",
    domain = "storage.replication",
    verb = "summary",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1588: serves the storage.replication.summary view model from fixtures."
)]
fn storage_replication_summary_mock(
    args: ScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ReplicationList> {
    crate::mocked::serve(&FIXTURES, "storage.replication.summary", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.replication.summary", issue: 1588 }
}

#[orca_tool(
    id = "019b2e58-cdc5-7c6c-97d4-26d75c7db265",
    domain = "storage.replication",
    verb = "editor",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1588: serves the storage.replication.editor view model from fixtures."
)]
fn storage_replication_editor_mock(
    args: ReplicationEditorArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ReplicationEditor> {
    crate::mocked::serve(&FIXTURES, "storage.replication.editor", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.replication.editor", issue: 1588 }
}

#[orca_tool(
    id = "019b2e56-ab36-71b8-8ff2-79c558728df7",
    domain = "storage.replication",
    verb = "plan",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    description = "MOCKED until orca#1588: serves the storage.replication.plan view model from fixtures."
)]
fn storage_replication_plan_mock(
    args: ReplicationPlanArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<Plan> {
    crate::mocked::serve(&FIXTURES, "storage.replication.plan", args, ctx)
}

inventory::submit! {
    crate::mocked::MockedOperation { operation: "storage.replication.plan", issue: 1588 }
}

#[cfg(test)]
mod tests {
    use crate::args::{
        MountIdArgs, MountRankArgs, MountSourceArgs, ReplicationEditorArgs, ReplicationPlanArgs,
        ScopeArgs,
    };
    use crate::model::{
        DiskList, MountDetail, MountList, Plan, ReplicationEditor, ReplicationList, SourceProbe,
        StorageOverview,
    };

    #[test]
    fn fixtures_match_the_contract() {
        crate::mocked::assert_typed::<ScopeArgs, StorageOverview>(
            &super::FIXTURES,
            "storage.overview",
        );
        crate::mocked::assert_typed::<ScopeArgs, DiskList>(&super::FIXTURES, "storage.disk.list");
        crate::mocked::assert_typed::<ScopeArgs, MountList>(
            &super::FIXTURES,
            "storage.mount.summary",
        );
        crate::mocked::assert_typed::<MountIdArgs, MountDetail>(
            &super::FIXTURES,
            "storage.mount.view",
        );
        crate::mocked::assert_typed::<MountRankArgs, Plan>(&super::FIXTURES, "storage.mount.rank");
        crate::mocked::assert_typed::<MountSourceArgs, SourceProbe>(
            &super::FIXTURES,
            "storage.mount.probe",
        );
        crate::mocked::assert_typed::<ScopeArgs, ReplicationList>(
            &super::FIXTURES,
            "storage.replication.summary",
        );
        crate::mocked::assert_typed::<ReplicationEditorArgs, ReplicationEditor>(
            &super::FIXTURES,
            "storage.replication.editor",
        );
        crate::mocked::assert_typed::<ReplicationPlanArgs, Plan>(
            &super::FIXTURES,
            "storage.replication.plan",
        );
    }
}
