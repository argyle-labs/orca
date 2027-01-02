use anyhow::{Context, Result};
use rustls::pki_types::ServerName;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tracing::warn;
use utils::BoxFuture;
use utils::json::JsonRpcValue;
use utils::sync::LockExt;
use wire::jsonrpc::{ErrorObject, Message, Request, RpcResponse};
use wire::mesh_frame::read_message;

use crate::federation::TrustAnchor;
use crate::federation::wire::FederationFrame;
use crate::join_listener::WindowedSurface;
use crate::mesh_listener::{close_tls, negotiated_codec, respond_and_close};

pub(crate) const FEDERATION_METHOD: &str = "mesh/federation";
const FEDERATION_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
struct InviteWindow {
    ca_fp: String,
    expires_at: i64,
}

static INVITES: Mutex<BTreeMap<String, InviteWindow>> = Mutex::new(BTreeMap::new());
static INVITE_WAKE: Notify = Notify::const_new();
static INVITE_ATTEMPTS: LazyLock<auth::throttle::InviteThrottle> =
    LazyLock::new(crate::join_listener::new_attempts);

pub(crate) static INVITE: WindowedSurface = WindowedSurface {
    name: "federation-invite",
    port: db::ports::MeshSidePort::FederationInvite,
    wake: &INVITE_WAKE,
    attempts: &INVITE_ATTEMPTS,
    always_open: false,
    closes_at: invites_close_at,
    admit: |_| true,
    acceptor: build_invite_acceptor,
    serve: serve_handshake,
    set_open: |_| {},
};

pub fn open_invite_window(nonce: &str, expected_ca_fp: &str, expires_at: i64) {
    INVITES.locked().insert(
        nonce.to_owned(),
        InviteWindow {
            ca_fp: expected_ca_fp.to_owned(),
            expires_at,
        },
    );
    INVITE_WAKE.notify_one();
}

pub fn close_invite_window(nonce: &str) {
    INVITES.locked().remove(nonce);
    INVITE_WAKE.notify_one();
}

fn live_invites() -> Vec<InviteWindow> {
    let now = utils::time::now_secs_since_epoch();
    let mut invites = INVITES.locked();
    invites.retain(|_, w| w.expires_at > now);
    invites.values().cloned().collect()
}

fn invites_close_at() -> Option<i64> {
    live_invites().iter().map(|w| w.expires_at).max()
}

fn invite_pins() -> Vec<String> {
    live_invites().into_iter().map(|w| w.ca_fp).collect()
}

fn close_invites_for(ca_fp: &str) {
    INVITES.locked().retain(|_, w| w.ca_fp != ca_fp);
    INVITE_WAKE.notify_one();
}

fn build_invite_acceptor(pki_dir: &Path) -> Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(
        pki::federation_tls::federation_server_config(
            pki_dir,
            invite_pins,
            &wire::mesh_frame::ALPN_PROTOCOLS,
        )?,
    )))
}

#[must_use]
pub fn spawn_invite_listener(pki_dir: &Path) -> tokio::task::JoinHandle<()> {
    crate::join_listener::spawn_surface(&INVITE, pki_dir)
}

pub(crate) fn admitted_ca_pins() -> Vec<String> {
    crate::federation::admitted_peers()
        .into_iter()
        .map(|p| p.ca_fp)
        .collect()
}

fn link_of(frame: &FederationFrame) -> Option<&str> {
    match frame {
        FederationFrame::Handshake(_) => None,
        FederationFrame::Grant(grant) => Some(&grant.body.link_id),
        FederationFrame::Revoke { link_id }
        | FederationFrame::Watch { link_id, .. }
        | FederationFrame::Change { link_id, .. }
        | FederationFrame::Call { link_id, .. } => Some(link_id),
    }
}

pub(crate) fn courier(
    anchor: TrustAnchor,
    frame: FederationFrame,
) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move { request(anchor, frame).await.map(drop) })
}

pub(crate) fn requester(
    anchor: TrustAnchor,
    frame: FederationFrame,
) -> BoxFuture<'static, Result<JsonRpcValue>> {
    Box::pin(request(anchor, frame))
}

async fn request(anchor: TrustAnchor, frame: FederationFrame) -> Result<JsonRpcValue> {
    if let Some(link_id) = link_of(&frame) {
        anyhow::ensure!(
            crate::federation::admits(link_id, &anchor.ca_fp),
            "link `{link_id}` does not admit the mesh CA {}",
            anchor.ca_fp
        );
    }
    let bundle =
        pki::load_mesh_client(&crate::pki_dir()).context("this host is not a mesh member")?;
    let config = pki::federation_tls::federation_client_config(
        &bundle,
        &anchor.ca_fp,
        &wire::mesh_frame::ALPN_PROTOCOLS,
    )?;
    let connector = TlsConnector::from(Arc::new(config));
    let params = serde_json::to_value(&frame)?;
    let mut last_err = None;
    for route in &anchor.routes {
        match deliver(&connector, route, params.clone()).await {
            Ok(value) => return Ok(value),
            Err(e) => last_err = Some(e.context(format!("federation route {route}"))),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("the linked mesh has no routes")))
}

async fn deliver(
    connector: &TlsConnector,
    route: &str,
    params: JsonRpcValue,
) -> Result<JsonRpcValue> {
    let (host, port) = pki::parse_peer_addr(route, db::ports::mesh_port())?;
    let tcp = tokio::time::timeout(
        FEDERATION_TIMEOUT,
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    .context("connect timed out")??;
    let sni = ServerName::try_from(pki::MESH_SERVER_SAN)?.to_owned();
    let mut tls = connector
        .connect(sni, tcp)
        .await
        .context("federation TLS handshake")?;
    let reply = crate::exchange(
        &mut tls,
        Request::new(1, FEDERATION_METHOD, Some(params)),
        FEDERATION_TIMEOUT,
    )
    .await?;
    if let Some(err) = reply.error {
        anyhow::bail!("the linked mesh refused the frame: {}", err.message);
    }
    Ok(reply.result.unwrap_or_default())
}

pub(crate) async fn serve(
    tls: tokio_rustls::server::TlsStream<TcpStream>,
    peer: SocketAddr,
) -> Result<()> {
    serve_frames(tls, peer, FederationInbound::Linked).await
}

fn serve_handshake(
    tls: tokio_rustls::server::TlsStream<TcpStream>,
    peer: SocketAddr,
) -> BoxFuture<'static, Result<()>> {
    Box::pin(serve_frames(tls, peer, FederationInbound::Invited))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FederationInbound {
    Linked,
    Invited,
}

async fn serve_frames(
    mut tls: tokio_rustls::server::TlsStream<TcpStream>,
    peer: SocketAddr,
    inbound: FederationInbound,
) -> Result<()> {
    let ca_fp = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|chain| pki::federation_tls::chain_ca_fp(chain.get(1..).unwrap_or_default()))
        .context("the federated peer sent no mesh CA in its chain")?;
    let codec = negotiated_codec(&tls);
    let Message::Request(request) = read_message(&mut tls, codec).await? else {
        warn!("[federation] {peer} sent a non-request frame; closing");
        close_tls(&mut tls, peer).await;
        return Ok(());
    };
    let response = if request.method == FEDERATION_METHOD {
        match receive(request.params, &ca_fp, inbound).await {
            Ok(value) => RpcResponse::ok(request.id, value),
            Err(e) => RpcResponse::err(request.id, ErrorObject::internal(&format!("{e:#}"))),
        }
    } else {
        RpcResponse::err(
            request.id,
            ErrorObject::method_not_found("a linked mesh may send only federation frames"),
        )
    };
    respond_and_close(&mut tls, codec, response, peer).await
}

async fn receive(
    params: Option<JsonRpcValue>,
    ca_fp: &str,
    inbound: FederationInbound,
) -> Result<JsonRpcValue> {
    let frame: FederationFrame =
        serde_json::from_value(params.context("a federation frame is required")?)?;
    let handshake = matches!(frame, FederationFrame::Handshake(_));
    anyhow::ensure!(
        handshake || inbound == FederationInbound::Linked,
        "the invite listener takes only the first handshake"
    );
    if matches!(frame, FederationFrame::Call { .. }) {
        return crate::federation::wire::answer(frame, ca_fp).await;
    }
    let local_mesh = crate::discovery::own_mesh()
        .context("this system has not formed a mesh")?
        .mesh_id;
    crate::federation::wire::receive(
        frame,
        ca_fp,
        &local_mesh,
        utils::time::now_secs_since_epoch(),
    )?;
    if handshake {
        close_invites_for(ca_fp);
    }
    Ok(serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invite_window_pins_its_ca_and_closes_on_redeem_or_expiry() {
        let now = utils::time::now_secs_since_epoch();
        open_invite_window("n-live", "fp-live", now + 600);
        open_invite_window("n-old", "fp-old", now - 1);
        assert_eq!(invite_pins(), vec!["fp-live".to_owned()]);
        assert_eq!(invites_close_at(), Some(now + 600));
        close_invites_for("fp-live");
        assert!(invite_pins().is_empty());
        assert_eq!(invites_close_at(), None);
        open_invite_window("n-again", "fp-again", now + 600);
        close_invite_window("n-again");
        assert!(invite_pins().is_empty());
    }
}
