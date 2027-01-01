#[cfg(test)]
mod openapi_emit_tests {
    use std::collections::BTreeSet;

    use utils::json::OpenApiDoc;

    const COMMITTED: &str = include_str!("../../../../openapi.json");
    const ENDPOINT_TABLE: &str = include_str!("../../../../docs/dev/api-cutover-gaps/README.md");
    const REGENERATE: &str = "orca openapi emit > openapi.json";
    const METHODS: &[&str] = &["get", "post", "put", "patch", "delete"];
    const NON_RESOURCE_ROUTES: &[&str] = &[
        "/api/health",
        "/api/hooks/config-source",
        "/api/mcp",
        "/api/mcp/catalog",
        "/docs",
        "/docs.json",
        "/docs/auth.js",
    ];

    fn emitted() -> String {
        let home = tempfile::tempdir().expect("sandbox home");
        let out = utils::command::new(
            contract::bin_exe!(nextest_bin_exe_orca, "orca").expect("test environment"),
        )
        .args(["openapi", "emit"])
        .env("HOME", home.path())
        .env("ORCA_HOME", home.path().join(".orca"))
        .env_remove("ORCA_DB_PATH")
        .output()
        .expect("run orca openapi emit");
        assert!(
            out.status.success(),
            "emit failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf8 spec")
    }

    fn committed() -> OpenApiDoc {
        serde_json::from_str(COMMITTED).expect("openapi.json parses")
    }

    #[test]
    fn the_committed_root_spec_matches_emit() {
        assert!(
            emitted() == COMMITTED,
            "openapi.json is stale: run `{REGENERATE}` and commit the result"
        );
    }

    #[test]
    fn the_committed_spec_carries_the_api_version() {
        assert_eq!(committed()["info"]["version"], contract::API_VERSION);
    }

    #[test]
    fn the_committed_spec_holds_only_resources_and_allowlisted_routes() {
        println!("non-resource allowlist: {NON_RESOURCE_ROUTES:#?}");
        let spec = committed();
        let outside: BTreeSet<&str> = spec["paths"]
            .as_object()
            .expect("paths")
            .keys()
            .map(String::as_str)
            .filter(|path| !path.starts_with("/v1/"))
            .collect();
        let allowed: BTreeSet<&str> = NON_RESOURCE_ROUTES.iter().copied().collect();
        assert_eq!(
            outside, allowed,
            "every non-/v1 path must be in NON_RESOURCE_ROUTES; run `{REGENERATE}` after removing one"
        );
    }

    fn table_rows() -> Vec<(String, &'static str)> {
        ENDPOINT_TABLE
            .lines()
            .filter_map(|line| {
                let mut cells = line.split('|').map(str::trim).skip(1);
                let endpoint = cells.next()?.strip_prefix('`')?.strip_suffix('`')?;
                let status = cells.next()?;
                let (method, path) = endpoint.split_once(' ')?;
                let path = path.split_once('?').map_or(path, |(bare, _)| bare);
                Some((format!("{} {path}", method.to_lowercase()), status))
            })
            .collect()
    }

    fn spec_endpoints() -> BTreeSet<String> {
        let spec = committed();
        spec["paths"]
            .as_object()
            .expect("paths")
            .iter()
            .filter(|(path, _)| path.starts_with("/v1/"))
            .flat_map(|(path, item)| {
                METHODS
                    .iter()
                    .filter(|method| item.get(**method).is_some())
                    .map(move |method| format!("{method} {path}"))
            })
            .collect()
    }

    #[test]
    fn the_endpoint_table_matches_the_committed_spec() {
        let rows = table_rows();
        let spec = spec_endpoints();
        let built_but_absent: Vec<&String> = rows
            .iter()
            .filter(|(endpoint, status)| *status == "built" && !spec.contains(endpoint))
            .map(|(endpoint, _)| endpoint)
            .collect();
        let listed: BTreeSet<&String> = rows.iter().map(|(endpoint, _)| endpoint).collect();
        let unlisted: Vec<&String> = spec.iter().filter(|e| !listed.contains(e)).collect();
        assert!(
            built_but_absent.is_empty() && unlisted.is_empty(),
            "docs/dev/api-cutover-gaps/README.md drifted from openapi.json\nbuilt but absent: {built_but_absent:?}\nmissing rows: {unlisted:?}"
        );
    }
}
