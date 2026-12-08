//! The networks people can be shared onto: each a tailnet, headscale server,
//! WireGuard interface or other network a provider plugin serves. Replicated
//! so every member knows every network.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive::Replicated)]
#[replicate(
    crate = ::macro_runtime,
    table = "access_networks",
    lww = "updated_at",
    unique = "name",
    peer_writable = "name,provider,settings,active"
)]
pub struct AccessNetwork {
    pub id: String,
    pub name: String,
    pub provider: String,
    /// The provider's non-secret settings as a JSON object of strings.
    pub settings: String,
    pub active: bool,
    pub updated_at: String,
}

const SELECT: &str = "SELECT id, name, provider, settings, active, updated_at FROM access_networks";

fn network(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccessNetwork> {
    Ok(AccessNetwork {
        id: r.get(0)?,
        name: r.get(1)?,
        provider: r.get(2)?,
        settings: r.get(3)?,
        active: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

pub fn list(conn: &Connection) -> Result<Vec<AccessNetwork>> {
    let mut stmt = conn.prepare(&format!("{SELECT} WHERE active = 1 ORDER BY name"))?;
    let rows = stmt
        .query_map([], network)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<AccessNetwork>> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE id = ?1 AND active = 1"),
            params![id],
            network,
        )
        .optional()?)
}

pub fn insert(conn: &Connection, n: &AccessNetwork) -> Result<()> {
    conn.execute(
        "INSERT INTO access_networks (id, name, provider, settings, active, updated_at)
         VALUES (?1, ?2, ?3, ?4, 1, ?5)",
        params![n.id, n.name, n.provider, n.settings, n.updated_at],
    )?;
    Ok(())
}

/// Retire a network, keeping its row so a peer cannot bring it back.
pub fn retire(conn: &Connection, id: &str, now: &str) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE access_networks SET active = 0, updated_at = ?2 WHERE id = ?1 AND active = 1",
        params![id, now],
    )? > 0)
}

/// Active enrollments on a network, on any member.
pub fn enrolled_count(conn: &Connection, id: &str) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT count(*) FROM network_enrollments WHERE network_id = ?1 AND active = 1",
        params![id],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    fn sample(name: &str) -> AccessNetwork {
        AccessNetwork {
            id: utils::id::new(),
            name: name.into(),
            provider: "tailscale".into(),
            settings: r#"{"tailnet":"example.com"}"#.into(),
            active: true,
            updated_at: "2026-12-07T00:00:00Z".into(),
        }
    }

    #[test]
    fn networks_register_list_by_name_and_retire() {
        let conn = test_conn();
        let home = sample("home");
        let work = sample("work");
        insert(&conn, &work).unwrap();
        insert(&conn, &home).unwrap();
        assert!(insert(&conn, &sample("home")).is_err(), "names are unique");
        let names: Vec<String> = list(&conn).unwrap().into_iter().map(|n| n.name).collect();
        assert_eq!(names, vec!["home", "work"]);
        assert_eq!(get(&conn, &home.id).unwrap(), Some(home.clone()));
        assert_eq!(enrolled_count(&conn, &home.id).unwrap(), 0);
        assert!(retire(&conn, &home.id, "2026-12-08T00:00:00Z").unwrap());
        assert!(!retire(&conn, &home.id, "2026-12-09T00:00:00Z").unwrap());
        assert_eq!(get(&conn, &home.id).unwrap(), None);
        assert_eq!(list(&conn).unwrap().len(), 1);
    }
}
