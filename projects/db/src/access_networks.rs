//! The networks people can be shared onto: each a tailnet, headscale server,
//! WireGuard interface or other network a provider plugin serves. Replicated
//! from the member that registered one, which alone may retire it; its name,
//! provider and settings never change after creation.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use crate::network_origin::{Merge, no_peer_delete};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive::Replicated)]
#[replicate(
    crate = ::macro_runtime,
    table = "access_networks",
    lww = "updated_at",
    unique = "name",
    peer_writable = "name,provider,settings,origin_member,generation,active",
    verify = verify_peer_row,
    peer_delete = no_peer_delete
)]
pub struct AccessNetwork {
    pub id: String,
    pub name: String,
    pub provider: String,
    /// The provider's non-secret settings as a JSON object of strings.
    pub settings: String,
    pub origin_member: String,
    pub generation: i64,
    pub active: bool,
    pub updated_at: String,
}

fn verify_peer_row(conn: &Connection, row: &AccessNetwork) -> bool {
    Merge::current(conn).is_some_and(|m| accepts(conn, &m, row))
}

/// A peer row is accepted only from the member that registered the network,
/// and once known only as a newer generation that changes nothing but
/// whether it is active.
fn accepts(conn: &Connection, m: &Merge, row: &AccessNetwork) -> bool {
    if !m.sent_by_origin(&row.origin_member) {
        return false;
    }
    let local = conn
        .query_row(
            &format!("{SELECT} WHERE id = ?1 OR name = ?2"),
            params![row.id, row.name],
            network,
        )
        .optional();
    match local {
        Ok(None) => true,
        Ok(Some(l)) => {
            l.id == row.id
                && l.origin_member == row.origin_member
                && l.name == row.name
                && l.provider == row.provider
                && l.settings == row.settings
                && row.generation > l.generation
        }
        Err(_) => false,
    }
}

const SELECT: &str = "SELECT id, name, provider, settings, origin_member, generation, active,
        updated_at FROM access_networks";

fn network(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccessNetwork> {
    Ok(AccessNetwork {
        id: r.get(0)?,
        name: r.get(1)?,
        provider: r.get(2)?,
        settings: r.get(3)?,
        origin_member: r.get(4)?,
        generation: r.get(5)?,
        active: r.get(6)?,
        updated_at: r.get(7)?,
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
        "INSERT INTO access_networks
             (id, name, provider, settings, origin_member, generation, active, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 1, 1, ?6)",
        params![
            n.id,
            n.name,
            n.provider,
            n.settings,
            n.origin_member,
            n.updated_at
        ],
    )?;
    Ok(())
}

/// Retire a network, keeping its row so a peer cannot bring it back.
pub fn retire(conn: &Connection, id: &str, now: &str) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE access_networks SET active = 0, generation = generation + 1, updated_at = ?2
         WHERE id = ?1 AND active = 1",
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

    const HERE: &str = "member-a";
    const PEER: &str = "member-b";

    fn conn_here() -> Connection {
        let conn = test_conn();
        crate::settings::set(&conn, crate::config_store::LOCAL_SYSTEM_ID_SETTING, HERE).unwrap();
        conn
    }

    fn sample(name: &str, origin: &str) -> AccessNetwork {
        AccessNetwork {
            id: utils::id::new(),
            name: name.into(),
            provider: "tailscale".into(),
            settings: r#"{"tailnet":"example.com"}"#.into(),
            origin_member: origin.into(),
            generation: 1,
            active: true,
            updated_at: "2026-11-07T00:00:00Z".into(),
        }
    }

    fn merge_from(conn: &Connection, sender: &str, rows: Vec<AccessNetwork>) -> usize {
        macro_runtime::replicate_table::with_merge_peer(sender, || {
            crate::replicate::merge_bundle(
                conn,
                [(
                    "access_networks".to_string(),
                    serde_json::to_value(rows).unwrap(),
                )]
                .into(),
            )
            .unwrap()
        })
    }

    #[test]
    fn networks_register_list_by_name_and_retire() {
        let conn = conn_here();
        let home = sample("home", HERE);
        let work = sample("work", HERE);
        insert(&conn, &work).unwrap();
        insert(&conn, &home).unwrap();
        assert!(
            insert(&conn, &sample("home", HERE)).is_err(),
            "names are unique"
        );
        let names: Vec<String> = list(&conn).unwrap().into_iter().map(|n| n.name).collect();
        assert_eq!(names, vec!["home", "work"]);
        assert_eq!(get(&conn, &home.id).unwrap(), Some(home.clone()));
        assert_eq!(enrolled_count(&conn, &home.id).unwrap(), 0);
        assert!(retire(&conn, &home.id, "2026-11-08T00:00:00Z").unwrap());
        assert!(!retire(&conn, &home.id, "2026-11-09T00:00:00Z").unwrap());
        assert_eq!(get(&conn, &home.id).unwrap(), None);
        assert_eq!(list(&conn).unwrap().len(), 1);
    }

    #[test]
    fn a_peer_cannot_rewrite_a_networks_settings_or_provider() {
        let conn = conn_here();
        let net = sample("home", PEER);
        assert_eq!(merge_from(&conn, PEER, vec![net.clone()]), 1);
        let rewritten = AccessNetwork {
            settings: r#"{"tailnet":"attacker.example"}"#.into(),
            generation: 2,
            updated_at: "2026-11-08T00:00:00Z".into(),
            ..net.clone()
        };
        assert_eq!(merge_from(&conn, PEER, vec![rewritten]), 0);
        let reprovided = AccessNetwork {
            provider: "wireguard".into(),
            generation: 2,
            updated_at: "2026-11-08T00:00:00Z".into(),
            ..net.clone()
        };
        assert_eq!(merge_from(&conn, PEER, vec![reprovided]), 0);
        let same_name = AccessNetwork {
            id: utils::id::new(),
            generation: 5,
            updated_at: "2026-11-08T00:00:00Z".into(),
            ..net.clone()
        };
        assert_eq!(merge_from(&conn, PEER, vec![same_name]), 0);
        assert_eq!(get(&conn, &net.id).unwrap(), Some(net));
    }

    #[test]
    fn only_the_origin_retires_and_only_a_newer_generation_revives() {
        let conn = conn_here();
        let net = sample("home", PEER);
        merge_from(&conn, PEER, vec![net.clone()]);
        let retired = AccessNetwork {
            active: false,
            generation: 2,
            updated_at: "2026-11-08T00:00:00Z".into(),
            ..net.clone()
        };
        assert_eq!(merge_from(&conn, "member-c", vec![retired.clone()]), 0);
        assert_eq!(merge_from(&conn, PEER, vec![retired.clone()]), 1);
        let stale_revive = AccessNetwork {
            updated_at: "2026-11-09T00:00:00Z".into(),
            ..net.clone()
        };
        assert_eq!(merge_from(&conn, PEER, vec![stale_revive]), 0);
        assert_eq!(get(&conn, &net.id).unwrap(), None);
        let revive = AccessNetwork {
            active: true,
            generation: 3,
            updated_at: "2026-11-09T00:00:00Z".into(),
            ..net.clone()
        };
        assert_eq!(merge_from(&conn, PEER, vec![revive]), 1);
        assert!(get(&conn, &net.id).unwrap().is_some());
    }

    #[test]
    fn a_peer_cannot_plant_or_retire_a_network_this_member_registered() {
        let conn = conn_here();
        assert_eq!(merge_from(&conn, PEER, vec![sample("planted", HERE)]), 0);
        let mine = sample("home", HERE);
        insert(&conn, &mine).unwrap();
        let retired = AccessNetwork {
            active: false,
            generation: 2,
            updated_at: "2026-11-08T00:00:00Z".into(),
            ..mine.clone()
        };
        assert_eq!(merge_from(&conn, HERE, vec![retired.clone()]), 0);
        assert!(get(&conn, &mine.id).unwrap().is_some());
        assert!(!no_peer_delete(&conn, &mine.id));
    }
}
