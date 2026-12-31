use std::collections::HashMap;

use anyhow::Result;
use rusqlite::params;
use utils::id::Id;

use crate::pool::Db;

const IDS_SQL: &str = "CREATE TABLE IF NOT EXISTS provided_ids (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (kind, id),
    UNIQUE (kind, name)
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: "provided_ids", sql: IDS_SQL }
}

pub fn known(kind: &str) -> Result<HashMap<String, Id>> {
    Db::process().read(|conn| {
        let mut stmt = conn.prepare("SELECT name, id FROM provided_ids WHERE kind = ?1")?;
        let rows = stmt
            .query_map([kind], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(name, id)| Ok((name, id.parse()?)))
            .collect()
    })
}

pub fn identified<'a>(
    kind: &str,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Id>> {
    let known_ids = known(kind)?;
    let unseen: Vec<&str> = names
        .into_iter()
        .filter(|name| !known_ids.contains_key(*name))
        .collect();
    if unseen.is_empty() {
        return Ok(known_ids);
    }
    Db::process().write(|conn| {
        for name in &unseen {
            conn.execute(
                "INSERT INTO provided_ids (kind, id, name) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(kind, name) DO NOTHING",
                params![kind, Id::mint().as_str(), name],
            )?;
        }
        Ok(())
    })?;
    known(kind)
}

pub fn name_of(kind: &str, id: &Id) -> Result<Option<String>> {
    Ok(known(kind)?
        .into_iter()
        .find_map(|(name, known)| (known == *id).then_some(name)))
}

pub fn rename(kind: &str, from: &str, to: &str) -> Result<()> {
    Db::process().write(|conn| {
        conn.execute(
            "DELETE FROM provided_ids WHERE kind = ?1 AND name = ?2",
            params![kind, to],
        )?;
        conn.execute(
            "UPDATE provided_ids SET name = ?3 WHERE kind = ?1 AND name = ?2",
            params![kind, from, to],
        )?;
        Ok(())
    })
}

pub fn forget(kind: &str, name: &str) -> Result<()> {
    Db::process().write(|conn| {
        conn.execute(
            "DELETE FROM provided_ids WHERE kind = ?1 AND name = ?2",
            params![kind, name],
        )?;
        Ok(())
    })
}
