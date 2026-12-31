use system::system_id::SystemId;
use system::system_info_types::SystemInfoReport;

#[orca::object(aliases = snake)]
pub struct TelemetrySnapshotRow {
    #[orca(description = "The id of the system that recorded this snapshot.")]
    pub system_id: String,
    pub snapshot_at_unix: i64,
    pub received_at_unix: i64,
    #[orca(
        description = "Always `\"local\"`: every row is read from the recording system's storage."
    )]
    pub source: String,
    #[orca(
        optional,
        description = "Decoded snapshot. Absent if the stored payload couldn't be parsed (typically: a schema mismatch after an upgrade)."
    )]
    pub system: Option<SystemInfoReport>,
}

#[orca::object(verbatim, no_clone)]
#[orca(transparent)]
pub struct TelemetrySnapshots(pub Vec<TelemetrySnapshotRow>);

fn refuse_peer_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    match <Option<serde::de::IgnoredAny> as serde::Deserialize>::deserialize(d)? {
        None => Ok(None),
        Some(_) => Err(serde::de::Error::custom(
            "`peerId` is not an argument of system.telemetry.list: it reads the telemetry of \
             the system named by `id`; pass that system's id as `id`",
        )),
    }
}
