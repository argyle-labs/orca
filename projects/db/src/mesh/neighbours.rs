use anyhow::Result;
use rusqlite::{Connection, params};
use utils::time::now_secs_since_epoch as now_secs;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscoveredAdvert<'a> {
    pub mesh_id: Option<&'a str>,
    pub mesh_fp: Option<&'a str>,
    pub mesh_name: Option<&'a str>,
    pub api: Option<&'a str>,
    pub tls_fp: Option<&'a str>,
}

pub fn set_discovery_advert(
    conn: &Connection,
    pubkey_fp: &str,
    advert: DiscoveredAdvert<'_>,
) -> Result<()> {
    conn.execute(
        "UPDATE mesh_discovery
         SET mesh_id = ?2, mesh_fp = ?3, mesh_name = ?4, api = ?5, tls_fp = ?6
         WHERE pubkey_fp = ?1",
        params![
            pubkey_fp,
            advert.mesh_id,
            advert.mesh_fp,
            advert.mesh_name,
            advert.api,
            advert.tls_fp
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignMesh {
    pub id: String,
    pub mesh_id: String,
    pub mesh_fp: String,
    pub mesh_name: Option<String>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

pub fn upsert_foreign_mesh(
    conn: &Connection,
    mesh_id: &str,
    mesh_fp: &str,
    mesh_name: Option<&str>,
) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO foreign_meshes (id, mesh_id, mesh_fp, mesh_name, first_seen_at, last_seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(mesh_id, mesh_fp) DO UPDATE SET
             mesh_name    = excluded.mesh_name,
             last_seen_at = excluded.last_seen_at",
        params![utils::id::new(), mesh_id, mesh_fp, mesh_name, now],
    )?;
    Ok(())
}

pub fn list_foreign_meshes(conn: &Connection) -> Result<Vec<ForeignMesh>> {
    let mut stmt = conn.prepare(
        "SELECT id, mesh_id, mesh_fp, mesh_name, first_seen_at, last_seen_at
         FROM foreign_meshes
         ORDER BY last_seen_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ForeignMesh {
            id: r.get(0)?,
            mesh_id: r.get(1)?,
            mesh_fp: r.get(2)?,
            mesh_name: r.get(3)?,
            first_seen_at: r.get(4)?,
            last_seen_at: r.get(5)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighbourRow {
    pub pubkey_fp: String,
    pub candidate_id: String,
    pub peer_id: Option<String>,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    pub state: String,
    pub mesh_id: Option<String>,
    pub mesh_fp: Option<String>,
    pub mesh_name: Option<String>,
    pub api: Option<String>,
    pub tls_fp: Option<String>,
    pub last_seen_at: i64,
}

pub fn list_neighbour_rows(conn: &Connection) -> Result<Vec<NeighbourRow>> {
    let mut stmt = conn.prepare(
        "SELECT pubkey_fp, candidate_id, peer_id, hostname, addr, port, state,
                mesh_id, mesh_fp, mesh_name, api, tls_fp, last_seen_at
         FROM mesh_discovery
         ORDER BY last_seen_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(NeighbourRow {
            pubkey_fp: r.get(0)?,
            candidate_id: r.get(1)?,
            peer_id: r.get(2)?,
            hostname: r.get(3)?,
            addr: r.get(4)?,
            port: u16::try_from(r.get::<_, i64>(5)?).unwrap_or_default(),
            state: r.get(6)?,
            mesh_id: r.get(7)?,
            mesh_fp: r.get(8)?,
            mesh_name: r.get(9)?,
            api: r.get(10)?,
            tls_fp: r.get(11)?,
            last_seen_at: r.get(12)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        (dir, conn)
    }

    #[test]
    fn a_foreign_mesh_is_one_record_per_id_and_fingerprint() {
        let (_d, c) = conn();
        upsert_foreign_mesh(&c, "m1", "fp1", Some("home")).unwrap();
        upsert_foreign_mesh(&c, "m1", "fp1", Some("renamed")).unwrap();
        upsert_foreign_mesh(&c, "m1", "fp2", None).unwrap();
        let rows = list_foreign_meshes(&c).unwrap();
        assert_eq!(rows.len(), 2);
        let first = rows.iter().find(|r| r.mesh_fp == "fp1").unwrap();
        assert_eq!(first.mesh_name.as_deref(), Some("renamed"));
        assert!(utils::id::is_valid(&first.id));
    }

    #[test]
    fn the_advert_replaces_every_mesh_column() {
        let (_d, c) = conn();
        crate::mesh::upsert_discovery(
            &c,
            crate::mesh::DiscoveredPeer {
                pubkey_fp: "pk",
                peer_id: None,
                hostname: "h",
                addr: "10.0.0.9",
                port: 12002,
                state: "mesh:m1",
                can_invite: false,
            },
        )
        .unwrap();
        let advert = DiscoveredAdvert {
            mesh_id: Some("m1"),
            mesh_fp: Some("fp1"),
            mesh_name: Some("home"),
            api: Some("https://h.local:12001"),
            tls_fp: Some("tls"),
        };
        set_discovery_advert(&c, "pk", advert).unwrap();
        let row = list_neighbour_rows(&c).unwrap().remove(0);
        assert_eq!(row.mesh_fp.as_deref(), Some("fp1"));
        assert_eq!(row.api.as_deref(), Some("https://h.local:12001"));
        set_discovery_advert(&c, "pk", DiscoveredAdvert::default()).unwrap();
        let row = list_neighbour_rows(&c).unwrap().remove(0);
        assert_eq!(row.mesh_id, None);
        assert_eq!(row.mesh_fp, None);
    }
}
