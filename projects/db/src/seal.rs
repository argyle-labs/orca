use anyhow::Result;
use rusqlite::Connection;
use utils::json::ReplicaJson;

pub fn seal_message(
    table: &str,
    fields: &[(&str, ReplicaJson)],
    sealed_by: &str,
    sealed_at: &str,
) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(table, fields, sealed_by, sealed_at))?)
}

#[must_use]
pub fn seal_holds(conn: &Connection, sealed_by: &str, message: &[u8], seal: &str) -> bool {
    crate::mesh::row_seal::holds(conn, sealed_by, message, seal)
}
