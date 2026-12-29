use anyhow::Result;
use rusqlite::{Connection, params};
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
