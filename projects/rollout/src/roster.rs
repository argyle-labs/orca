use system::system_id::SystemId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    pub id: SystemId,
    pub host: String,
}

#[must_use]
pub fn fleet_roster() -> Vec<RosterEntry> {
    mesh::fleet_targets::fleet_targets()
        .map(|targets| {
            targets
                .into_iter()
                .filter_map(|t| {
                    Some(RosterEntry {
                        id: t.peer_id.parse().ok()?,
                        host: t.host,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}
