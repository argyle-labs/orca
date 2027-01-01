use anyhow::{Context, Result};
use rustls::pki_types::ServerName;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tracing::warn;
use utils::BoxFuture;
use wire::jsonrpc::{ErrorObject, Message, Request, RpcResponse};
use wire::mesh_frame::read_message;

use crate::federation::TrustAnchor;
use crate::federation::wire::Frame;
use crate::mesh_listener::{close_tls, negotiated_codec, respond_and_close};

pub(crate) const FEDERATION_METHOD: &str = "mesh/federation";
const FEDERATION_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn admitted_ca_pins() -> Vec<String> {
    crate::federation::admitted_peers()
        .into_iter()
        .map(|p| p.ca_fp)
        .collect()
}

fn link_of(frame: &Frame) -> Option<&str> {
    match frame {
        Frame::Handshake(_) => None,
        Frame::Grant(grant) => Some(&grant.body.link_id),
        Frame::Revoke { link_id } => Some(link_id),
    }
}

pub(crate) fn courier(anchor: TrustAnchor, frame: Frame) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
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
                Ok(()) => return Ok(()),
                Err(e) => last_err = Some(e.context(format!("federation route {route}"))),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("the linked mesh has no routes")))
    })
}

async fn deliver(connector: &TlsConnector, route: &str, params: serde_json::Value) -> Result<()> {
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
    Ok(())
}

pub(crate) async fn serve(
    mut tls: tokio_rustls::server::TlsStream<TcpStream>,
    peer: SocketAddr,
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
        match receive(request.params, &ca_fp) {
            Ok(()) => RpcResponse::ok(request.id, serde_json::json!({})),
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

fn receive(params: Option<serde_json::Value>, ca_fp: &str) -> Result<()> {
    let frame: Frame = serde_json::from_value(params.context("a federation frame is required")?)?;
    let local_mesh = crate::discovery::own_mesh()
        .context("this system has not formed a mesh")?
        .mesh_id;
    crate::federation::wire::receive(
        frame,
        ca_fp,
        &local_mesh,
        utils::time::now_secs_since_epoch(),
    )
}
