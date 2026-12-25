use uuid::Uuid;

use crate::model::{ActionValues, DraftKind, ReplicationSpec, RouteInput};

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq)]
pub struct ActionPlanArgs {
    #[arg(long = "action-id")]
    #[orca(description = "The action the view offered.")]
    pub action_id: Uuid,
    #[arg(long = "values", value_parser = crate::cli::json::<ActionValues>)]
    #[orca(description = "The values entered so far, by field id.")]
    pub values: ActionValues,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftOpenArgs {
    #[arg(long = "draft", value_parser = crate::cli::json::<DraftKind>)]
    #[orca(description = "The editor to open: `service` or `deploy`.")]
    pub draft: DraftKind,
    #[arg(long = "subject-id")]
    #[orca(description = "The object it is about.")]
    pub subject_id: Option<Uuid>,
    #[arg(long = "step")]
    #[orca(description = "The step to show.")]
    pub step: Option<String>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq)]
pub struct DraftValuesArgs {
    #[arg(long = "draft-id")]
    #[orca(description = "The draft the editor answered with.")]
    pub draft_id: Uuid,
    #[arg(long = "values", value_parser = crate::cli::json::<ActionValues>)]
    #[orca(description = "The values entered so far, by field id.")]
    pub values: ActionValues,
    #[arg(long = "step")]
    #[orca(description = "The step to show.")]
    pub step: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoViewArgs {}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityArgs {
    #[arg(long = "entity-id")]
    #[orca(description = "The entity whose routes to show.")]
    pub entity_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterArgs {
    #[arg(long = "filter-id")]
    #[orca(description = "The node to show the subtree of, or none for everything.")]
    pub filter_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogArgs {
    #[arg(long = "subject-id")]
    #[orca(description = "The object it is about.")]
    pub subject_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationIdArgs {
    #[arg(long = "migration-id")]
    #[orca(description = "The migration.")]
    pub migration_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationPlanArgs {
    #[arg(long = "option-id")]
    #[orca(description = "The migration option.")]
    pub option_id: Uuid,
    #[arg(long = "to-id")]
    #[orca(description = "The provider to migrate to.")]
    pub to_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountIdArgs {
    #[arg(long = "mount-id")]
    #[orca(description = "The mount.")]
    pub mount_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRankArgs {
    #[arg(long = "mount-id")]
    #[orca(description = "The mount.")]
    pub mount_id: Uuid,
    #[arg(long = "order", value_delimiter = ',')]
    #[orca(description = "Every source of the share, in the new order.")]
    pub order: Vec<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountSourceArgs {
    #[arg(long = "mount-id")]
    #[orca(description = "The mount.")]
    pub mount_id: Uuid,
    #[arg(long = "source-id")]
    #[orca(description = "The source.")]
    pub source_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavSearchArgs {
    #[arg(long = "query")]
    #[orca(description = "What the operator typed.")]
    pub query: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeArgs {
    #[arg(long = "node-id")]
    #[orca(description = "The topology node.")]
    pub node_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginIdArgs {
    #[arg(long = "plugin-id")]
    #[orca(description = "The plugin.")]
    pub plugin_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplicationEditorArgs {
    #[arg(long = "pair-id")]
    #[orca(description = "The replication pair, or none to add one.")]
    pub pair_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq)]
pub struct ReplicationPlanArgs {
    #[arg(long = "spec", value_parser = crate::cli::json::<ReplicationSpec>)]
    #[orca(description = "The edited spec.")]
    pub spec: ReplicationSpec,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveArgs {
    #[arg(long = "name")]
    #[orca(description = "The name to resolve.")]
    pub name: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlanArgs {
    #[arg(long = "entity-id")]
    #[orca(description = "The entity whose routes to show.")]
    pub entity_id: Uuid,
    #[arg(long = "routes", value_parser = crate::cli::json::<Vec<RouteInput>>)]
    #[orca(description = "Every route of the entity.")]
    pub routes: Vec<RouteInput>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouterArgs {
    #[arg(long = "router-id")]
    #[orca(description = "The router, or none for the first.")]
    pub router_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopeArgs {
    #[arg(long = "scope-id")]
    #[orca(description = "The system to scope to, or none for the fleet.")]
    pub scope_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceIdArgs {
    #[arg(long = "service-id")]
    #[orca(description = "The service.")]
    pub service_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemArgs {
    #[arg(long = "scope-id")]
    #[orca(description = "The system to scope to, or none for the fleet.")]
    pub scope_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkloadIdArgs {
    #[arg(long = "workload-id")]
    #[orca(description = "The workload.")]
    pub workload_id: Uuid,
}
