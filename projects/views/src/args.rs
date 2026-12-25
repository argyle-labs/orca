use uuid::Uuid;

use crate::mocked::Matches;
use crate::model::{ActionValues, DraftKind, ReplicationSpec, RouteInput};

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq)]
pub struct ActionPlanArgs {
    #[arg(long = "action-id")]
    #[orca(description = "actionId")]
    pub action_id: String,
    #[arg(long = "values", value_parser = crate::mocked::json::<ActionValues>)]
    #[orca(description = "values")]
    pub values: ActionValues,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftOpenArgs {
    #[arg(long = "draft", value_parser = crate::mocked::json::<DraftKind>)]
    #[orca(description = "draft")]
    pub draft: DraftKind,
    #[arg(long = "subject-id")]
    #[orca(description = "subjectId")]
    pub subject_id: Option<Uuid>,
    #[arg(long = "step")]
    #[orca(description = "step")]
    pub step: Option<String>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq)]
pub struct DraftValuesArgs {
    #[arg(long = "draft-id")]
    #[orca(description = "draftId")]
    pub draft_id: Uuid,
    #[arg(long = "values", value_parser = crate::mocked::json::<ActionValues>)]
    #[orca(description = "values")]
    pub values: ActionValues,
    #[arg(long = "step")]
    #[orca(description = "step")]
    pub step: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmptyArgs {}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityArgs {
    #[arg(long = "entity-id")]
    #[orca(description = "entityId")]
    pub entity_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterArgs {
    #[arg(long = "filter-id")]
    #[orca(description = "filterId")]
    pub filter_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogArgs {
    #[arg(long = "subject-id")]
    #[orca(description = "subjectId")]
    pub subject_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationIdArgs {
    #[arg(long = "migration-id")]
    #[orca(description = "migrationId")]
    pub migration_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationPlanArgs {
    #[arg(long = "option-id")]
    #[orca(description = "optionId")]
    pub option_id: Uuid,
    #[arg(long = "to-id")]
    #[orca(description = "toId")]
    pub to_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountIdArgs {
    #[arg(long = "mount-id")]
    #[orca(description = "mountId")]
    pub mount_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountRankArgs {
    #[arg(long = "mount-id")]
    #[orca(description = "mountId")]
    pub mount_id: Uuid,
    #[arg(long = "order", value_delimiter = ',')]
    #[orca(description = "order")]
    pub order: Vec<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountSourceArgs {
    #[arg(long = "mount-id")]
    #[orca(description = "mountId")]
    pub mount_id: Uuid,
    #[arg(long = "source-id")]
    #[orca(description = "sourceId")]
    pub source_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavSearchArgs {
    #[arg(long = "query")]
    #[orca(description = "query")]
    pub query: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeArgs {
    #[arg(long = "node-id")]
    #[orca(description = "nodeId")]
    pub node_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanApplyArgs {
    #[arg(long = "plan-id")]
    #[orca(description = "planId")]
    pub plan_id: Uuid,
    #[arg(long = "confirmation")]
    #[orca(description = "confirmation")]
    pub confirmation: Option<String>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginIdArgs {
    #[arg(long = "plugin-id")]
    #[orca(description = "pluginId")]
    pub plugin_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplicationEditorArgs {
    #[arg(long = "pair-id")]
    #[orca(description = "pairId")]
    pub pair_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq)]
pub struct ReplicationPlanArgs {
    #[arg(long = "spec", value_parser = crate::mocked::json::<ReplicationSpec>)]
    #[orca(description = "spec")]
    pub spec: ReplicationSpec,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveArgs {
    #[arg(long = "name")]
    #[orca(description = "name")]
    pub name: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePlanArgs {
    #[arg(long = "entity-id")]
    #[orca(description = "entityId")]
    pub entity_id: Uuid,
    #[arg(long = "routes", value_parser = crate::mocked::json::<Vec<RouteInput>>)]
    #[orca(description = "routes")]
    pub routes: Vec<RouteInput>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouterArgs {
    #[arg(long = "router-id")]
    #[orca(description = "routerId")]
    pub router_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScopeArgs {
    #[arg(long = "scope-id")]
    #[orca(description = "scopeId")]
    pub scope_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceIdArgs {
    #[arg(long = "service-id")]
    #[orca(description = "serviceId")]
    pub service_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemArgs {
    #[arg(long = "scope-id")]
    #[orca(description = "scopeId")]
    pub scope_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkloadIdArgs {
    #[arg(long = "workload-id")]
    #[orca(description = "workloadId")]
    pub workload_id: Uuid,
}

impl Matches for ActionPlanArgs {}
impl Matches for DraftOpenArgs {}
impl Matches for EmptyArgs {}
impl Matches for EntityArgs {}
impl Matches for FilterArgs {}
impl Matches for LogArgs {}
impl Matches for MigrationIdArgs {}
impl Matches for MigrationPlanArgs {}
impl Matches for MountIdArgs {}
impl Matches for MountRankArgs {}
impl Matches for MountSourceArgs {}
impl Matches for NavSearchArgs {}
impl Matches for NodeArgs {}
impl Matches for PlanApplyArgs {}
impl Matches for PluginIdArgs {}
impl Matches for ReplicationEditorArgs {}
impl Matches for ReplicationPlanArgs {}
impl Matches for ResolveArgs {}
impl Matches for RoutePlanArgs {}
impl Matches for RouterArgs {}
impl Matches for ScopeArgs {}
impl Matches for ServiceIdArgs {}
impl Matches for SystemArgs {}
impl Matches for WorkloadIdArgs {}
