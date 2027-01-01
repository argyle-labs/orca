use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, params};

use super::link::{Link, SignedGrant, TrustAnchor};

pub const LINKS: &str = "federation_links";
pub const GRANTS: &str = "federation_grants";

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
    crate = ::orca,
    table = "federation_links",
    pk = "id",
    lww = "updated_at",
    signed = "true",
    immutable = "true",
    immutable_fields = "local_mesh,anchor,created_at",
    peer_writable = "revoked_at",
),
)]
pub struct LinkRow {
    pub id: String,
    pub local_mesh: String,
    pub anchor: String,
    pub created_at: String,
    pub revoked_at: Option<String>,
    pub updated_at: String,
    pub sealed_by: String,
    pub sealed_at: String,
    pub seal: String,
}

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
    crate = ::orca,
    table = "federation_grants",
    pk = "id",
    lww = "updated_at",
    signed = "true",
    immutable = "true",
    immutable_fields = "link_id,inbound,signed_grant",
    peer_writable = "revoked_at",
    verify = verify_grant_row
),
)]
pub struct GrantRow {
    pub id: String,
    pub link_id: String,
    pub inbound: bool,
    pub signed_grant: String,
    pub revoked_at: Option<String>,
    pub updated_at: String,
    pub sealed_by: String,
    pub sealed_at: String,
    pub seal: String,
}

fn verify_grant_row(_: &Connection, row: &GrantRow) -> bool {
    serde_json::from_str::<SignedGrant>(&row.signed_grant).is_ok_and(|g| {
        pki::verify_envelope::<super::link::GrantBody>(&g.envelope)
            .is_ok_and(|(body, _)| body == g.body)
    })
}

fn now() -> String {
    utils::time::now().to_rfc3339()
}

pub fn insert_link(conn: &Connection, link: &Link) -> Result<()> {
    insert_link_in(conn, &contract::config::paths::pki_dir()?, link)
}

pub(crate) fn insert_link_in(conn: &Connection, pki: &Path, link: &Link) -> Result<()> {
    let stamp = now();
    let row = sealed_link(
        pki,
        LinkRow {
            id: link.id.clone(),
            local_mesh: link.local_mesh.clone(),
            anchor: serde_json::to_string(&link.remote)?,
            created_at: stamp.clone(),
            revoked_at: None,
            updated_at: stamp.clone(),
            sealed_by: String::new(),
            sealed_at: stamp,
            seal: String::new(),
        },
    )?;
    conn.execute(
        "INSERT INTO federation_links (id, local_mesh, anchor, created_at, revoked_at, updated_at, sealed_by, sealed_at, seal)
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
        params![
            row.id,
            row.local_mesh,
            row.anchor,
            row.created_at,
            row.updated_at,
            row.sealed_by,
            row.sealed_at,
            row.seal
        ],
    )?;
    db::replicate::notify_write(LINKS);
    Ok(())
}

pub(crate) fn sealed_link(pki: &Path, mut row: LinkRow) -> Result<LinkRow> {
    row.sealed_by = db::mesh::row_seal::member_in(pki)?;
    row.seal = db::mesh::row_seal::seal_in(pki, &row.replicate_seal_message()?)?;
    Ok(row)
}

pub(crate) fn sealed_grant(pki: &Path, mut row: GrantRow) -> Result<GrantRow> {
    row.sealed_by = db::mesh::row_seal::member_in(pki)?;
    row.seal = db::mesh::row_seal::seal_in(pki, &row.replicate_seal_message()?)?;
    Ok(row)
}

pub fn insert_grant(
    conn: &Connection,
    link_id: &str,
    inbound: bool,
    grant: &SignedGrant,
) -> Result<()> {
    insert_grant_in(
        conn,
        &contract::config::paths::pki_dir()?,
        link_id,
        inbound,
        grant,
    )
}

pub(crate) fn insert_grant_in(
    conn: &Connection,
    pki: &Path,
    link_id: &str,
    inbound: bool,
    grant: &SignedGrant,
) -> Result<()> {
    let stamp = now();
    let row = sealed_grant(
        pki,
        GrantRow {
            id: utils::id::new(),
            link_id: link_id.to_owned(),
            inbound,
            signed_grant: serde_json::to_string(grant)?,
            revoked_at: None,
            updated_at: stamp.clone(),
            sealed_by: String::new(),
            sealed_at: stamp.clone(),
            seal: String::new(),
        },
    )?;
    conn.execute(
        "UPDATE federation_grants SET revoked_at = ?3, updated_at = ?3
         WHERE link_id = ?1 AND inbound = ?2 AND revoked_at IS NULL",
        params![link_id, inbound, stamp],
    )?;
    conn.execute(
        "INSERT INTO federation_grants (id, link_id, inbound, signed_grant, revoked_at, updated_at, sealed_by, sealed_at, seal)
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
        params![
            row.id,
            row.link_id,
            row.inbound,
            row.signed_grant,
            row.updated_at,
            row.sealed_by,
            row.sealed_at,
            row.seal
        ],
    )?;
    db::replicate::notify_write(GRANTS);
    Ok(())
}

pub fn revoke(conn: &Connection, link_id: &str) -> Result<()> {
    let stamp = now();
    conn.execute(
        "UPDATE federation_links SET revoked_at = ?2, updated_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        params![link_id, stamp],
    )?;
    conn.execute(
        "UPDATE federation_grants SET revoked_at = ?2, updated_at = ?2 WHERE link_id = ?1 AND revoked_at IS NULL",
        params![link_id, stamp],
    )?;
    db::replicate::notify_write(LINKS);
    db::replicate::notify_write(GRANTS);
    Ok(())
}

fn live_grant(conn: &Connection, link_id: &str, inbound: bool) -> Result<Option<SignedGrant>> {
    let mut stmt = conn.prepare(
        "SELECT signed_grant FROM federation_grants
         WHERE link_id = ?1 AND inbound = ?2 AND revoked_at IS NULL
         ORDER BY updated_at DESC LIMIT 1",
    )?;
    let mut rows = stmt.query(params![link_id, inbound])?;
    rows.next()?
        .map(|r| Ok(serde_json::from_str(&r.get::<_, String>(0)?)?))
        .transpose()
}

pub fn links(conn: &Connection) -> Result<Vec<Link>> {
    let heads = conn
        .prepare("SELECT id, local_mesh, anchor, revoked_at FROM federation_links")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    heads
        .into_iter()
        .map(|(id, local_mesh, anchor, revoked_at)| {
            let remote: TrustAnchor = serde_json::from_str(&anchor)?;
            let inbound = live_grant(conn, &id, true)?.filter(|g| g.verify(&remote).is_ok());
            Ok(Link {
                outbound: live_grant(conn, &id, false)?,
                inbound,
                revoked: revoked_at.is_some(),
                id,
                local_mesh,
                remote,
            })
        })
        .collect()
}
