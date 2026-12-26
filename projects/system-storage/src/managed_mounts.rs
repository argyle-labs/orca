use plugin_toolkit::endpoint_resource;

#[endpoint_resource(
    plugin = "storage_mount",
    table = "managed_mounts",
    skip = "list,detail,create,update,delete"
)]
pub struct ManagedMount {
    pub name: String,
    pub backend: String,
    pub kind: String,
    pub source: String,
    pub failover_sources: Option<String>,
    pub target: String,
    pub fstype: String,
    pub options: Option<String>,
    #[secret]
    pub credential: Option<String>,
    pub remount_policy: Option<String>,
    pub enabled: bool,
}

pub fn ordered_sources(source: &str, failover_sources: Option<&str>) -> Vec<String> {
    let mut sources = vec![source.to_owned()];
    if let Some(raw) = failover_sources {
        sources.extend(
            raw.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned),
        );
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::ordered_sources;

    #[test]
    fn single_source_when_no_failovers() {
        assert_eq!(
            ordered_sources("primary:/srv/pool/data", None),
            ["primary:/srv/pool/data"]
        );
    }

    #[test]
    fn primary_first_then_trimmed_nonempty_lines() {
        let failovers = "  secondary:/srv/pool/data \n\n tertiary:/srv/pool/data\n";
        assert_eq!(
            ordered_sources("primary:/srv/pool/data", Some(failovers)),
            [
                "primary:/srv/pool/data",
                "secondary:/srv/pool/data",
                "tertiary:/srv/pool/data",
            ]
        );
    }

    #[test]
    fn blank_failovers_is_single_source() {
        assert_eq!(ordered_sources("a", Some("   \n  \n")), ["a"]);
    }

    #[test]
    fn endpoint_db_list_works_in_core_without_host_channel() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mounts.db");
        db::with_thread_db_path(&path, || {
            let conn = db::open_default().expect("open temp db");
            db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
            drop(conn);

            let rows = super::endpoint_db::list().expect("endpoint_db::list in-core");
            assert!(rows.is_empty(), "a fresh db has no managed mounts");
        });
    }
}
