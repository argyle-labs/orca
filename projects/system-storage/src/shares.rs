use contract::SyncTargetSpec;
use plugin_toolkit::endpoint_resource;

#[endpoint_resource(
    plugin = "storage.share",
    table = "shares",
    lww = "updated_at",
    skip = "list,update"
)]
pub struct Share {
    pub id: String,
    pub backend: String,
    pub fstype: String,
    pub options: String,
    #[secret]
    pub credential: Option<String>,
    pub replication: Option<String>,
    #[column_default = "'[]'"]
    pub sync_targets: String,
    pub fleet_export: bool,
}

#[must_use]
pub fn parse_sync_targets(raw: &str) -> Vec<SyncTargetSpec> {
    serde_json::from_str(raw).unwrap_or_default()
}

#[must_use]
pub fn encode_sync_targets(targets: &[SyncTargetSpec]) -> String {
    serde_json::to_string(targets).unwrap_or_else(|_| "[]".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{SyncTargetSpec, encode_sync_targets, parse_sync_targets};

    #[test]
    fn empty_string_parses_to_empty_list() {
        assert!(parse_sync_targets("").is_empty());
    }

    #[test]
    fn malformed_json_parses_to_empty_list_not_an_error() {
        assert!(parse_sync_targets("not json").is_empty());
    }

    #[test]
    fn round_trips_through_encode_and_parse() {
        let targets = vec![SyncTargetSpec {
            source: "/data/photos".to_owned(),
            target: "nas:/backup/photos".to_owned(),
            method: "syncthing".to_owned(),
        }];
        let encoded = encode_sync_targets(&targets);
        assert_eq!(parse_sync_targets(&encoded), targets);
    }
}
