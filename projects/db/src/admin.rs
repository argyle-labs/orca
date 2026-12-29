use crate::{MigrateDirection, pool};
use anyhow::Result;
use std::path::Path;

fn lease() -> Result<pool::PooledConnection> {
    pool::checkout(&crate::default_target(utils::env::var("ORCA_DB_PATH"))?)
}

pub fn migrate(direction: MigrateDirection, steps: usize) -> Result<i64> {
    crate::migrate(&*lease()?, direction, steps)
}

pub fn schema_version() -> Result<i64> {
    crate::schema_version(&*lease()?)
}

pub fn apply_fragments() -> Result<()> {
    crate::schema_fragments::apply_fragments(&*lease()?)
}

pub fn snapshot(dest: &Path) -> Result<()> {
    crate::snapshot::snapshot_live(dest)
}

pub fn restore(from: &Path) -> Result<()> {
    crate::snapshot::restore_live(from)
}

pub fn ensure_rollback_journal() -> Result<()> {
    crate::ensure_rollback_journal()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaObject {
    pub kind: String,
    pub name: String,
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaFingerprint {
    pub objects: Vec<SchemaObject>,
    pub applied: Vec<i64>,
}

pub fn schema_fingerprint() -> Result<SchemaFingerprint> {
    let conn = lease()?;
    let objects = conn
        .prepare(
            "SELECT type, name, COALESCE(sql, '') FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )?
        .query_map([], |r| {
            Ok(SchemaObject {
                kind: r.get(0)?,
                name: r.get(1)?,
                sql: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let applied = conn
        .prepare("SELECT version FROM schema_migrations ORDER BY version")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    drop(conn);
    Ok(SchemaFingerprint { objects, applied })
}
