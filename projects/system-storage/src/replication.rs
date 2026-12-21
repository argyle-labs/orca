use plugin_toolkit::endpoint_resource;

/// A replication relationship, defined once and replicated mesh-wide. `name` (the
/// endpoint PK) is the fleet-unique role label — `media-replica` /
/// `backups-replica`. Member hosts are the built-in `routes`.
// `detail` is hand-written as `storage.replication.detail` (see `storage_tools.rs`):
// besides the config row it resolves the relationship's observed
// `ReplicationStatus` on read (host-local, on-demand), the read side of the
// config/health split. Skipping the macro `detail` keeps the tool name unique.
#[endpoint_resource(
    plugin = "storage.replication",
    table = "replications",
    lww = "updated_at",
    skip = "detail"
)]
pub struct Replication {
    /// Canonical uuidv7 identity ([[pure-uuidv7-ids-not-composite]]). A share
    /// references its replication relationship by this id; `name` is a
    /// descriptive, fleet-unique role label, not the identity.
    pub id: String,
    /// Backend that owns provisioning + status: `syncthing`. Descriptive —
    /// selects which plugin links the folder and reports sync health. Opaque to
    /// core.
    pub provider: String,
    /// The provider's folder identifier/label the members keep in sync (e.g. a
    /// Syncthing folder id). Opaque to core.
    pub folder: String,
}
