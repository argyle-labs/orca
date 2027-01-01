use std::sync::OnceLock;

use anyhow::Result;
use contract::OrcaError;
use utils::BoxFuture;

use super::invite::{Handshake, ISSUED};
use super::link::{Link, SignedGrant, TrustAnchor};
use super::{registry, rows};

#[orca::object(
    no_schema,
    rename_all = "snake_case",
    description = "A federation frame between two linked meshes."
)]
pub enum Frame {
    Handshake(Handshake),
    Grant(SignedGrant),
    Revoke { link_id: String },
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

pub fn receive(frame: Frame, from_ca_fp: &str, local_mesh: &str, now: i64) -> Result<()> {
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
            let link = Link::new(h.link_id, local_mesh.to_owned(), h.anchor);
            rows::insert_link(conn, &link)?;
            reg.insert(link);
            Ok(())
        }
        Frame::Grant(grant) => {
            let link = reg.get_mut(&grant.body.link_id)?;
            sender_is(link, from_ca_fp)?;
            link.accept_inbound(grant)?;
            registry::record_grant(conn, link, true)
        }
        Frame::Revoke { link_id } => {
            let link = reg.get_mut(&link_id)?;
            sender_is(link, from_ca_fp)?;
            link.revoke();
            super::forget_remote(&link.remote.mesh_id);
            rows::revoke(conn, &link_id)
        }
    })
}
