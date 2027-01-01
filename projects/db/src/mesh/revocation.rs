use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

use super::{MeshCa, is_registered_secure, known_cas, verified_rank};

const TABLE: &str = "mesh_revocations";

const SQL: &str = "CREATE TABLE IF NOT EXISTS mesh_revocations (
    id            TEXT PRIMARY KEY,
    serial        TEXT,
    subject       TEXT,
    identity_fp   TEXT,
    issued_before INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    signer_id     TEXT NOT NULL,
    ca_fp         TEXT NOT NULL,
    revoked_at    TEXT NOT NULL,
    signature     TEXT NOT NULL
)";

inventory::submit! {
    orca::SchemaFragment { name: TABLE, sql: SQL }
}

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
    crate = ::orca,
    tier = "consistent",
    table = "mesh_revocations",
    on_apply = revocations_merged,
    verify = ca_signed,
    delete = "append_only",
    expires = "expires_at"
),
)]
#[derive(orca::SqlRow)]
#[sql(table = "mesh_revocations", key = "id")]
pub struct RevocationEntry {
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
    pub fn ca_signature_holds(&self, conn: &Connection) -> bool {
        contract::config::paths::pki_dir()
            .is_ok_and(|pki| self.verifies(conn, &known_cas(&pki), &pki))
    }

    fn verifies(&self, conn: &Connection, cas: &[MeshCa], pki: &Path) -> bool {
        verified_rank(cas, &self.ca_fp, &self.signed_fields(), &self.signature).is_some()
            && is_registered_secure(conn, pki, &self.signer_id)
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

pub fn insert_revocation(e: &RevocationEntry) -> Result<()> {
    crate::consistent::Consistent::<RevocationEntry>::insert(e)?
        .require(format_args!("revocation {}", e.id))
}

pub fn revocation_entries(conn: &Connection) -> Result<Vec<RevocationEntry>> {
    conn.prepare(
        "SELECT id, serial, subject, identity_fp, issued_before, expires_at, signer_id, ca_fp,
                revoked_at, signature
         FROM mesh_revocations",
    )?
    .query_map([], |r| {
        Ok(RevocationEntry {
            id: r.get(0)?,
            serial: r.get(1)?,
            subject: r.get(2)?,
            identity_fp: r.get(3)?,
            issued_before: r.get(4)?,
            expires_at: r.get(5)?,
            signer_id: r.get(6)?,
            ca_fp: r.get(7)?,
            revoked_at: r.get(8)?,
            signature: r.get(9)?,
        })
    })?
    .collect::<rusqlite::Result<_>>()
    .map_err(Into::into)
}

pub fn prune_revocations(before: i64) -> Result<()> {
    crate::consistent::Consistent::<RevocationEntry>::prune_expired(before)?
        .require("expired revocation pruning")
}

pub fn verified_revocations(
    conn: &Connection,
    pki: &Path,
) -> Result<Vec<pki::revocation::Revocation>> {
    let cas = known_cas(pki);
    Ok(revocation_entries(conn)?
        .into_iter()
        .filter(|e| e.verifies(conn, &cas, pki))
        .map(|e| e.revocation())
        .collect())
}

pub fn apply_revocations(conn: &Connection, pki: &Path, now: i64) -> Result<()> {
    let set = pki::revocation::unexpired(verified_revocations(conn, pki)?, now);
    if set != pki::revocation::read_revocations(pki) {
        pki::revocation::write_revocations(pki, &set)?;
    }
    pki::revocation::install(set);
    Ok(())
}

fn ca_signed(conn: &Connection, _: Option<&RevocationEntry>, row: &RevocationEntry) -> bool {
    row.ca_signature_holds(conn)
}

fn revocations_merged(conn: &Connection) {
    let applied = contract::config::paths::pki_dir()
        .and_then(|pki| apply_revocations(conn, &pki, utils::time::now().unix_seconds()));
    if let Err(e) = applied {
        tracing::warn!("[mesh] merged revocations not applied: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, expires_at: i64) -> RevocationEntry {
        RevocationEntry {
            id: id.to_owned(),
            serial: Some("0a".to_owned()),
            subject: None,
            identity_fp: None,
            issued_before: 1,
            expires_at,
            signer_id: "holder".to_owned(),
            ca_fp: "fp".to_owned(),
            revoked_at: "2026-12-31T00:00:00Z".to_owned(),
            signature: "sig".to_owned(),
        }
    }

    fn in_db(test: impl FnOnce(&Connection)) {
        crate::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        let conn = crate::open_unencrypted(&path).unwrap();
        crate::with_thread_db_path(&path, || test(&conn));
    }

    #[test]
    fn a_revocation_is_never_deleted() {
        in_db(|conn| {
            for e in [entry("old", 100), entry("live", 300)] {
                conn.execute(
                    "INSERT INTO mesh_revocations (id, serial, subject, identity_fp, issued_before, expires_at, signer_id, ca_fp, revoked_at, signature)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    rusqlite::params![e.id, e.serial, e.subject, e.identity_fp, e.issued_before, e.expires_at, e.signer_id, e.ca_fp, e.revoked_at, e.signature],
                )
                .unwrap();
            }
            assert_eq!(
                crate::consistent::Consistent::<RevocationEntry>::delete(&"old").unwrap(),
                crate::consistent::WriteOutcome::Rejected
            );
            assert_eq!(
                revocation_entries(conn).unwrap(),
                vec![entry("old", 100), entry("live", 300)]
            );
        });
    }

    #[test]
    fn pruning_removes_only_revocations_whose_leaf_has_expired() {
        in_db(|conn| {
            for e in [entry("old", 100), entry("edge", 200), entry("live", 300)] {
                conn.execute(
                    "INSERT INTO mesh_revocations (id, serial, subject, identity_fp, issued_before, expires_at, signer_id, ca_fp, revoked_at, signature)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    rusqlite::params![e.id, e.serial, e.subject, e.identity_fp, e.issued_before, e.expires_at, e.signer_id, e.ca_fp, e.revoked_at, e.signature],
                )
                .unwrap();
            }
            prune_revocations(200).unwrap();
            assert_eq!(
                revocation_entries(conn).unwrap(),
                vec![entry("edge", 200), entry("live", 300)]
            );
        });
    }

    #[test]
    fn the_leader_refuses_a_prune_ahead_of_its_clock() {
        let conn = crate::testing::test_conn().unwrap();
        let tables = crate::consistent::ConsistentTables::registered();
        let prune = |before: i64| crate::consistent::TableOp {
            table: "mesh_revocations".to_owned(),
            op: crate::consistent::RowOp::PruneExpired { before },
        };
        let now = utils::time::now_secs_since_epoch();
        assert!(tables.validate(&conn, &prune(now - 1)).is_ok());
        assert!(tables.validate(&conn, &prune(now + 3_600)).is_err());
    }

    #[test]
    fn a_revocation_without_a_ca_signature_is_refused_at_apply() {
        in_db(|conn| {
            assert!(insert_revocation(&entry("r", 100)).is_err());
            assert!(revocation_entries(conn).unwrap().is_empty());
        });
    }
}
