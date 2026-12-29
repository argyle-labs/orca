use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use utils::time::now_secs_since_epoch as now_secs;

pub const MAX_FOREIGN_MESHES: usize = 256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscoveredAdvert<'a> {
    pub mesh_id: Option<&'a str>,
    pub mesh_fp: Option<&'a str>,
    pub mesh_name: Option<&'a str>,
    pub api: Option<&'a str>,
    pub tls_fp: Option<&'a str>,
    pub state: Option<&'a str>,
}

pub fn set_discovery_advert(
    conn: &Connection,
    pubkey_fp: &str,
    advert: DiscoveredAdvert<'_>,
) -> Result<()> {
    conn.execute(
        "UPDATE mesh_discovery
         SET verified_at = CASE
                 WHEN mesh_id IS ?2 AND mesh_fp IS ?3 AND mesh_name IS ?4 AND api IS ?5
                      AND tls_fp IS ?6 AND state IS ?7
                 THEN verified_at
             END,
             mesh_id = ?2, mesh_fp = ?3, mesh_name = ?4, api = ?5, tls_fp = ?6
         WHERE pubkey_fp = ?1",
        params![
            pubkey_fp,
            advert.mesh_id,
            advert.mesh_fp,
            advert.mesh_name,
            advert.api,
            advert.tls_fp,
            advert.state
        ],
    )?;
    Ok(())
}

pub fn mark_discovery_verified(conn: &Connection, pubkey_fp: &str) -> Result<()> {
    conn.execute(
        "UPDATE mesh_discovery SET verified_at = ?2 WHERE pubkey_fp = ?1",
        params![pubkey_fp, now_secs()],
    )?;
    Ok(())
}

pub fn discovery_verified(conn: &Connection, pubkey_fp: &str) -> Result<bool> {
    let verified: Option<Option<i64>> = conn
        .query_row(
            "SELECT verified_at FROM mesh_discovery WHERE pubkey_fp = ?1",
            params![pubkey_fp],
            |r| r.get(0),
        )
        .optional()?;
    Ok(verified.flatten().is_some())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignMesh {
    pub id: String,
    pub mesh_id: String,
    pub mesh_fp: String,
    pub mesh_name: Option<String>,
    pub verified: bool,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenForeignMesh<'a> {
    pub mesh_id: &'a str,
    pub mesh_fp: &'a str,
    pub mesh_name: Option<&'a str>,
    pub verified: bool,
}

pub fn upsert_foreign_mesh(conn: &Connection, seen: SeenForeignMesh<'_>) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO foreign_meshes
             (id, mesh_id, mesh_fp, mesh_name, verified, first_seen_at, last_seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT(mesh_id, mesh_fp) DO UPDATE SET
             mesh_name    = CASE WHEN excluded.verified OR NOT foreign_meshes.verified
                                 THEN excluded.mesh_name ELSE foreign_meshes.mesh_name END,
             verified     = MAX(foreign_meshes.verified, excluded.verified),
             last_seen_at = excluded.last_seen_at",
        params![
            utils::id::new(),
            seen.mesh_id,
            seen.mesh_fp,
            seen.mesh_name,
            seen.verified,
            now
        ],
    )?;
    conn.execute(
        "DELETE FROM foreign_meshes WHERE id NOT IN
             (SELECT id FROM foreign_meshes ORDER BY last_seen_at DESC, id DESC LIMIT ?1)",
        params![i64::try_from(MAX_FOREIGN_MESHES).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

pub fn list_foreign_meshes(conn: &Connection) -> Result<Vec<ForeignMesh>> {
    let mut stmt = conn.prepare(
        "SELECT id, mesh_id, mesh_fp, mesh_name, verified, first_seen_at, last_seen_at
         FROM foreign_meshes
         ORDER BY last_seen_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ForeignMesh {
            id: r.get(0)?,
            mesh_id: r.get(1)?,
            mesh_fp: r.get(2)?,
            mesh_name: r.get(3)?,
            verified: r.get(4)?,
            first_seen_at: r.get(5)?,
            last_seen_at: r.get(6)?,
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
    pub verified: bool,
    pub last_seen_at: i64,
}

pub fn list_neighbour_rows(conn: &Connection) -> Result<Vec<NeighbourRow>> {
    let mut stmt = conn.prepare(
        "SELECT pubkey_fp, candidate_id, peer_id, hostname, addr, port, state,
                mesh_id, mesh_fp, mesh_name, api, tls_fp, verified_at, last_seen_at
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
            verified: r.get::<_, Option<i64>>(12)?.is_some(),
            last_seen_at: r.get(13)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> (tempfile::TempDir, crate::pool::PooledConnection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        (dir, conn)
    }

    #[test]
    fn a_foreign_mesh_is_one_record_per_id_and_fingerprint() {
        let (_d, c) = conn();
        let seen = |fp, name, verified| SeenForeignMesh {
            mesh_id: "m1",
            mesh_fp: fp,
            mesh_name: name,
            verified,
        };
        upsert_foreign_mesh(&c, seen("fp1", Some("home"), true)).unwrap();
        upsert_foreign_mesh(&c, seen("fp1", Some("spoofed"), false)).unwrap();
        upsert_foreign_mesh(&c, seen("fp2", None, false)).unwrap();
        let rows = list_foreign_meshes(&c).unwrap();
        assert_eq!(rows.len(), 2);
        let first = rows.iter().find(|r| r.mesh_fp == "fp1").unwrap();
        assert_eq!(first.mesh_name.as_deref(), Some("home"));
        assert!(first.verified);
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
            state: Some("mesh:m1"),
        };
        set_discovery_advert(&c, "pk", advert).unwrap();
        mark_discovery_verified(&c, "pk").unwrap();
        set_discovery_advert(&c, "pk", advert).unwrap();
        assert!(
            discovery_verified(&c, "pk").unwrap(),
            "an unchanged advert stays verified"
        );
        let row = list_neighbour_rows(&c).unwrap().remove(0);
        assert_eq!(row.mesh_fp.as_deref(), Some("fp1"));
        assert_eq!(row.api.as_deref(), Some("https://h.local:12001"));
        set_discovery_advert(&c, "pk", DiscoveredAdvert::default()).unwrap();
        assert!(
            !discovery_verified(&c, "pk").unwrap(),
            "a changed advert is unverified again"
        );
        let row = list_neighbour_rows(&c).unwrap().remove(0);
        assert_eq!(row.mesh_id, None);
        assert_eq!(row.mesh_fp, None);
    }

    #[test]
    fn foreign_meshes_are_capped_by_last_seen() {
        let (_d, c) = conn();
        for i in 0..(MAX_FOREIGN_MESHES + 10) {
            let id = format!("m{i}");
            upsert_foreign_mesh(
                &c,
                SeenForeignMesh {
                    mesh_id: &id,
                    mesh_fp: "fp",
                    mesh_name: None,
                    verified: false,
                },
            )
            .unwrap();
        }
        assert_eq!(list_foreign_meshes(&c).unwrap().len(), MAX_FOREIGN_MESHES);
    }
}
