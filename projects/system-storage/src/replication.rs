use plugin_toolkit::endpoint_resource;

#[endpoint_resource(
    plugin = "storage.replication",
    table = "replications",
    lww = "updated_at",
    skip = "detail"
)]
pub struct Replication {
    pub id: String,
    pub provider: String,
    pub folder: String,
}
