use anyhow::Result;
use rusqlite::{Connection, params};

#[orca::object(no_schema, verbatim)]
pub struct HostAddressingRow {
    pub kind: String,
    pub value: String,
    pub source: String,
    pub last_seen_at: i64,
}

impl From<&HostAddressingRow> for Route {
    fn from(r: &HostAddressingRow) -> Self {
        Self::learned(&r.kind, &r.value, &r.source, r.last_seen_at)
    }
}

pub use utils::route::{Route, Routes};

pub const SOURCE_AUTODETECT: &str = "autodetect";

#[must_use]
pub fn autodetected(routes: &Routes) -> Routes {
    routes
        .iter()
        .filter(|r| r.source.as_deref() == Some(SOURCE_AUTODETECT))
        .cloned()
        .collect()
}

use utils::time::now_secs_since_epoch as now_secs;

pub fn upsert_host_addressing(
    conn: &Connection,
    kind: &str,
    value: &str,
    source: &str,
) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO host_addressing (kind, value, source, last_seen_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(kind, value) DO UPDATE SET
             source       = excluded.source,
             last_seen_at = excluded.last_seen_at",
        params![kind, value, source, now],
    )?;
    Ok(())
}

pub fn set_host_addressing(conn: &Connection, kind: &str, value: &str, source: &str) -> Result<()> {
    let now = now_secs();
    conn.execute("DELETE FROM host_addressing WHERE kind = ?1", params![kind])?;
    conn.execute(
        "INSERT INTO host_addressing (kind, value, source, last_seen_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![kind, value, source, now],
    )?;
    Ok(())
}

pub fn list_host_addressing(conn: &Connection) -> Result<Vec<HostAddressingRow>> {
    let mut stmt = conn
        .prepare("SELECT kind, value, source, last_seen_at FROM host_addressing ORDER BY kind")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(HostAddressingRow {
                kind: r.get(0)?,
                value: r.get(1)?,
                source: r.get(2)?,
                last_seen_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn clear_host_addressing_by_source(conn: &Connection, source: &str) -> Result<usize> {
    let n = conn.execute(
        "DELETE FROM host_addressing WHERE source = ?1",
        params![source],
    )?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn only_autodetected_rows_prove_address_ownership() {
        let conn = test_conn().unwrap();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.5", SOURCE_AUTODETECT).unwrap();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.9", "manual").unwrap();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.7", "caddy:x").unwrap();
        let routes: Routes = list_host_addressing(&conn)
            .unwrap()
            .iter()
            .map(Route::from)
            .collect();
        let owned: Vec<String> = autodetected(&routes)
            .iter()
            .map(|r| r.value.clone())
            .collect();
        assert_eq!(owned, vec!["10.0.0.5".to_owned()]);
    }

    #[test]
    fn host_addressing_roundtrip() {
        let conn = test_conn().unwrap();
        set_host_addressing(&conn, "display_name", "host-i", "manual").unwrap();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.5", "autodetect").unwrap();
        let rows = list_host_addressing(&conn).unwrap();
        assert_eq!(rows.len(), 2);
        set_host_addressing(&conn, "display_name", "host-i-2", "manual").unwrap();
        let rows = list_host_addressing(&conn).unwrap();
        let dn: Vec<_> = rows.iter().filter(|r| r.kind == "display_name").collect();
        assert_eq!(dn.len(), 1);
        assert_eq!(dn[0].value, "host-i-2");

        upsert_host_addressing(&conn, "lan_v4", "192.0.2.6", "autodetect").unwrap();
        let rows = list_host_addressing(&conn).unwrap();
        assert_eq!(rows.iter().filter(|r| r.kind == "lan_v4").count(), 2);

        let n = clear_host_addressing_by_source(&conn, "autodetect").unwrap();
        assert_eq!(n, 2);
        let rows = list_host_addressing(&conn).unwrap();
        assert_eq!(rows.len(), 1);
    }
}
