use std::path::Path;

use anyhow::Result;
use db::consistent::Consistent;
use rusqlite::Connection;

use super::link::{Link, SignedGrant, TrustAnchor};

pub const LINKS: &str = "federation_links";
pub const GRANTS: &str = "federation_grants";

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(
    crate = ::orca,
    tier = "consistent",
    table = "federation_links",
    mutable = "revoked_at,updated_at",
    on_apply = links_applied,
    verify = link_sealed,
    delete = "sealed_tombstone",
),
)]
#[derive(orca::SqlRow)]
#[sql(table = "federation_links", key = "id")]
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
    tier = "consistent",
    table = "federation_grants",
    mutable = "revoked_at,updated_at",
    on_apply = grants_applied,
    verify = grant_sealed,
    delete = "sealed_tombstone",
),
)]
#[derive(orca::SqlRow)]
#[sql(table = "federation_grants", key = "id")]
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

fn links_applied(_: &Connection) {
    db::replicate::notify_write(LINKS);
}

fn grants_applied(_: &Connection) {
    db::replicate::notify_write(GRANTS);
}

fn now() -> String {
    utils::time::now().to_rfc3339()
}

impl LinkRow {
    fn seal_message(&self) -> Result<Vec<u8>> {
        orca::replicate_table::seal_message(
            LINKS,
            &[
                ("id", serde_json::to_value(&self.id)?),
                ("local_mesh", serde_json::to_value(&self.local_mesh)?),
                ("anchor", serde_json::to_value(&self.anchor)?),
                ("created_at", serde_json::to_value(&self.created_at)?),
            ],
            &self.sealed_by,
            &self.sealed_at,
        )
    }
}

impl GrantRow {
    fn seal_message(&self) -> Result<Vec<u8>> {
        orca::replicate_table::seal_message(
            GRANTS,
            &[
                ("id", serde_json::to_value(&self.id)?),
                ("link_id", serde_json::to_value(&self.link_id)?),
                ("inbound", serde_json::to_value(self.inbound)?),
                ("signed_grant", serde_json::to_value(&self.signed_grant)?),
            ],
            &self.sealed_by,
            &self.sealed_at,
        )
    }
}

fn seal_holds(conn: &Connection, message: Result<Vec<u8>>, sealed_by: &str, seal: &str) -> bool {
    message.is_ok_and(|message| orca::replicate_table::seal_holds(conn, sealed_by, &message, seal))
}

fn link_sealed(conn: &Connection, _: Option<&LinkRow>, row: &LinkRow) -> bool {
    seal_holds(conn, row.seal_message(), &row.sealed_by, &row.seal)
}

fn grant_sealed(conn: &Connection, _: Option<&GrantRow>, row: &GrantRow) -> bool {
    seal_holds(conn, row.seal_message(), &row.sealed_by, &row.seal)
        && serde_json::from_str::<SignedGrant>(&row.signed_grant).is_ok_and(|g| {
            pki::verify_envelope::<super::link::GrantBody>(&g.envelope)
                .is_ok_and(|(body, _)| body == g.body)
        })
}

pub(crate) fn sealed_link(pki: &Path, mut row: LinkRow) -> Result<LinkRow> {
    row.sealed_by = db::mesh::row_seal::member_in(pki)?;
    row.seal = db::mesh::row_seal::seal_in(pki, &row.seal_message()?)?;
    Ok(row)
}

pub(crate) fn sealed_grant(pki: &Path, mut row: GrantRow) -> Result<GrantRow> {
    row.sealed_by = db::mesh::row_seal::member_in(pki)?;
    row.seal = db::mesh::row_seal::seal_in(pki, &row.seal_message()?)?;
    Ok(row)
}

fn grants_of(link_id: &str) -> Result<Vec<GrantRow>> {
    Consistent::<GrantRow>::matching(&[("link_id", db::table::value(link_id)?)])
}

fn revoked(mut grant: GrantRow, stamp: &str) -> GrantRow {
    grant.revoked_at = Some(stamp.to_owned());
    stamp.clone_into(&mut grant.updated_at);
    grant
}

pub fn insert_link(link: &Link) -> Result<()> {
    let stamp = now();
    let row = sealed_link(
        &contract::config::paths::pki_dir()?,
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
    Consistent::<LinkRow>::insert(&row)?;
    Ok(())
}

pub fn insert_grant(link_id: &str, inbound: bool, grant: &SignedGrant) -> Result<()> {
    let stamp = now();
    let superseded = grants_of(link_id)?
        .into_iter()
        .filter(|g| g.inbound == inbound && g.revoked_at.is_none());
    let row = sealed_grant(
        &contract::config::paths::pki_dir()?,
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
    db::consistent::transaction(|batch| {
        for old in superseded {
            batch.update(&revoked(old, &stamp))?;
        }
        batch.insert(&row)
    })?;
    Ok(())
}

pub fn revoke(link_id: &str) -> Result<()> {
    let stamp = now();
    let link = Consistent::<LinkRow>::get(&link_id)?.filter(|l| l.revoked_at.is_none());
    let live = grants_of(link_id)?
        .into_iter()
        .filter(|g| g.revoked_at.is_none());
    db::consistent::transaction(|batch| {
        if let Some(mut link) = link {
            link.revoked_at = Some(stamp.clone());
            link.updated_at.clone_from(&stamp);
            batch.update(&link)?;
        }
        for grant in live {
            batch.update(&revoked(grant, &stamp))?;
        }
        Ok(())
    })?;
    Ok(())
}

fn live_grant(grants: &[GrantRow], inbound: bool) -> Result<Option<SignedGrant>> {
    grants
        .iter()
        .filter(|g| g.inbound == inbound && g.revoked_at.is_none())
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .map(|g| Ok(serde_json::from_str(&g.signed_grant)?))
        .transpose()
}

pub fn links() -> Result<Vec<Link>> {
    Consistent::<LinkRow>::all()?
        .into_iter()
        .map(|row| {
            let remote: TrustAnchor = serde_json::from_str(&row.anchor)?;
            let grants = grants_of(&row.id)?;
            let inbound = live_grant(&grants, true)?.filter(|g| g.verify(&remote).is_ok());
            Ok(Link {
                outbound: live_grant(&grants, false)?,
                inbound,
                revoked: row.revoked_at.is_some(),
                id: row.id,
                local_mesh: row.local_mesh,
                remote,
            })
        })
        .collect()
}
