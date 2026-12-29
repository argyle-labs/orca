use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

pub const SECURE_GRANTED: &str = "granted";
pub const SECURE_REVOKED: &str = "revoked";
pub const POLICY_REQUIRE_BOUND: &str = "require_bound_envelopes";

#[derive::orca_struct(no_schema, eq, verbatim)]
#[derive(derive_resource::Replicated)]
#[replicate(
    crate = ::macro_runtime,
    table = "mesh_secure_registry",
    pk = "id",
    lww = "updated_at",
    immutable = "true",
    verify = verify_registry_row
)]
pub struct SecureRegistryEntry {
    pub id: String,
    pub member_id: String,
    pub state: String,
    pub ca_fp: String,
    pub updated_at: String,
    pub signature: String,
}

impl SecureRegistryEntry {
    #[must_use]
    pub fn signed_fields(&self) -> [String; 5] {
        [
            "orca-secure-registry-v1".into(),
            self.id.clone(),
            self.member_id.clone(),
            self.state.clone(),
            self.ca_fp.clone(),
        ]
    }
}

#[derive::orca_struct(no_schema, eq, verbatim)]
#[derive(derive_resource::Replicated)]
#[replicate(
    crate = ::macro_runtime,
    table = "mesh_policy",
    pk = "id",
    lww = "updated_at",
    immutable = "true",
    verify = verify_policy_row
)]
pub struct MeshPolicyEntry {
    pub id: String,
    pub key: String,
    pub value: String,
    pub ca_fp: String,
    pub updated_at: String,
    pub signature: String,
}

impl MeshPolicyEntry {
    #[must_use]
    pub fn signed_fields(&self) -> [String; 5] {
        [
            "orca-mesh-policy-v1".into(),
            self.id.clone(),
            self.key.clone(),
            self.value.clone(),
            self.ca_fp.clone(),
        ]
    }
}

#[derive(Debug)]
pub struct MeshCa {
    pub fp: String,
    pub cert: String,
    pub rank: u8,
}

#[must_use]
pub fn ca_fp(cert_pem: &str) -> String {
    utils::hash::sha256_hex(cert_pem.trim().as_bytes())
}

#[must_use]
pub fn known_cas(pki: &Path) -> Vec<MeshCa> {
    [
        (pki::mesh_ca_previous_cert_path(pki), 0),
        (pki::mesh_ca_cert_path(pki), 1),
    ]
    .into_iter()
    .filter_map(|(path, rank)| {
        let cert = std::fs::read_to_string(path).ok()?;
        Some(MeshCa {
            fp: ca_fp(&cert),
            cert,
            rank,
        })
    })
    .collect()
}

pub fn verified_rank(
    cas: &[MeshCa],
    ca_fp: &str,
    fields: &[String],
    signature: &str,
) -> Option<u8> {
    let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
    cas.iter()
        .find(|ca| ca.fp == ca_fp)
        .filter(|ca| pki::verify_ca_record(&ca.cert, &fields, signature).is_ok())
        .map(|ca| ca.rank)
}

fn signed_by_this_mesh(ca_fp: &str, fields: &[String], signature: &str) -> bool {
    contract::config::paths::pki_dir()
        .is_ok_and(|pki| verified_rank(&known_cas(&pki), ca_fp, fields, signature).is_some())
}

fn verify_registry_row(_: &Connection, row: &SecureRegistryEntry) -> bool {
    signed_by_this_mesh(&row.ca_fp, &row.signed_fields(), &row.signature)
}

fn verify_policy_row(_: &Connection, row: &MeshPolicyEntry) -> bool {
    signed_by_this_mesh(&row.ca_fp, &row.signed_fields(), &row.signature)
}

pub fn insert_registry_entry(conn: &Connection, e: &SecureRegistryEntry) -> Result<()> {
    conn.execute(
        "INSERT INTO mesh_secure_registry (id, member_id, state, ca_fp, updated_at, signature)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            e.id,
            e.member_id,
            e.state,
            e.ca_fp,
            e.updated_at,
            e.signature
        ],
    )?;
    Ok(())
}

pub fn registry_entries(conn: &Connection) -> Result<Vec<SecureRegistryEntry>> {
    conn.prepare(
        "SELECT id, member_id, state, ca_fp, updated_at, signature FROM mesh_secure_registry",
    )?
    .query_map([], |r| {
        Ok(SecureRegistryEntry {
            id: r.get(0)?,
            member_id: r.get(1)?,
            state: r.get(2)?,
            ca_fp: r.get(3)?,
            updated_at: r.get(4)?,
            signature: r.get(5)?,
        })
    })?
    .collect::<rusqlite::Result<_>>()
    .map_err(Into::into)
}

pub fn insert_policy_entry(conn: &Connection, e: &MeshPolicyEntry) -> Result<()> {
    conn.execute(
        "INSERT INTO mesh_policy (id, key, value, ca_fp, updated_at, signature)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![e.id, e.key, e.value, e.ca_fp, e.updated_at, e.signature],
    )?;
    Ok(())
}

pub fn trust_version(conn: &Connection) -> Result<u64> {
    let version: i64 = conn.query_row(
        "SELECT version FROM mesh_trust_version WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(version)?)
}

pub fn policy_entries(conn: &Connection) -> Result<Vec<MeshPolicyEntry>> {
    conn.prepare("SELECT id, key, value, ca_fp, updated_at, signature FROM mesh_policy")?
        .query_map([], |r| {
            Ok(MeshPolicyEntry {
                id: r.get(0)?,
                key: r.get(1)?,
                value: r.get(2)?,
                ca_fp: r.get(3)?,
                updated_at: r.get(4)?,
                signature: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()
        .map_err(Into::into)
}

pub fn mark_bound_envelopes(conn: &Connection, peer_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE mesh_peers SET bound_envelopes = 1 WHERE peer_id = ?1",
        params![peer_id],
    )?;
    Ok(())
}

pub fn advertises_bound_envelopes(conn: &Connection, peer_id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT bound_envelopes FROM mesh_peers WHERE peer_id = ?1",
            params![peer_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .is_some_and(|v| v != 0))
}

pub fn members_without_bound_envelopes(conn: &Connection) -> Result<Vec<String>> {
    conn.prepare(
        "SELECT peer_id FROM mesh_peers WHERE departed_at IS NULL AND bound_envelopes = 0",
    )?
    .query_map([], |r| r.get(0))?
    .collect::<rusqlite::Result<_>>()
    .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let c = crate::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        (dir, c)
    }

    #[test]
    fn bound_envelope_support_is_sticky_and_listed() {
        let (_d, c) = conn();
        crate::mesh::upsert_peer(
            &c,
            crate::mesh::PeerEndpoint {
                peer_id: "019f0000-0000-7000-8000-000000000001",
                hostname: "a",
                addr: "10.0.0.1",
                port: 1,
            },
            None,
            "",
        )
        .unwrap();
        crate::mesh::upsert_peer(
            &c,
            crate::mesh::PeerEndpoint {
                peer_id: "019f0000-0000-7000-8000-000000000002",
                hostname: "b",
                addr: "10.0.0.2",
                port: 1,
            },
            None,
            "",
        )
        .unwrap();
        mark_bound_envelopes(&c, "019f0000-0000-7000-8000-000000000001").unwrap();
        assert!(advertises_bound_envelopes(&c, "019f0000-0000-7000-8000-000000000001").unwrap());
        assert_eq!(
            members_without_bound_envelopes(&c).unwrap(),
            vec!["019f0000-0000-7000-8000-000000000002".to_owned()]
        );
    }

    #[test]
    fn trust_writes_bump_the_trust_version_and_heartbeats_do_not() {
        let (_d, c) = conn();
        let peer = "019f0000-0000-7000-8000-000000000003";
        crate::mesh::upsert_peer(
            &c,
            crate::mesh::PeerEndpoint {
                peer_id: peer,
                hostname: "c",
                addr: "10.0.0.3",
                port: 1,
            },
            None,
            "",
        )
        .unwrap();
        let joined = trust_version(&c).unwrap();
        c.execute(
            "UPDATE mesh_peers SET last_seen_at = last_seen_at + 10 WHERE peer_id = ?1",
            params![peer],
        )
        .unwrap();
        assert_eq!(trust_version(&c).unwrap(), joined);
        crate::mesh::pin_peer_identity(&c, peer).unwrap();
        let pinned = trust_version(&c).unwrap();
        assert!(pinned > joined);
        crate::mesh::unpin_peer_identity(&c, peer).unwrap();
        let unpinned = trust_version(&c).unwrap();
        assert!(unpinned > pinned);
        insert_policy_entry(
            &c,
            &MeshPolicyEntry {
                id: "019f0000-0000-7000-8000-000000000004".to_owned(),
                key: POLICY_REQUIRE_BOUND.to_owned(),
                value: "true".to_owned(),
                ca_fp: String::new(),
                updated_at: String::new(),
                signature: String::new(),
            },
        )
        .unwrap();
        assert!(trust_version(&c).unwrap() > unpinned);
    }

    #[test]
    fn mesh_self_updates_bump_the_trust_version_only_for_trust_columns() {
        let (_d, c) = conn();
        c.execute(
            "INSERT INTO mesh_self (id, secure, mesh_id, ca_previous_expires_at, set_at)
             VALUES (1, 0, 'mesh-a', NULL, 0)",
            [],
        )
        .unwrap();
        let bumps = |sql: &str| {
            let before = trust_version(&c).unwrap();
            c.execute(sql, []).unwrap();
            trust_version(&c).unwrap() > before
        };
        assert!(!bumps("UPDATE mesh_self SET set_at = set_at + 1"));
        assert!(bumps("UPDATE mesh_self SET secure = 1"));
        assert!(bumps("UPDATE mesh_self SET mesh_id = 'mesh-b'"));
        assert!(bumps("UPDATE mesh_self SET ca_previous_expires_at = 99"));
        assert!(!bumps("UPDATE mesh_self SET secure = 1"));
    }

    const TABLES_WITHOUT_TRUST_STATE: &[&str] = &[
        "mesh_demotion",
        "mesh_discovery",
        "mesh_join_tokens",
        "mesh_nonce_counts",
        "mesh_peer_addresses",
        "mesh_pending_offers",
        "mesh_promotion_nonces",
        "mesh_seen_nonces",
        "mesh_trust_version",
    ];

    #[test]
    fn every_mesh_table_holding_trust_state_bumps_the_trust_version() {
        let (_d, c) = conn();
        let tables: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'mesh\\_%' ESCAPE '\\'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let trust_tables: Vec<&String> = tables
            .iter()
            .filter(|t| !TABLES_WITHOUT_TRUST_STATE.contains(&t.as_str()))
            .collect();
        assert!(!trust_tables.is_empty());
        for table in trust_tables {
            for event in ["INSERT", "UPDATE", "DELETE"] {
                let triggers: i64 = c
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1
                         AND sql LIKE '%AFTER ' || ?2 || ' ON%' AND sql LIKE '%mesh_trust_version%'",
                        params![table, event],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(triggers, 1, "{table} has no {event} trust-version trigger");
            }
        }
    }
}
