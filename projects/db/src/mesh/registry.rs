use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

pub const SECURE_GRANTED: &str = "granted";
pub const SECURE_REVOKED: &str = "revoked";
pub const POLICY_REQUIRE_BOUND: &str = "require_bound_envelopes";
pub const POLICY_LEAF_LIFETIME_HOURS: &str = "leaf_lifetime_hours";
pub const POLICY_MAX_OFFLINE_DAYS: &str = "max_offline_days";

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
    crate = ::orca,
    table = "mesh_secure_registry",
    on_apply = registry_applied,
    verify = verify_registry_row,
    delete = "append_only"
),
)]
#[derive(orca::SqlRow)]
#[sql(table = "mesh_secure_registry", key = "id")]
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

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
    crate = ::orca,
    table = "mesh_policy",
    verify = verify_policy_row,
    delete = "append_only"
),
)]
#[derive(orca::SqlRow)]
#[sql(table = "mesh_policy", key = "id")]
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

fn verify_registry_row(
    _: &Connection,
    _: Option<&SecureRegistryEntry>,
    row: &SecureRegistryEntry,
) -> bool {
    signed_by_this_mesh(&row.ca_fp, &row.signed_fields(), &row.signature)
}

fn verify_policy_row(_: &Connection, _: Option<&MeshPolicyEntry>, row: &MeshPolicyEntry) -> bool {
    signed_by_this_mesh(&row.ca_fp, &row.signed_fields(), &row.signature)
}

#[must_use]
pub fn ranks(conn: &Connection, pki: &Path, member_id: &str, state: &str) -> Vec<u8> {
    let cas = known_cas(pki);
    registry_entries(conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.member_id == member_id && e.state == state)
        .filter_map(|e| verified_rank(&cas, &e.ca_fp, &e.signed_fields(), &e.signature))
        .collect()
}

#[must_use]
pub fn is_revoked(conn: &Connection, pki: &Path, member_id: &str) -> bool {
    let newest_grant = ranks(conn, pki, member_id, SECURE_GRANTED)
        .into_iter()
        .max();
    ranks(conn, pki, member_id, SECURE_REVOKED)
        .into_iter()
        .any(|r| newest_grant.is_none_or(|g| r >= g))
}

#[must_use]
pub fn is_registered_secure(conn: &Connection, pki: &Path, member_id: &str) -> bool {
    !ranks(conn, pki, member_id, SECURE_GRANTED).is_empty() && !is_revoked(conn, pki, member_id)
}

pub fn apply_own_revocation(conn: &Connection, pki: &Path, own_id: &str) -> Result<bool> {
    if is_revoked(conn, pki, own_id) && super::get_secure(conn)? {
        super::set_secure(conn, false)?;
        return Ok(true);
    }
    Ok(false)
}

fn react_to_own_revocation(conn: &Connection) -> Result<()> {
    let own_id = crate::config_store::local_system_id(conn);
    if own_id.is_empty() {
        return Ok(());
    }
    let pki = contract::config::paths::pki_dir()?;
    if apply_own_revocation(conn, &pki, &own_id)? || is_revoked(conn, &pki, &own_id) {
        pki::remove_mesh_ca_keys(&pki)?;
    }
    Ok(())
}

fn registry_applied(conn: &Connection) {
    if let Err(e) = react_to_own_revocation(conn) {
        tracing::warn!("[mesh] applied registry revocation not enforced: {e:#}");
    }
}

pub fn insert_registry_entry(e: &SecureRegistryEntry) -> Result<()> {
    crate::consistent::Consistent::<SecureRegistryEntry>::insert(e)?
        .require(format_args!("registry entry {}", e.id))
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

pub fn insert_policy_entry(e: &MeshPolicyEntry) -> Result<()> {
    crate::consistent::Consistent::<MeshPolicyEntry>::insert(e)?
        .require(format_args!("policy entry {}", e.id))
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
}
