use anyhow::Context as _;
use std::path::{Path, PathBuf};

const PRE_SPLIT_SCHEMA_FROM_ORIGIN_MAIN_DDA973854: &str =
    include_str!("../fixtures/pre_split_schema_origin_main_dda973854.sql");

const ADDED_SINCE_FIXTURE: [i64; 1] = [20_261_229_000_000];
const INDEXES_SINCE_FIXTURE: [&str; 2] =
    ["idx_mesh_peers_bound_envelopes", "idx_mesh_peers_last_seen"];

fn raw_fingerprint(path: &Path) -> anyhow::Result<db::admin::SchemaFingerprint> {
    db::admin::file_schema_fingerprint(path)
}

fn without_changes_since_fixture(
    mut fingerprint: db::admin::SchemaFingerprint,
) -> db::admin::SchemaFingerprint {
    fingerprint
        .objects
        .retain(|item| !INDEXES_SINCE_FIXTURE.contains(&item.name.as_str()));
    fingerprint
        .applied
        .retain(|v| !ADDED_SINCE_FIXTURE.contains(v));
    fingerprint
}

fn load_pre_split(path: &Path) -> anyhow::Result<()> {
    rusqlite::Connection::open(path)?
        .execute_batch(PRE_SPLIT_SCHEMA_FROM_ORIGIN_MAIN_DDA973854)
        .context("load the pre-split schema fixture")
}

fn restarted_fresh(dir: &Path) -> anyhow::Result<PathBuf> {
    let first = dir.join("fresh.sqlite");
    let restarted = dir.join("restarted.sqlite");
    db::with_thread_db_path(&first, || {
        db::admin::schema_fingerprint()?;
        db::admin::snapshot(&restarted)
    })?;
    db::with_thread_db_path(&restarted, db::admin::schema_fingerprint)?;
    Ok(restarted)
}

#[test]
fn a_pre_split_database_opens_with_no_schema_change() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let old = dir.path().join("pre_split.sqlite");
    load_pre_split(&old)?;
    let before = raw_fingerprint(&old)?;
    let opened = db::with_thread_db_path(&old, db::admin::schema_fingerprint)?;
    assert_eq!(
        without_changes_since_fixture(opened),
        before,
        "opening a pre-split database changed its schema"
    );
    Ok(())
}

#[test]
fn a_restarted_fresh_database_matches_the_pre_split_schema() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let old = dir.path().join("pre_split.sqlite");
    load_pre_split(&old)?;
    assert_eq!(
        without_changes_since_fixture(raw_fingerprint(&restarted_fresh(dir.path())?)?),
        raw_fingerprint(&old)?,
        "a fresh database diverges from the pre-split schema"
    );
    Ok(())
}
