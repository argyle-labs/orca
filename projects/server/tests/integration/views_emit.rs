#[cfg(test)]
mod views_emit_tests {
    const COMMITTED_VIEWS: &str = include_str!("../../../../views.json");
    const COMMITTED_SCHEMA: &str = include_str!("../../../../docs/views.schema.json");

    fn emitted(action: &str) -> String {
        let home = tempfile::tempdir().expect("sandbox home");
        let out = utils::command::new(
            contract::bin_exe!(nextest_bin_exe_orca, "orca").expect("test environment"),
        )
        .args(["views", action])
        .env("HOME", home.path())
        .env("ORCA_HOME", home.path().join(".orca"))
        .env_remove("ORCA_DB_PATH")
        .output()
        .expect("run orca views");
        assert!(
            out.status.success(),
            "views {action} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf8 views")
    }

    #[test]
    fn the_committed_views_match_emit() {
        assert!(
            emitted("emit") == COMMITTED_VIEWS,
            "views.json is stale: run `orca views emit > views.json` and commit the result"
        );
    }

    #[test]
    fn the_committed_views_schema_matches_emit() {
        assert!(
            emitted("schema") == COMMITTED_SCHEMA,
            "docs/views.schema.json is stale: run `orca views schema > docs/views.schema.json` and commit the result"
        );
    }
}
