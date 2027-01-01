use std::sync::OnceLock;

use anyhow::Result;
use contract::resource::{ChangeOp, Method};
use contract::{CallerIdentity, OrcaError};
use plugin_toolkit::tool_registry::federation::federated;
use serde_json::Value;
use utils::BoxFuture;

use super::invite::{Handshake, ISSUED, close_window};
use super::link::{FederatedIdentity, Link, LinkState, SignedGrant, TrustAnchor};
use super::scope::{GrantVerb, Grantable, HomeVerb, allows};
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
    Call {
        link_id: String,
        resource: Grantable,
        verb: HomeVerb,
        user: String,
        args: Value,
    },
}

pub type Courier = fn(TrustAnchor, Frame) -> BoxFuture<'static, Result<()>>;

static COURIER: OnceLock<Courier> = OnceLock::new();

pub type Requester = fn(TrustAnchor, Frame) -> BoxFuture<'static, Result<Value>>;

static REQUESTER: OnceLock<Requester> = OnceLock::new();

pub fn set_requester(requester: Requester) {
    if REQUESTER.set(requester).is_err() {
        tracing::warn!("the federation requester is already set");
    }
}

fn no_transport() -> anyhow::Error {
    OrcaError::unavailable("federation transport is not running")
        .with_code("federation.no_transport")
        .into()
}

pub fn forward(
    mesh: String,
    resource: &'static str,
    method: Method,
    user: String,
    args: Value,
) -> BoxFuture<'static, Result<Value>> {
    Box::pin(async move {
        let resource = Grantable::parse(resource)?;
        let verb = HomeVerb::from_method(method).ok_or_else(|| {
            OrcaError::invalid(format!("{} does not go to a home mesh", method.verb()))
        })?;
        let link = registry::read(|reg| reg.by_mesh(&mesh).cloned())?.ok_or_else(|| {
            OrcaError::forbidden(format!("mesh `{mesh}` is not linked"))
                .with_code("federation.not_linked")
        })?;
        anyhow::ensure!(
            allows(link.received(), resource, GrantVerb::Call),
            OrcaError::forbidden(format!(
                "this mesh may not {} `{}` on mesh `{mesh}`",
                method.verb(),
                resource.as_str()
            ))
            .with_code("federation.not_granted")
        );
        let requester = REQUESTER.get().ok_or_else(no_transport)?;
        let frame = Frame::Call {
            link_id: link.id.clone(),
            resource,
            verb,
            user,
            args,
        };
        requester(link.remote, frame).await
    })
}

pub fn admit_call(
    link: &Link,
    user: &str,
    resource: Grantable,
    verb: HomeVerb,
) -> Result<CallerIdentity> {
    let who = FederatedIdentity {
        mesh_id: link.remote.mesh_id.clone(),
        user_id: user.to_owned(),
    };
    link.authorize(&who, resource.as_str(), verb.method())
}

pub async fn answer(frame: Frame, from_ca_fp: &str) -> Result<Value> {
    let Frame::Call {
        link_id,
        resource,
        verb,
        user,
        args,
    } = frame
    else {
        return Err(OrcaError::invalid("only a call frame has an answer").into());
    };
    let link = active_link(&link_id, from_ca_fp)?;
    let caller = admit_call(&link, &user, resource, verb)?;
    let target = federated(resource.as_str()).ok_or_else(|| {
        OrcaError::not_found(format!("`{}` is not federated here", resource.as_str()))
    })?;
    let base = crate::dispatcher::installed_ctx().ok_or_else(no_transport)?;
    (target.call)(verb.method(), args, (*base).clone().with_auth(caller)).await
}

pub fn set_courier(courier: Courier) {
    if COURIER.set(courier).is_err() {
        tracing::warn!("the federation courier is already set");
    }
}

pub async fn send(to: &TrustAnchor, frame: Frame) -> Result<()> {
    let courier = COURIER.get().ok_or_else(no_transport)?;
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
        Frame::Call { .. } => Err(OrcaError::invalid("a call frame needs `answer`").into()),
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
            let redeemed = ISSUED
                .lock()
                .map_err(|_| anyhow::anyhow!("invite ledger is poisoned"))?
                .redeem(&h.nonce, from_ca_fp, now);
            if !matches!(&redeemed, Err(e) if code_of(e) == Some("federation.wrong_anchor")) {
                close_window(&h.nonce);
            }
            redeemed?;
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
        Frame::Watch { .. } | Frame::Change { .. } | Frame::Call { .. } => Ok(()),
    })
}

fn code_of(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<OrcaError>()
        .and_then(|o| o.code.as_deref())
}
