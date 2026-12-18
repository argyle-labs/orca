use anyhow::Result;
use rusqlite::Connection;

pub fn current(conn: &Connection) -> Result<i64> {
    let generation = conn.query_row(
        "SELECT generation FROM credential_generation WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    Ok(generation)
}
