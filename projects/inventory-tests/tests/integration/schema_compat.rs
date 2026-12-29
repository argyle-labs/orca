use anyhow::Context as _;
use std::path::{Path, PathBuf};

const PRE_SPLIT_SCHEMA: &str = include_str!("../fixtures/pre_split_schema.sql");

fn raw_fingerprint(path: &Path) -> anyhow::Result<db::admin::SchemaFingerprint> {
    let file = rusqlite::Connection::open(path)?;
    let objects = file
        .prepare(
            "SELECT type, name, COALESCE(sql, '') FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )?
        .query_map([], |r| {
            Ok(db::admin::SchemaObject {
                kind: r.get(0)?,
                name: r.get(1)?,
                sql: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let applied = file
        .prepare("SELECT version FROM schema_migrations ORDER BY version")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(db::admin::SchemaFingerprint { objects, applied })
}

fn load_pre_split(path: &Path) -> anyhow::Result<()> {
    rusqlite::Connection::open(path)?
        .execute_batch(PRE_SPLIT_SCHEMA)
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
        opened, before,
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
        raw_fingerprint(&restarted_fresh(dir.path())?)?,
        raw_fingerprint(&old)?,
        "a fresh database diverges from the pre-split schema"
    );
    Ok(())
}
