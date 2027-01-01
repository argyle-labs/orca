use anyhow::Result;
use db::mesh::row_seal::{MeshCa, known_cas, verified_rank};
use db::table::{SqlValue, Table};
use rusqlite::Connection;
use std::path::Path;

pub const SECURE_GRANTED: &str = "granted";
pub const SECURE_REVOKED: &str = "revoked";
pub const POLICY_REQUIRE_BOUND: &str = "require_bound_envelopes";
pub const POLICY_LEAF_LIFETIME_HOURS: &str = "leaf_lifetime_hours";
pub const POLICY_MAX_OFFLINE_DAYS: &str = "max_offline_days";

#[orca::object(
    table = "mesh_secure_registry",
    replicate(
        crate = ::orca,
        table = "mesh_secure_registry",
        pk = "id",
        lww = "updated_at",
        immutable = "true",
        verify = verify_registry_row
    )
)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SecureRegistryEntry {
    #[orca(key)]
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
    table = "mesh_policy",
    replicate(
        crate = ::orca,
        table = "mesh_policy",
        pk = "id",
        lww = "updated_at",
        immutable = "true",
        verify = verify_policy_row
    )
)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MeshPolicyEntry {
    #[orca(key)]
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

#[orca::object(
    table = "mesh_revocations",
    replicate(
        crate = ::orca,
        table = "mesh_revocations",
        pk = "id",
        lww = "revoked_at",
        immutable = "true",
        ca_signed = "true",
        immutable_fields = "serial,subject,identity_fp,issued_before,expires_at,signer_id,ca_fp",
        on_apply = revocations_merged
    )
)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RevocationEntry {
    #[orca(key)]
    pub id: String,
    pub serial: Option<String>,
    pub subject: Option<String>,
    pub identity_fp: Option<String>,
    pub issued_before: i64,
    pub expires_at: i64,
    pub signer_id: String,
    pub ca_fp: String,
    pub revoked_at: String,
    pub signature: String,
}

impl RevocationEntry {
    #[must_use]
    pub fn signed_fields(&self) -> [String; 8] {
        [
            "orca-mesh-revocation-v1".into(),
            self.id.clone(),
            self.serial.clone().unwrap_or_default(),
            self.subject.clone().unwrap_or_default(),
            self.identity_fp.clone().unwrap_or_default(),
            self.issued_before.to_string(),
            self.expires_at.to_string(),
            self.signer_id.clone(),
        ]
    }

    #[must_use]
    pub fn ca_signature_holds(&self, _: &Connection) -> bool {
        contract::config::paths::pki_dir().is_ok_and(|pki| self.verifies(&known_cas(&pki), &pki))
    }

    fn verifies(&self, cas: &[MeshCa], pki: &Path) -> bool {
        verified_rank(cas, &self.ca_fp, &self.signed_fields(), &self.signature).is_some()
            && is_registered_secure(pki, &self.signer_id)
    }

    #[must_use]
    pub fn revocation(&self) -> pki::revocation::Revocation {
        pki::revocation::Revocation {
            serial: self.serial.clone(),
            subject: self.subject.clone(),
            identity_fp: self.identity_fp.clone(),
            issued_before: self.issued_before,
            expires_at: self.expires_at,
        }
    }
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

#[must_use]
pub fn ranks(pki: &Path, member_id: &str, state: &str) -> Vec<u8> {
    let cas = known_cas(pki);
    registry_entries()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.member_id == member_id && e.state == state)
        .filter_map(|e| verified_rank(&cas, &e.ca_fp, &e.signed_fields(), &e.signature))
        .collect()
}

#[must_use]
pub fn is_revoked(pki: &Path, member_id: &str) -> bool {
    let newest_grant = ranks(pki, member_id, SECURE_GRANTED).into_iter().max();
    ranks(pki, member_id, SECURE_REVOKED)
        .into_iter()
        .any(|r| newest_grant.is_none_or(|g| r >= g))
}

#[must_use]
pub fn is_registered_secure(pki: &Path, member_id: &str) -> bool {
    !ranks(pki, member_id, SECURE_GRANTED).is_empty() && !is_revoked(pki, member_id)
}

pub fn insert_registry_entry(e: &SecureRegistryEntry) -> Result<()> {
    Table::<SecureRegistryEntry>::insert(e)
}

pub fn registry_entries() -> Result<Vec<SecureRegistryEntry>> {
    Table::<SecureRegistryEntry>::all()
}

pub fn insert_policy_entry(e: &MeshPolicyEntry) -> Result<()> {
    Table::<MeshPolicyEntry>::insert(e)
}

pub fn policy_entries() -> Result<Vec<MeshPolicyEntry>> {
    Table::<MeshPolicyEntry>::all()
}

pub fn insert_revocation(e: &RevocationEntry) -> Result<()> {
    Table::<RevocationEntry>::insert(e)
}

pub fn revocation_entries() -> Result<Vec<RevocationEntry>> {
    Table::<RevocationEntry>::all()
}

pub fn prune_revocations(now: i64) -> Result<usize> {
    Table::<RevocationEntry>::delete_below("expires_at", SqlValue::Integer(now))
}

pub fn verified_revocations(pki: &Path) -> Result<Vec<pki::revocation::Revocation>> {
    let cas = known_cas(pki);
    Ok(revocation_entries()?
        .into_iter()
        .filter(|e| e.verifies(&cas, pki))
        .map(|e| e.revocation())
        .collect())
}

pub fn apply_revocations(pki: &Path, now: i64) -> Result<()> {
    prune_revocations(now)?;
    let set = pki::revocation::unexpired(verified_revocations(pki)?, now);
    if set != pki::revocation::read_revocations(pki) {
        pki::revocation::write_revocations(pki, &set)?;
    }
    pki::revocation::install(set);
    Ok(())
}

fn revocations_merged(_: &Connection) {
    let applied = contract::config::paths::pki_dir()
        .and_then(|pki| apply_revocations(&pki, utils::time::now().unix_seconds()));
    if let Err(e) = applied {
        tracing::warn!("[mesh] merged revocations not applied: {e:#}");
    }
}
