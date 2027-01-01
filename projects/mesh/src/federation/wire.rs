use std::sync::OnceLock;

use anyhow::Result;
use contract::OrcaError;
use contract::resource::ChangeOp;
use serde_json::Value;
use utils::BoxFuture;

use super::invite::{Handshake, ISSUED};
use super::link::{Link, LinkState, SignedGrant, TrustAnchor};
use super::scope::{GrantVerb, Grantable, allows};
use super::{fill, registry, rows};

#[orca::object(
    no_schema,
    rename_all = "snake_case",
    description = "A federation frame between two linked meshes."
)]
pub enum Frame {
    Handshake(Box<Handshake>),
    Grant(Box<SignedGrant>),
    Revoke {
        link_id: String,
    },
    Watch {
        link_id: String,
        resource: Grantable,
    },
    Change {
        link_id: String,
        resource: Grantable,
        id: String,
        op: ChangeOp,
        value: Option<Value>,
    },
}

pub type Courier = fn(TrustAnchor, Frame) -> BoxFuture<'static, Result<()>>;

static COURIER: OnceLock<Courier> = OnceLock::new();

pub fn set_courier(courier: Courier) {
    if COURIER.set(courier).is_err() {
        tracing::warn!("the federation courier is already set");
    }
}

pub async fn send(to: &TrustAnchor, frame: Frame) -> Result<()> {
    let courier = COURIER.get().ok_or_else(|| {
        OrcaError::unavailable("federation transport is not running")
            .with_code("federation.no_transport")
    })?;
    courier(to.clone(), frame).await
}

fn sender_is(link: &Link, ca_fp: &str) -> Result<()> {
    if link.remote.ca_fp == ca_fp {
        return Ok(());
    }
    Err(
        OrcaError::forbidden("the frame did not arrive over this link's trust anchor")
            .with_code("federation.wrong_anchor")
            .into(),
    )
}

fn active_link(link_id: &str, from_ca_fp: &str) -> Result<Link> {
    let link = registry::read(|reg| reg.get(link_id).cloned())??;
    sender_is(&link, from_ca_fp)?;
    anyhow::ensure!(
        link.state() == LinkState::Active,
        OrcaError::forbidden(format!("link `{link_id}` is not active"))
            .with_code("federation.not_active")
    );
    Ok(link)
}

pub fn receive(frame: Frame, from_ca_fp: &str, local_mesh: &str, now: i64) -> Result<()> {
    match frame {
        Frame::Watch { link_id, resource } => {
            let link = active_link(&link_id, from_ca_fp)?;
            fill::serve(&link, resource)
        }
        Frame::Change {
            link_id,
            resource,
            id,
            op,
            value,
        } => {
            let link = active_link(&link_id, from_ca_fp)?;
            anyhow::ensure!(
                allows(link.received(), resource, GrantVerb::Read),
                OrcaError::forbidden(format!(
                    "`{}` is not granted to this mesh",
                    resource.as_str()
                ))
                .with_code("federation.not_granted")
            );
            fill::apply(&link.remote.mesh_id, resource, &id, op, value);
            Ok(())
        }
        Frame::Handshake(_) | Frame::Grant(_) | Frame::Revoke { .. } => {
            receive_link(frame, from_ca_fp, local_mesh, now)
        }
    }
}

fn receive_link(frame: Frame, from_ca_fp: &str, local_mesh: &str, now: i64) -> Result<()> {
    registry::write(|conn, reg| match frame {
        Frame::Handshake(h) => {
            anyhow::ensure!(
                h.anchor.ca_fp == from_ca_fp,
                "the handshake anchor does not match its transport"
            );
            ISSUED
                .lock()
                .map_err(|_| anyhow::anyhow!("invite ledger is poisoned"))?
                .redeem(&h.nonce, now)?;
            let Handshake {
                link_id, anchor, ..
            } = *h;
            let link = Link::new(link_id, local_mesh.to_owned(), anchor);
            rows::insert_link(conn, &link)?;
            reg.insert(link);
            Ok(())
        }
        Frame::Grant(grant) => {
            let link = reg.get_mut(&grant.body.link_id)?;
            sender_is(link, from_ca_fp)?;
            link.accept_inbound(*grant)?;
            registry::record_grant(conn, link, true)
        }
        Frame::Revoke { link_id } => {
            let link = reg.get_mut(&link_id)?;
            sender_is(link, from_ca_fp)?;
            link.revoke();
            fill::forget(&link.remote.mesh_id);
            rows::revoke(conn, &link_id)
        }
        Frame::Watch { .. } | Frame::Change { .. } => Ok(()),
    })
}
