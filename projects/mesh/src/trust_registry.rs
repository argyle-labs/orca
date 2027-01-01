use anyhow::{Context, Result};
use db::mesh as pdb;
use rusqlite::Connection;
use std::path::Path;

use db::mesh::{ca_fp, known_cas, verified_rank};

struct Signer {
    key: String,
    fp: String,
}

fn signer(pki: &Path) -> Result<Signer> {
    let key = std::fs::read_to_string(pki::mesh_ca_key_path(pki))
        .context("only a member holding the mesh CA key can sign registry records")?;
    let cert = std::fs::read_to_string(pki::mesh_ca_cert_path(pki))?;
    Ok(Signer {
        key,
        fp: ca_fp(&cert),
    })
}

fn sign(signer: &Signer, fields: &[String]) -> Result<String> {
    let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
    pki::sign_ca_record(&signer.key, &fields)
}

fn record(conn: &Connection, signer: &Signer, member_id: &str, state: &str) -> Result<()> {
    let mut entry = pdb::SecureRegistryEntry {
        id: utils::id::new(),
        member_id: member_id.to_owned(),
        state: state.to_owned(),
        ca_fp: signer.fp.clone(),
        updated_at: utils::time::now().to_rfc3339(),
        signature: String::new(),
    };
    entry.signature = sign(signer, &entry.signed_fields())?;
    pdb::insert_registry_entry(conn, &entry)
}

fn ranks(conn: &Connection, pki: &Path, member_id: &str, state: &str) -> Vec<u8> {
    let cas = known_cas(pki);
    pdb::registry_entries(conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.member_id == member_id && e.state == state)
        .filter_map(|e| verified_rank(&cas, &e.ca_fp, &e.signed_fields(), &e.signature))
        .collect()
}

pub(crate) fn is_revoked(conn: &Connection, pki: &Path, member_id: &str) -> bool {
    let newest_grant = ranks(conn, pki, member_id, pdb::SECURE_GRANTED)
        .into_iter()
        .max();
    ranks(conn, pki, member_id, pdb::SECURE_REVOKED)
        .into_iter()
        .any(|r| newest_grant.is_none_or(|g| r >= g))
}

pub(crate) fn is_registered_secure(conn: &Connection, pki: &Path, member_id: &str) -> bool {
    !ranks(conn, pki, member_id, pdb::SECURE_GRANTED).is_empty()
        && !is_revoked(conn, pki, member_id)
}

pub(crate) fn ensure_grantable(conn: &Connection, pki: &Path, member_id: &str) -> Result<()> {
    anyhow::ensure!(
        !ranks(conn, pki, member_id, pdb::SECURE_REVOKED)
            .into_iter()
            .any(|r| r == 1),
        "{member_id} was revoked under the current mesh CA; rotate the CA \
         (`orca mesh ca rotate`) before promoting it again"
    );
    Ok(())
}

pub(crate) fn grant(conn: &Connection, pki: &Path, member_id: &str) -> Result<()> {
    let signer = signer(pki)?;
    ensure_grantable(conn, pki, member_id)?;
    record(conn, &signer, member_id, pdb::SECURE_GRANTED)
}

pub(crate) fn revoke(conn: &Connection, pki: &Path, member_id: &str) -> Result<()> {
    record(conn, &signer(pki)?, member_id, pdb::SECURE_REVOKED)
}

pub(crate) fn ensure_self_registered(conn: &Connection, pki: &Path, own_id: &str) -> Result<()> {
    if pdb::get_secure(conn)?
        && pki::has_mesh_ca_key(pki)
        && !is_registered_secure(conn, pki, own_id)
        && !is_revoked(conn, pki, own_id)
    {
        grant(conn, pki, own_id)?;
    }
    Ok(())
}

pub(crate) fn apply_own_revocation(conn: &Connection, pki: &Path, own_id: &str) -> Result<bool> {
    if is_revoked(conn, pki, own_id) && pdb::get_secure(conn)? {
        pdb::set_secure(conn, false)?;
        return Ok(true);
    }
    Ok(false)
}

pub(crate) fn may_receive_ca_material(
    conn: &Connection,
    pki: &Path,
    member_id: &str,
    proved: bool,
) -> bool {
    proved && is_registered_secure(conn, pki, member_id)
}

fn react_to_own_revocation(conn: &Connection) -> Result<()> {
    let Some(own_id) = system::host_identity::try_machine_id() else {
        return Ok(());
    };
    let pki = crate::pki_dir();
    if apply_own_revocation(conn, &pki, own_id)? || is_revoked(conn, &pki, own_id) {
        pki::remove_mesh_ca_keys(&pki)?;
    }
    Ok(())
}

inventory::submit! {
    db::replicate::MergeHook {
        name: "mesh-secure-registry",
        run: react_to_own_revocation,
    }
}

pub(crate) fn resign_all(conn: &Connection, pki: &Path) -> Result<()> {
    let signer = signer(pki)?;
    let mut members: Vec<String> = pdb::registry_entries(conn)?
        .into_iter()
        .map(|e| e.member_id)
        .collect();
    members.sort();
    members.dedup();
    for m in members {
        if is_registered_secure(conn, pki, &m) {
            record(conn, &signer, &m, pdb::SECURE_GRANTED)?;
        }
    }
    if require_bound(conn, pki) {
        record_require_bound(conn, &signer)?;
    }
    Ok(())
}

pub(crate) fn require_bound(conn: &Connection, pki: &Path) -> bool {
    let cas = known_cas(pki);
    pdb::policy_entries(conn)
        .unwrap_or_default()
        .iter()
        .any(|e| {
            e.key == pdb::POLICY_REQUIRE_BOUND
                && e.value == "true"
                && verified_rank(&cas, &e.ca_fp, &e.signed_fields(), &e.signature).is_some()
        })
}

fn record_require_bound(conn: &Connection, signer: &Signer) -> Result<()> {
    record_policy(conn, signer, pdb::POLICY_REQUIRE_BOUND, "true")
}

fn record_policy(conn: &Connection, signer: &Signer, key: &str, value: &str) -> Result<()> {
    let mut entry = pdb::MeshPolicyEntry {
        id: utils::id::new(),
        key: key.to_owned(),
        value: value.to_owned(),
        ca_fp: signer.fp.clone(),
        updated_at: utils::time::now().to_rfc3339(),
        signature: String::new(),
    };
    entry.signature = sign(signer, &entry.signed_fields())?;
    pdb::insert_policy_entry(conn, &entry)
}

pub(crate) fn enable_require_bound(conn: &Connection, pki: &Path) -> Result<()> {
    let laggards = pdb::members_without_bound_envelopes(conn)?;
    anyhow::ensure!(
        laggards.is_empty(),
        "require-bound refused: these members have not advertised bound-envelope support: {}",
        laggards.join(", ")
    );
    record_require_bound(conn, &signer(pki)?)
}

pub(crate) fn set_leaf_lifetime(
    conn: &Connection,
    pki: &Path,
    lifetime: pki::leaf::LeafLifetime,
) -> Result<()> {
    record_policy(
        conn,
        &signer(pki)?,
        pdb::POLICY_LEAF_LIFETIME_HOURS,
        &lifetime.hours().to_string(),
    )
}

pub(crate) fn leaf_lifetime(conn: &Connection, pki: &Path) -> pki::leaf::LeafLifetime {
    let cas = known_cas(pki);
    pdb::policy_entries(conn)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| {
            e.key == pdb::POLICY_LEAF_LIFETIME_HOURS
                && verified_rank(&cas, &e.ca_fp, &e.signed_fields(), &e.signature).is_some()
        })
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .and_then(|e| e.value.parse().ok())
        .and_then(|hours| pki::leaf::LeafLifetime::from_hours(hours).ok())
        .unwrap_or_default()
}

pub(crate) fn record_revocation(
    conn: &Connection,
    pki: &Path,
    own_id: &str,
    revocation: &pki::revocation::Revocation,
) -> Result<()> {
    let signer = signer(pki)?;
    ensure_self_registered(conn, pki, own_id)?;
    let mut entry = pdb::RevocationEntry {
        id: utils::id::new(),
        serial: revocation.serial.clone(),
        subject: revocation.subject.clone(),
        issued_before: revocation.issued_before,
        expires_at: revocation.expires_at,
        signer_id: own_id.to_owned(),
        ca_fp: signer.fp.clone(),
        revoked_at: utils::time::now().to_rfc3339(),
        signature: String::new(),
    };
    entry.signature = sign(&signer, &entry.signed_fields())?;
    pdb::insert_revocation(conn, &entry)
}

pub(crate) fn verified_revocations(
    conn: &Connection,
    pki: &Path,
) -> Result<Vec<pki::revocation::Revocation>> {
    let cas = known_cas(pki);
    Ok(pdb::revocation_entries(conn)?
        .into_iter()
        .filter(|e| {
            verified_rank(&cas, &e.ca_fp, &e.signed_fields(), &e.signature).is_some()
                && is_registered_secure(conn, pki, &e.signer_id)
        })
        .map(|e| e.revocation())
        .collect())
}

pub(crate) fn unbound_allowed(conn: &Connection, pki: &Path, peer_id: &str) -> bool {
    !require_bound(conn, pki) && !pdb::advertises_bound_envelopes(conn, peer_id).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Connection, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path().join("pki");
        std::fs::create_dir_all(&pki).unwrap();
        pki::init_mesh_ca(&pki, "holder").unwrap();
        let conn = db::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        (dir, conn, pki)
    }

    #[test]
    fn a_demoted_holder_that_kept_its_key_is_excluded() {
        let (_d, c, pki) = fixture();
        grant(&c, &pki, "m1").unwrap();
        assert!(may_receive_ca_material(&c, &pki, "m1", true));
        revoke(&c, &pki, "m1").unwrap();
        assert!(!may_receive_ca_material(&c, &pki, "m1", true));
        assert!(is_revoked(&c, &pki, "m1"));
    }

    #[test]
    fn a_revoked_holder_cannot_re_grant_itself_with_the_key_it_kept() {
        let (_d, c, pki) = fixture();
        grant(&c, &pki, "m1").unwrap();
        revoke(&c, &pki, "m1").unwrap();
        record(&c, &signer(&pki).unwrap(), "m1", pdb::SECURE_GRANTED).unwrap();
        assert!(!is_registered_secure(&c, &pki, "m1"));
        let err = grant(&c, &pki, "m1").unwrap_err();
        assert!(err.to_string().contains("rotate"), "{err}");
    }

    #[test]
    fn rotation_lifts_a_revocation_only_for_a_new_grant() {
        let (_d, c, pki) = fixture();
        grant(&c, &pki, "m1").unwrap();
        grant(&c, &pki, "m2").unwrap();
        revoke(&c, &pki, "m1").unwrap();
        pki::rotate_mesh_ca(&pki).unwrap();
        resign_all(&c, &pki).unwrap();
        pki::drop_mesh_ca_previous(&pki).unwrap();
        assert!(is_registered_secure(&c, &pki, "m2"));
        assert!(!is_registered_secure(&c, &pki, "m1"));
        grant(&c, &pki, "m1").unwrap();
        assert!(is_registered_secure(&c, &pki, "m1"));
    }

    #[test]
    fn a_revoked_member_demotes_itself_and_a_holder_self_registers() {
        let (_d, c, pki) = fixture();
        pdb::set_secure(&c, true).unwrap();
        ensure_self_registered(&c, &pki, "me").unwrap();
        assert!(is_registered_secure(&c, &pki, "me"));
        assert!(!apply_own_revocation(&c, &pki, "me").unwrap());
        revoke(&c, &pki, "me").unwrap();
        assert!(apply_own_revocation(&c, &pki, "me").unwrap());
        assert!(!pdb::get_secure(&c).unwrap());
    }

    fn merged(
        conn: &Connection,
        rows: Vec<pdb::SecureRegistryEntry>,
    ) -> Vec<pdb::SecureRegistryEntry> {
        db::replicate::merge_bundle(
            conn,
            [(
                "mesh_secure_registry".to_owned(),
                serde_json::to_value(rows).unwrap(),
            )]
            .into(),
        )
        .unwrap();
        pdb::registry_entries(conn).unwrap()
    }

    fn signed_by_mesh(pki: &Path, e: &pdb::SecureRegistryEntry) -> bool {
        verified_rank(&known_cas(pki), &e.ca_fp, &e.signed_fields(), &e.signature).is_some()
    }

    fn pinned_mesh() -> (std::path::PathBuf, tempfile::TempDir, std::path::PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let guard = system::test_env::fresh_home();
        let pki = crate::pki_dir();
        pki::init_mesh_ca(&pki, "holder").unwrap();
        (guard, home, pki)
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_replicated_registry_row_must_verify_against_the_mesh_ca() {
        let (_g, _home, pki) = pinned_mesh();
        let (_d, source, _) = fixture();
        let (_d2, c, _) = fixture();
        grant(&source, &pki, "m1").unwrap();
        grant(&source, &pki, "m2").unwrap();
        let rogue = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(rogue.path(), "rogue").unwrap();
        grant(&source, rogue.path(), "m3").unwrap();
        let mut rows = pdb::registry_entries(&source).unwrap();
        let good = rows.iter().find(|e| e.member_id == "m1").unwrap().clone();
        rows.iter_mut()
            .find(|e| e.member_id == "m2")
            .unwrap()
            .member_id = "m4".into();
        assert_eq!(merged(&c, rows), vec![good]);
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_replicated_registry_row_is_never_rewritten() {
        let (_g, _home, pki) = pinned_mesh();
        let (_d, source, _) = fixture();
        let (_d2, c, _) = fixture();
        revoke(&source, &pki, "m1").unwrap();
        let original = pdb::registry_entries(&source).unwrap();
        assert_eq!(merged(&c, original.clone()), original);
        let mut rewrite = original[0].clone();
        rewrite.state = pdb::SECURE_GRANTED.into();
        rewrite.updated_at =
            utils::time::Timestamp::from_unix_seconds(utils::time::now().unix_seconds() + 5)
                .unwrap()
                .to_rfc3339();
        rewrite.signature = sign(&signer(&pki).unwrap(), &rewrite.signed_fields()).unwrap();
        assert!(signed_by_mesh(&pki, &rewrite));
        assert_eq!(merged(&c, vec![rewrite]), original);
    }

    #[test]
    fn an_unregistered_or_unproven_member_is_excluded() {
        let (_d, c, pki) = fixture();
        assert!(!may_receive_ca_material(&c, &pki, "m1", true));
        grant(&c, &pki, "m1").unwrap();
        assert!(!may_receive_ca_material(&c, &pki, "m1", false));
    }

    #[test]
    fn a_registry_record_not_signed_by_the_mesh_ca_is_ignored() {
        let (_d, c, pki) = fixture();
        let other = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(other.path(), "rogue").unwrap();
        grant(&c, other.path(), "m1").unwrap();
        assert!(!is_registered_secure(&c, &pki, "m1"));
    }

    #[test]
    fn require_bound_needs_every_member_and_a_ca_signature() {
        let (_d, c, pki) = fixture();
        let id = "019f0000-0000-7000-8000-000000000001";
        pdb::upsert_peer(
            &c,
            pdb::PeerEndpoint {
                peer_id: id,
                hostname: "a",
                addr: "10.0.0.1",
                port: 1,
            },
            None,
            "",
        )
        .unwrap();
        assert!(unbound_allowed(&c, &pki, id));
        let err = enable_require_bound(&c, &pki).unwrap_err();
        assert!(err.to_string().contains(id), "{err}");
        pdb::mark_bound_envelopes(&c, id).unwrap();
        assert!(!unbound_allowed(&c, &pki, id));
        enable_require_bound(&c, &pki).unwrap();
        assert!(require_bound(&c, &pki));
        let other = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(other.path(), "rogue").unwrap();
        assert!(!require_bound(&c, other.path()));
        pki::rotate_mesh_ca(&pki).unwrap();
        resign_all(&c, &pki).unwrap();
        pki::drop_mesh_ca_previous(&pki).unwrap();
        assert!(require_bound(&c, &pki));
    }
}
