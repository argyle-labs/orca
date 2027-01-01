use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

#[orca::object(no_schema, eq, verbatim)]
struct Seal {
    member_cert_pem: String,
    signature_b64: String,
}

pub fn local_member() -> Result<String> {
    member_in(&contract::config::paths::pki_dir()?)
}

pub fn member_in(pki: &Path) -> Result<String> {
    let cert =
        pki::read_pki_file(pki::mesh_server_cert_path(pki)).context("read mesh server cert")?;
    member_of(&cert)
}

fn member_of(cert_pem: &str) -> Result<String> {
    let chain = pki::parse_cert_chain(cert_pem)?;
    let leaf = chain
        .first()
        .context("no certificate in the mesh server cert")?;
    pki::mesh_server_identity(leaf.as_ref())?.context("the mesh server cert names no member")
}

pub fn seal_in(pki: &Path, message: &[u8]) -> Result<String> {
    let proof = pki::sign_as_member(pki, message)?;
    Ok(serde_json::to_string(&Seal {
        member_cert_pem: proof.member_cert_pem,
        signature_b64: proof.signature_b64,
    })?)
}

#[must_use]
pub fn holds(conn: &Connection, sealed_by: &str, message: &[u8], seal: &str) -> bool {
    contract::config::paths::pki_dir()
        .is_ok_and(|pki| holds_in(conn, &pki, sealed_by, message, seal))
}

#[must_use]
pub fn holds_in(
    conn: &Connection,
    pki: &Path,
    sealed_by: &str,
    message: &[u8],
    seal: &str,
) -> bool {
    let Ok(seal) = serde_json::from_str::<Seal>(seal) else {
        return false;
    };
    is_current_member(conn, pki, sealed_by)
        && known_cas(pki).into_iter().any(|ca| {
            pki::verify_member_signature(
                sealed_by,
                &pki::MemberSignature {
                    member_cert_pem: seal.member_cert_pem.clone(),
                    mesh_ca_cert_pem: ca.cert,
                    signature_b64: seal.signature_b64.clone(),
                },
                message,
            )
            .is_ok()
        })
}

fn is_current_member(conn: &Connection, pki: &Path, member: &str) -> bool {
    member_in(pki).is_ok_and(|me| me == member)
        || conn
            .query_row(
                "SELECT 1 FROM mesh_peers WHERE peer_id = ?1 AND departed_at IS NULL",
                params![member],
                |_| Ok(()),
            )
            .optional()
            .is_ok_and(|found| found.is_some())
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
