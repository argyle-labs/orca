use plugin_toolkit::endpoint_resource;
use plugin_toolkit::storage::{ReplicationMember, ReplicationMode, StorageError};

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
    pub mode: Option<String>,
    pub source: Option<String>,
    pub members: Option<String>,
}

impl EndpointRow {
    pub fn replication_mode(&self) -> Result<ReplicationMode, StorageError> {
        ReplicationMode::from_row(
            self.mode.as_deref().unwrap_or_default(),
            self.source.as_deref(),
        )
    }

    #[must_use]
    pub fn replication_members(&self) -> Vec<ReplicationMember> {
        let endpoints: Vec<&str> = self
            .members
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .collect();
        if endpoints.is_empty() {
            return self
                .routes
                .iter()
                .map(|r| ReplicationMember {
                    endpoint: None,
                    route: Some(r.value.clone()),
                })
                .collect();
        }
        endpoints
            .into_iter()
            .map(|e| ReplicationMember {
                endpoint: Some(e.to_owned()),
                route: None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::route::{Route, Routes};

    fn row(members: Option<&str>) -> EndpointRow {
        EndpointRow {
            id: "rep-1".into(),
            name: "willow-maple-backups".into(),
            provider: "syncthing".into(),
            folder: "backups".into(),
            mode: None,
            source: None,
            members: members.map(str::to_owned),
            routes: Routes::from(vec![Route::new("lan_v4", "tcp", "10.0.0.10", None)]),
            enabled: true,
        }
    }

    #[test]
    fn members_are_endpoint_names_not_route_addresses() {
        let members = row(Some("willow, maple")).replication_members();
        assert_eq!(
            members,
            vec![
                ReplicationMember {
                    endpoint: Some("willow".into()),
                    route: None
                },
                ReplicationMember {
                    endpoint: Some("maple".into()),
                    route: None
                },
            ]
        );
    }

    #[test]
    fn without_members_the_routes_are_sent_as_routes() {
        let members = row(None).replication_members();
        assert_eq!(
            members,
            vec![ReplicationMember {
                endpoint: None,
                route: Some("10.0.0.10".into())
            }]
        );
    }

    #[test]
    fn empty_mode_is_bidirectional() {
        assert_eq!(
            row(None).replication_mode().unwrap(),
            ReplicationMode::Bidirectional
        );
    }
}
