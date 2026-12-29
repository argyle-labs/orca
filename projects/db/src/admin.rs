use crate::{Db, DbError, Exec, FromRow, MigrateDirection, SqlRow, Tx, sql};
use anyhow::Result;
use std::path::Path;

pub fn migrate(direction: MigrateDirection, steps: usize) -> Result<i64> {
    Db::process()
        .blocking()?
        .with_conn(|conn| crate::migrate(conn, direction, steps))
}

pub fn schema_version() -> Result<i64> {
    Db::process().blocking()?.with_conn(crate::schema_version)
}

pub fn apply_fragments() -> Result<()> {
    Db::process()
        .blocking()?
        .with_conn(crate::schema_fragments::apply_fragments)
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
pub struct SchemaItem {
    pub kind: String,
    pub name: String,
    pub sql: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaFingerprint {
    pub objects: Vec<SchemaItem>,
    pub applied: Vec<i64>,
}

impl FromRow for SchemaItem {
    fn from_row(row: &SqlRow<'_>) -> Result<Self, DbError> {
        Ok(Self {
            kind: row.get(0)?,
            name: row.get(1)?,
            sql: row.get(2)?,
        })
    }
}

fn fingerprint(ex: &impl Exec) -> Result<SchemaFingerprint, DbError> {
    let objects = ex.query(
        sql!(
            "SELECT type, name, COALESCE(sql, '') FROM sqlite_master "
            "WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name"
        ),
        &[],
    )?;
    let applied = ex
        .query::<(i64,)>(
            sql!("SELECT version FROM schema_migrations ORDER BY version"),
            &[],
        )?
        .into_iter()
        .map(|(v,)| v)
        .collect();
    Ok(SchemaFingerprint { objects, applied })
}

pub fn schema_fingerprint() -> Result<SchemaFingerprint> {
    Ok(Db::process().blocking()?.read_tx(|tx| fingerprint(tx))?)
}

pub fn file_schema_fingerprint(path: &Path) -> Result<SchemaFingerprint> {
    let file =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(fingerprint(&Tx::over(&file))?)
}
