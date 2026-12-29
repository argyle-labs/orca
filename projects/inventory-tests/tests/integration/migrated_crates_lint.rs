use crate::doc_paths::repo_root;
use anyhow::Context as _;

const MIGRATED_CRATES: &[&str] = &["projects/mesh-roster"];

const CONNECTION_RULES: [&str; 5] = [
    "\"rusqlite::Connection\"",
    "\"rusqlite::Transaction\"",
    "\"db::pool::with_pooled_or_open\"",
    "\"db::Db::read\"",
    "\"db::Db::tx\"",
];

#[test]
fn every_migrated_crate_forbids_connections_in_its_clippy_config() -> anyhow::Result<()> {
    let root = repo_root().context("repo root")?;
    for krate in MIGRATED_CRATES {
        let clippy = std::fs::read_to_string(root.join(krate).join("clippy.toml"))
            .with_context(|| format!("{krate}/clippy.toml"))?;
        let missing: Vec<&str> = CONNECTION_RULES
            .iter()
            .copied()
            .filter(|rule| !clippy.contains(rule))
            .collect();
        assert!(missing.is_empty(), "{krate}/clippy.toml lacks {missing:?}");
        let manifest = std::fs::read_to_string(root.join(krate).join("Cargo.toml"))?;
        assert!(
            !manifest.contains("rusqlite"),
            "{krate} depends on rusqlite directly"
        );
    }
    Ok(())
}
