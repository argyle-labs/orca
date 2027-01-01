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
