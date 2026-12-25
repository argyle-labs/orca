use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

const KEYS_SQL: &str = "CREATE TABLE IF NOT EXISTS view_keys (
    natural_key TEXT PRIMARY KEY,
    id TEXT NOT NULL UNIQUE
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: "view_keys", sql: KEYS_SQL }
}

fn cache() -> &'static Mutex<HashMap<String, Uuid>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Uuid>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn persisted(key: &str) -> anyhow::Result<Uuid> {
    let fresh = Uuid::now_v7().to_string();
    let stored: String = db::pool::Db::process().write(|conn| {
        conn.execute(
            "INSERT OR IGNORE INTO view_keys (natural_key, id) VALUES (?1, ?2)",
            params![key, fresh],
        )?;
        let id: Option<String> = conn
            .query_row(
                "SELECT id FROM view_keys WHERE natural_key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        id.ok_or_else(|| anyhow::anyhow!("view key {key} was not stored"))
    })?;
    Ok(Uuid::parse_str(&stored)?)
}

#[must_use]
pub(crate) fn id_for(key: &str) -> Uuid {
    if let Ok(id) = Uuid::parse_str(key)
        && id.get_version_num() == 7
    {
        return id;
    }
    let cached = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(key)
        .copied();
    if let Some(id) = cached {
        return id;
    }
    match persisted(key) {
        Ok(id) => {
            cache()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(key.to_owned(), id);
            id
        }
        Err(e) => {
            tracing::warn!(key, error = %e, "view key could not be persisted; this id is good for this answer only");
            Uuid::now_v7()
        }
    }
}
