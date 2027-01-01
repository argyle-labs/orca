use anyhow::{Context, Result};
use serde::Serialize;
use std::fmt::Display;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing::{debug, warn};
use wire::framing::write_frame;

const TLS_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

pub async fn spawn(pki_dir: &Path) -> Result<tokio::task::JoinHandle<()>> {
    let acceptor = build_acceptor(pki_dir).context("build mesh TLS acceptor")?;
    let port = db::ports::mesh_port();
    let addr = format!("0.0.0.0:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .with_context(|| format!("bind mesh listener {addr}"))?;
    system::mesh_status::set_listening(true);
    let handle = tokio::spawn(serve(
        listener,
        acceptor,
        utils::shutdown::token().clone(),
        utils::shutdown::tracker().clone(),
    ));
    Ok(handle)
}

async fn serve(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    shutdown: tokio_util::sync::CancellationToken,
    tracker: tokio_util::task::TaskTracker,
) {
    loop {
        let (tcp, peer) = tokio::select! {
            () = shutdown.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    warn!(
                        error = %format!("{e:#}"),
                        kind = e.kind().to_string(),
                        "[mesh] accept error"
                    );
                    continue;
                }
            },
        };
        let acceptor = acceptor.clone();
        let conn_id = utils::id::new();
        tracker.spawn(async move {
            let tls = match acceptor.accept(tcp).await {
                Ok(s) => s,
                Err(e) => {
                    let error = format!("{e:#}");
                    if is_loopback_peer(&peer) {
                        debug!(
                            conn_id = %conn_id,
                            peer_addr = %peer,
                            error = %error,
                            "[mesh] TLS accept failed"
                        );
                    } else if let Some(count) = admit_accept_failure(peer.ip(), &error) {
                        warn!(
                            conn_id = %conn_id,
                            peer_addr = %peer,
                            peer_ip = %peer.ip(),
                            peer_port = peer.port(),
                            error = %error,
                            count,
                            "[mesh] TLS accept failed"
                        );
                    } else {
                        debug!(
                            conn_id = %conn_id,
                            peer_addr = %peer,
                            error = %error,
                            "[mesh] TLS accept failed (repeat)"
                        );
                    }
                    return;
                }
            };
            let sni = tls
                .get_ref()
                .1
                .server_name()
                .map(str::to_owned)
                .unwrap_or_default();

            if pki::mesh_compat::accepts_bootstrap_sni(&sni) {
                if let Err(e) = crate::handle_mesh_bootstrap_connection(tls, peer).await {
                    warn!("[mesh] {peer} bootstrap connection error: {e:#}");
                }
                return;
            }

            if pki::mesh_compat::accepts_server_sni(&sni) {
                let peer_cn = match extract_peer_cn(&tls) {
                    Ok(cn) => cn,
                    Err(e) => {
                        warn!("[mesh] {peer} connection lacks valid peer cert: {e:#}");
                        return;
                    }
                };
                if let Err(e) = crate::handle_mesh_connection(tls, peer_cn).await {
                    warn!("[mesh] {peer} connection error: {e:#}");
                }
                return;
            }

            warn!("[mesh] {peer} closed connection with unknown SNI: {sni:?}");
        });
    }
}

const ACCEPT_FAILURE_WINDOW: Duration = Duration::from_mins(5);

static ACCEPT_FAILURES: utils::time::SharedRepeatThrottle<(std::net::IpAddr, String)> =
    utils::time::SharedRepeatThrottle::new(ACCEPT_FAILURE_WINDOW);

fn admit_accept_failure(ip: std::net::IpAddr, error: &str) -> Option<u64> {
    ACCEPT_FAILURES.admit((ip, error.to_owned()), 1, std::time::Instant::now())
}

const fn is_loopback_peer(peer: &std::net::SocketAddr) -> bool {
    peer.ip().to_canonical().is_loopback()
}

fn extract_peer_cn(tls: &tokio_rustls::server::TlsStream<tokio::net::TcpStream>) -> Result<String> {
    let (_, conn) = tls.get_ref();
    let certs = conn
        .peer_certificates()
        .context("peer presented no client cert (mTLS misconfigured?)")?;
    let leaf = certs.first().context("peer cert chain empty")?;
    pki::peer_common_name(leaf.as_ref())
}

pub(crate) async fn close_tls<S: AsyncWrite + Unpin + Send>(
    tls: &mut S,
    peer: impl Display + Send,
) {
    match tokio::time::timeout(TLS_CLOSE_TIMEOUT, tls.shutdown()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => warn!("[mesh] {peer} TLS shutdown failed: {e}"),
        Err(_) => warn!("[mesh] {peer} TLS shutdown timed out after {TLS_CLOSE_TIMEOUT:?}"),
    }
}

pub(crate) async fn respond_and_close<S: AsyncWrite + Unpin + Send, R: Serialize + Sync>(
    tls: &mut S,
    response: &R,
    peer: impl Display + Send,
) -> Result<()> {
    let envelope = serde_json::to_vec(response).context("serialize mesh response")?;
    write_frame(tls, &envelope)
        .await
        .context("write mesh response")?;
    close_tls(tls, peer).await;
    Ok(())
}

pub(crate) fn build_acceptor(pki_dir: &Path) -> Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(
        pki::mesh_tls::mesh_server_config(pki_dir)?,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls_pki_types::CertificateDer;
    use rustls_pki_types::pem::PemObject;
    use tokio::io::AsyncReadExt;
    use tokio_util::sync::CancellationToken;
    use tokio_util::task::TaskTracker;

    #[test]
    fn loopback_peers_are_classified_loopback() {
        for addr in ["127.0.0.1:1", "[::1]:1", "[::ffff:127.0.0.1]:1"] {
            assert!(is_loopback_peer(&addr.parse().unwrap()), "{addr}");
        }
        for addr in ["10.0.0.5:1", "[fe80::1]:1", "[::ffff:10.0.0.5]:1"] {
            assert!(!is_loopback_peer(&addr.parse().unwrap()), "{addr}");
        }
    }

    #[tokio::test]
    async fn in_flight_connection_drains_through_tracker() {
        tls::ensure_crypto_provider();

        let pki = tempfile::tempdir().expect("tempdir");
        let acceptor = build_acceptor(pki.path()).expect("acceptor");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let shutdown = CancellationToken::new();
        let tracker = TaskTracker::new();
        let serve_handle =
            tokio::spawn(serve(listener, acceptor, shutdown.clone(), tracker.clone()));

        let mut client = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let accepted = async {
            while tracker.is_empty() {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), accepted)
            .await
            .expect("the listener never tracked the connection");

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), serve_handle)
            .await
            .expect("accept loop returns on cancel")
            .expect("serve task joins");

        tracker.close();
        assert_eq!(
            tracker.len(),
            1,
            "tracker.wait() must block while the connection is in-flight"
        );

        client.shutdown().await.ok();
        drop(client);
        tokio::time::timeout(Duration::from_secs(5), tracker.wait())
            .await
            .expect("tracker drains once the in-flight connection completes");
    }

    fn install_provider() {
        tls::ensure_crypto_provider();
    }

    const HANDSHAKE_BUFFER_BYTES: usize = 64 * 1024;
    const BACKPRESSURE_BUFFER_BYTES: usize = 4 * 1024;
    const MULTI_MEGABYTE_BODY_BYTES: usize = 8 * 1024 * 1024;
    const BODY_PATTERN: &str = "0123456789abcdef";

    async fn handshake(
        acceptor: TlsAcceptor,
        client: rustls::ClientConfig,
        sni: &'static str,
        buffer_bytes: usize,
    ) -> (
        tokio_rustls::client::TlsStream<tokio::io::DuplexStream>,
        tokio_rustls::server::TlsStream<tokio::io::DuplexStream>,
    ) {
        let (client_io, server_io) = tokio::io::duplex(buffer_bytes);
        let server = tokio::spawn(async move { acceptor.accept(server_io).await });
        let sni = rustls::pki_types::ServerName::try_from(sni).expect("sni");
        let client = tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect(sni, client_io)
            .await
            .expect("client handshake");
        let server = server.await.expect("join").expect("server handshake");
        (client, server)
    }

    fn assert_post_quantum_tls13(conn: &rustls::CommonState) {
        assert_eq!(
            conn.negotiated_key_exchange_group()
                .map(rustls::crypto::SupportedKxGroup::name),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
        assert_eq!(
            conn.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_3)
        );
    }

    #[tokio::test]
    async fn mesh_client_and_listener_negotiate_x25519mlkem768_over_tls13() {
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let acceptor = build_acceptor(pki.path()).expect("acceptor");
        let bundle = pki::load_mesh_client(pki.path()).expect("client bundle");
        let client_cfg = pki::mesh_tls::mesh_client_config(&bundle).expect("client config");

        let (client, server) = handshake(
            acceptor,
            client_cfg,
            pki::MESH_SERVER_SAN,
            HANDSHAKE_BUFFER_BYTES,
        )
        .await;

        assert_post_quantum_tls13(client.get_ref().1);
        assert_post_quantum_tls13(server.get_ref().1);
        let presented = server.get_ref().1.peer_certificates().expect("client cert");
        assert_eq!(
            pki::peer_common_name(presented[0].as_ref()).expect("cn"),
            "test-host"
        );
    }

    #[tokio::test]
    async fn respond_and_close_delivers_a_multi_megabyte_frame_then_close_notify_under_backpressure()
     {
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let acceptor = build_acceptor(pki.path()).expect("acceptor");
        let bundle = pki::load_mesh_client(pki.path()).expect("client bundle");
        let client_cfg = pki::mesh_tls::mesh_client_config(&bundle).expect("client config");

        let (mut client, mut server) = handshake(
            acceptor,
            client_cfg,
            pki::MESH_SERVER_SAN,
            BACKPRESSURE_BUFFER_BYTES,
        )
        .await;
        let body = BODY_PATTERN.repeat(MULTI_MEGABYTE_BODY_BYTES / BODY_PATTERN.len());
        let sent = body.clone();
        let server = tokio::spawn(async move {
            respond_and_close(&mut server, &sent, "test-peer")
                .await
                .expect("respond and close");
        });

        let frame = wire::framing::read_frame(&mut client)
            .await
            .expect("read frame");
        let received: String = serde_json::from_slice(&frame).expect("decode body");
        let mut trailing = [0_u8; 1];
        let after_frame = client.read(&mut trailing).await.expect("close_notify");
        server.await.expect("server task");
        assert_eq!(received, body);
        assert_eq!(after_frame, 0);
    }

    #[tokio::test]
    async fn bootstrap_client_and_listener_negotiate_x25519mlkem768_over_tls13() {
        let pki = tempfile::tempdir().expect("tempdir");
        let acceptor = build_acceptor(pki.path()).expect("acceptor");
        let (cert_pem, _) = pki::load_or_init_bootstrap_cert(pki.path()).expect("bootstrap cert");
        let leaf = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        let fp = pki::spki_fingerprint_der(leaf.as_ref()).expect("fingerprint");
        let verifier = pki::pinned_bootstrap_verifier(fp);
        let client_cfg = crate::bootstrap_client_tls(verifier).expect("client config");

        let (client, server) = handshake(
            acceptor,
            client_cfg,
            pki::MESH_BOOTSTRAP_SAN,
            HANDSHAKE_BUFFER_BYTES,
        )
        .await;

        assert_post_quantum_tls13(client.get_ref().1);
        assert_post_quantum_tls13(server.get_ref().1);
    }
}
