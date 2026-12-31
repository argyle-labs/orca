use anyhow::Result;
use rusqlite::params;
use utils::id::Id;

use crate::pool::Db;

const KEPT_FOR_MS: i64 = 30 * 24 * 60 * 60 * 1000;

const TOKENS_SQL: &str = "CREATE TABLE IF NOT EXISTS applied_tokens (
    kind TEXT NOT NULL,
    token TEXT NOT NULL,
    applied_at INTEGER NOT NULL,
    PRIMARY KEY (kind, token)
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: "applied_tokens", sql: TOKENS_SQL }
}

pub fn claim(kind: &str, token: &Id) -> Result<bool> {
    let now = utils::time::now_millis_since_epoch();
    Db::process().write(|conn| {
        conn.execute(
            "DELETE FROM applied_tokens WHERE applied_at < ?1",
            params![now - KEPT_FOR_MS],
        )?;
        let inserted = conn.execute(
            "INSERT INTO applied_tokens (kind, token, applied_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(kind, token) DO NOTHING",
            params![kind, token.as_str(), now],
        )?;
        Ok(inserted > 0)
    })
}
