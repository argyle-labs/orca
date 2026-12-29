use crate::doc_paths::{repo_root, source_files};
use anyhow::Context as _;

const MIGRATED: &[&str] = &["projects/mesh/src/roster.rs"];

const CONNECTION_TOKENS: [&str; 7] = [
    concat!("rusq", "lite"),
    concat!("Conn", "ection"),
    concat!("open_", "default"),
    concat!("open_", "unencrypted"),
    concat!("db::", "pool"),
    concat!("with_pooled_", "or_open"),
    concat!("with_read_pooled_", "or_open"),
];

fn connection_tokens_in(text: &str) -> Vec<&'static str> {
    CONNECTION_TOKENS
        .iter()
        .copied()
        .filter(|token| text.contains(token))
        .collect()
}

#[test]
fn the_detector_flags_every_connection_token() {
    for token in CONNECTION_TOKENS {
        assert_eq!(connection_tokens_in(&format!("let c = {token};")), [token]);
    }
    assert!(connection_tokens_in("db.blocking()?.query_one(sql!(\"SELECT 1\"), &[])").is_empty());
}

#[test]
fn every_migrated_path_exists() -> anyhow::Result<()> {
    let root = repo_root().context("repo root")?;
    let missing: Vec<&str> = MIGRATED
        .iter()
        .copied()
        .filter(|path| !root.join(path).exists())
        .collect();
    assert!(
        missing.is_empty(),
        "MIGRATED names paths that do not exist: {missing:?}"
    );
    Ok(())
}

#[test]
fn migrated_domains_never_touch_a_connection() -> anyhow::Result<()> {
    let root = repo_root().context("repo root")?;
    let mut offenders = Vec::new();
    for source in source_files(&root).into_iter().filter(|p| {
        p.extension().is_some_and(|ext| ext == "rs")
            && MIGRATED
                .iter()
                .any(|migrated| p.starts_with(root.join(migrated)))
    }) {
        let tokens = connection_tokens_in(&std::fs::read_to_string(&source)?);
        if !tokens.is_empty() {
            offenders.push(format!("{}: {tokens:?}", source.display()));
        }
    }
    assert!(
        offenders.is_empty(),
        "migrated domains reach for a connection; use db::Db, db::Exec and entities: {offenders:?}"
    );
    Ok(())
}
