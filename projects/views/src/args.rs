use uuid::Uuid;

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionPlanArgs {
    #[arg(long = "offer-id")]
    #[orca(description = "The fix a view offered you, from its `opens.offer`.")]
    pub offer_id: Uuid,
}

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
    #[orca(description = "The system to show the subtree of, or none for everything.")]
    pub filter_id: Option<Uuid>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogArgs {
    #[arg(long = "subject-id")]
    #[orca(description = "The system whose log to show.")]
    pub subject_id: Uuid,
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
pub struct NavSearchArgs {
    #[arg(long = "query")]
    #[orca(description = "What the person typed.")]
    pub query: String,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeArgs {
    #[arg(long = "node-id")]
    #[orca(description = "The system or workload in the topology.")]
    pub node_id: Uuid,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginNameArgs {
    #[arg(long = "name")]
    #[orca(description = "The plugin's name, as plugin.overview lists it.")]
    pub name: String,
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
pub struct WorkloadIdArgs {
    #[arg(long = "workload-id")]
    #[orca(description = "The workload.")]
    pub workload_id: Uuid,
}
