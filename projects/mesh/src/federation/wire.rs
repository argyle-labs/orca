use std::sync::OnceLock;
use utils::json::JsonRpcValue;

use anyhow::Result;
use contract::resource::Method;
use contract::{CallerIdentity, OrcaError};
use plugin_toolkit::tool_registry::federation::federated;
use utils::BoxFuture;

use super::invite::{FederationHandshake, ISSUED, close_window};
use super::link::{FederatedIdentity, Link, LinkState, SignedGrant, TrustAnchor};
use super::scope::{GrantVerb, Grantable, HomeVerb, allows};
use super::unified::FederatedChange;
use super::{fill, registry, rows};

#[orca::object(no_schema, rename_all = "snake_case")]
pub enum FederationFrame {
    Handshake(Box<FederationHandshake>),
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
        change: FederatedChange,
    },
    Call {
        link_id: String,
        resource: Grantable,
        verb: HomeVerb,
        user: String,
        args: JsonRpcValue,
    },
}

pub type Courier = fn(TrustAnchor, FederationFrame) -> BoxFuture<'static, Result<()>>;

static COURIER: OnceLock<Courier> = OnceLock::new();

pub type FederationRequester =
    fn(TrustAnchor, FederationFrame) -> BoxFuture<'static, Result<JsonRpcValue>>;

static REQUESTER: OnceLock<FederationRequester> = OnceLock::new();

pub fn set_requester(requester: FederationRequester) {
    if REQUESTER.set(requester).is_err() {
        tracing::warn!("the federation requester is already set");
    }
}

fn no_transport() -> anyhow::Error {
    OrcaError::unavailable("federation transport is not running")
        .with_code("federation.no_transport")
        .into()
}

#[must_use]
pub fn forward(
    mesh: String,
    resource: &'static str,
    method: Method,
    user: String,
    args: JsonRpcValue,
) -> BoxFuture<'static, Result<JsonRpcValue>> {
    Box::pin(async move {
        let resource = Grantable::granted(resource)?;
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
        let frame = FederationFrame::Call {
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

pub async fn answer(frame: FederationFrame, from_ca_fp: &str) -> Result<JsonRpcValue> {
    let FederationFrame::Call {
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

pub async fn send(to: &TrustAnchor, frame: FederationFrame) -> Result<()> {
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

pub fn receive(frame: FederationFrame, from_ca_fp: &str, local_mesh: &str, now: i64) -> Result<()> {
    match frame {
        FederationFrame::Watch { link_id, resource } => {
            let link = active_link(&link_id, from_ca_fp)?;
            fill::serve(&link, resource)
        }
        FederationFrame::Change { link_id, change } => {
            let link = active_link(&link_id, from_ca_fp)?;
            anyhow::ensure!(
                allows(link.received(), change.resource, GrantVerb::Read),
                OrcaError::forbidden(format!(
                    "`{}` is not granted to this mesh",
                    change.resource.as_str()
                ))
                .with_code("federation.not_granted")
            );
            fill::apply(&link.remote.mesh_id, change);
            Ok(())
        }
        FederationFrame::Call { .. } => {
            Err(OrcaError::invalid("a call frame needs `answer`").into())
        }
        FederationFrame::Handshake(_)
        | FederationFrame::Grant(_)
        | FederationFrame::Revoke { .. } => receive_link(frame, from_ca_fp, local_mesh, now),
    }
}

fn receive_link(
    frame: FederationFrame,
    from_ca_fp: &str,
    local_mesh: &str,
    now: i64,
) -> Result<()> {
    registry::write(|conn, reg| match frame {
        FederationFrame::Handshake(h) => {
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
            let FederationHandshake {
                link_id, anchor, ..
            } = *h;
            let link = Link::new(link_id, local_mesh.to_owned(), anchor);
            rows::insert_link(conn, &link)?;
            reg.insert(link);
            Ok(())
        }
        FederationFrame::Grant(grant) => {
            let link = reg.get_mut(&grant.body.link_id)?;
            sender_is(link, from_ca_fp)?;
            link.accept_inbound(*grant)?;
            registry::record_grant(conn, link, true)
        }
        FederationFrame::Revoke { link_id } => {
            let link = reg.get_mut(&link_id)?;
            sender_is(link, from_ca_fp)?;
            link.revoke();
            fill::forget(&link.remote.mesh_id);
            rows::revoke(conn, &link_id)
        }
        FederationFrame::Watch { .. }
        | FederationFrame::Change { .. }
        | FederationFrame::Call { .. } => Ok(()),
    })
}

fn code_of(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<OrcaError>()
        .and_then(|o| o.code.as_deref())
}
