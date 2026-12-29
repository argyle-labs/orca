use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::fmt::Display;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, warn};
use wire::framing::write_frame;

use crate::conn_pool::MAX_MESH_CONNECTIONS;
use crate::trust_gate::TrustGate;

const TLS_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_PENDING_HANDSHAKES: usize = 64;
const MAX_CONNECTIONS_PER_PEER: usize = 4;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

struct ConnectionAdmission {
    handshakes: Arc<Semaphore>,
    connections: Arc<Semaphore>,
    handshake_timeout: Duration,
    per_peer_limit: usize,
    per_peer: StdMutex<HashMap<String, usize>>,
}

pub(crate) struct PeerSlot {
    admission: Arc<ConnectionAdmission>,
    peer_cn: String,
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        let mut per_peer = self.admission.lock_per_peer();
        if let Some(count) = per_peer.get_mut(&self.peer_cn) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                per_peer.remove(&self.peer_cn);
            }
        }
    }
}

impl ConnectionAdmission {
    fn new(total_limit: usize, per_peer_limit: usize) -> Arc<Self> {
        Self::with_handshakes(
            MAX_PENDING_HANDSHAKES,
            total_limit,
            per_peer_limit,
            TLS_HANDSHAKE_TIMEOUT,
        )
    }

    fn with_handshakes(
        handshake_limit: usize,
        total_limit: usize,
        per_peer_limit: usize,
        handshake_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            handshakes: Arc::new(Semaphore::new(handshake_limit)),
            connections: Arc::new(Semaphore::new(total_limit)),
            handshake_timeout,
            per_peer_limit,
            per_peer: StdMutex::new(HashMap::new()),
        })
    }

    fn lock_per_peer(&self) -> std::sync::MutexGuard<'_, HashMap<String, usize>> {
        self.per_peer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn admit_handshake(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.handshakes).try_acquire_owned().ok()
    }

    fn admit_connection(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.connections).try_acquire_owned().ok()
    }

    fn admit_peer(self: &Arc<Self>, peer_cn: &str) -> Option<PeerSlot> {
        let mut per_peer = self.lock_per_peer();
        let count = per_peer.entry(peer_cn.to_owned()).or_default();
        if *count >= self.per_peer_limit {
            return None;
        }
        *count += 1;
        drop(per_peer);
        Some(PeerSlot {
            admission: Arc::clone(self),
            peer_cn: peer_cn.to_owned(),
        })
    }
}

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
        ServeLifecycle {
            shutdown: utils::shutdown::token().clone(),
            tracker: utils::shutdown::tracker().clone(),
        },
        ConnectionAdmission::new(MAX_MESH_CONNECTIONS, MAX_CONNECTIONS_PER_PEER),
        Arc::clone(&crate::MESH_TRUST_GATE),
    ));
    Ok(handle)
}

struct ServeLifecycle {
    shutdown: tokio_util::sync::CancellationToken,
    tracker: tokio_util::task::TaskTracker,
}

async fn serve(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    lifecycle: ServeLifecycle,
    admission: Arc<ConnectionAdmission>,
    gate: Arc<TrustGate>,
) {
    let ServeLifecycle { shutdown, tracker } = lifecycle;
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
        let Some(handshake_permit) = admission.admit_handshake() else {
            debug!(peer_addr = %peer, "[mesh] pending handshake cap reached; closing socket");
            drop(tcp);
            continue;
        };
        let acceptor = acceptor.clone();
        let conn_id = utils::id::new();
        let admission = Arc::clone(&admission);
        let shutdown = shutdown.clone();
        let gate = Arc::clone(&gate);
        tracker.spawn(async move {
            let trusted = gate.current();
            let handshake = tokio::select! {
                () = shutdown.cancelled() => return,
                accepted = tokio::time::timeout(admission.handshake_timeout, acceptor.accept(tcp)) => accepted,
            };
            let tls = match handshake {
                Ok(Ok(s)) => s,
                Err(_) => {
                    debug!(conn_id = %conn_id, peer_addr = %peer, "[mesh] TLS handshake timed out");
                    return;
                }
                Ok(Err(e)) => {
                    log_accept_failure(&conn_id, &peer, &format!("{e:#}"));
                    return;
                }
            };
            drop(handshake_permit);
            let Some(connection_permit) = admission.admit_connection() else {
                debug!(peer_addr = %peer, "[mesh] connection cap reached; closing connection");
                return;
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
                let trust = crate::listener::TrustedSince {
                    gate: &gate,
                    generation: trusted,
                };
                serve_mesh_peer(tls, peer, &admission, trust, &shutdown).await;
                drop(connection_permit);
                return;
            }

            warn!("[mesh] {peer} closed connection with unknown SNI: {sni:?}");
        });
    }
}

async fn serve_mesh_peer(
    tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    peer: std::net::SocketAddr,
    admission: &Arc<ConnectionAdmission>,
    trust: crate::listener::TrustedSince<'_>,
    shutdown: &tokio_util::sync::CancellationToken,
) {
    let peer_cn = match extract_peer_cn(&tls) {
        Ok(cn) => cn,
        Err(e) => {
            warn!("[mesh] {peer} connection lacks valid peer cert: {e:#}");
            return;
        }
    };
    let keep_alive_slot = admission.admit_peer(&peer_cn);
    if keep_alive_slot.is_none() {
        debug!(peer_cn = %peer_cn, "[mesh] per-peer connection cap reached; serving one-shot");
    }
    if let Err(e) =
        crate::listener::handle_mesh_connection(tls, peer_cn, keep_alive_slot, trust, shutdown)
            .await
    {
        warn!("[mesh] {peer} connection error: {e:#}");
    }
}

const ACCEPT_FAILURE_WINDOW: Duration = Duration::from_mins(5);

static ACCEPT_FAILURES: utils::time::SharedRepeatThrottle<(std::net::IpAddr, String)> =
    utils::time::SharedRepeatThrottle::new(ACCEPT_FAILURE_WINDOW);

fn admit_accept_failure(ip: std::net::IpAddr, error: &str) -> Option<u64> {
    ACCEPT_FAILURES.admit((ip, error.to_owned()), 1, std::time::Instant::now())
}

fn log_accept_failure(conn_id: &str, peer: &std::net::SocketAddr, error: &str) {
    if is_loopback_peer(peer) {
        debug!(
            conn_id = %conn_id,
            peer_addr = %peer,
            error = %error,
            "[mesh] TLS accept failed"
        );
    } else if let Some(count) = admit_accept_failure(peer.ip(), error) {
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
    send_response(tls, response).await?;
    close_tls(tls, peer).await;
    Ok(())
}

pub(crate) async fn send_response<S: AsyncWrite + Unpin + Send, R: Serialize + Sync>(
    tls: &mut S,
    response: &R,
) -> Result<()> {
    let envelope = serde_json::to_vec(response).context("serialize mesh response")?;
    write_frame(tls, &envelope)
        .await
        .context("write mesh response")
}

pub(crate) fn build_acceptor(pki_dir: &Path) -> Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(
        pki::mesh_tls::mesh_server_config(pki_dir)?,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls_pemfile::certs;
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

    struct MeshServer {
        pki: tempfile::TempDir,
        gate: Arc<TrustGate>,
        addr: std::net::SocketAddr,
        client: rustls::ClientConfig,
        shutdown: CancellationToken,
        tracker: TaskTracker,
    }

    async fn mesh_server(admission: Arc<ConnectionAdmission>) -> MeshServer {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let acceptor = build_acceptor(pki.path()).expect("acceptor");
        let bundle = pki::load_mesh_client(pki.path()).expect("client bundle");
        let client = pki::mesh_tls::mesh_client_config(&bundle).expect("client config");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let shutdown = CancellationToken::new();
        let tracker = TaskTracker::new();
        let gate = Arc::new(TrustGate::new(
            vec![
                pki::mesh_ca_cert_path(pki.path()),
                pki::mesh_ca_previous_cert_path(pki.path()),
            ],
            || Ok(0),
        ));
        tokio::spawn(serve(
            listener,
            acceptor,
            ServeLifecycle {
                shutdown: shutdown.clone(),
                tracker: tracker.clone(),
            },
            admission,
            Arc::clone(&gate),
        ));
        MeshServer {
            pki,
            gate,
            addr,
            client,
            shutdown,
            tracker,
        }
    }

    type MeshClient = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

    async fn connect(server: &MeshServer) -> MeshClient {
        let tcp = tokio::net::TcpStream::connect(server.addr)
            .await
            .expect("connect");
        let sni = rustls::pki_types::ServerName::try_from(pki::MESH_SERVER_SAN).expect("sni");
        tokio_rustls::TlsConnector::from(Arc::new(server.client.clone()))
            .connect(sni, tcp)
            .await
            .expect("client handshake")
    }

    async fn write_request(tls: &mut MeshClient, id: u64) {
        let request = wire::jsonrpc::Request::new(id, "mesh/unsupported-test-method", None);
        write_frame(tls, &serde_json::to_vec(&request).expect("serialize"))
            .await
            .expect("write request");
    }

    async fn connect_and_request(server: &MeshServer) -> MeshClient {
        let mut tls = connect(server).await;
        write_request(&mut tls, 1).await;
        wire::framing::read_frame(&mut tls)
            .await
            .expect("read response");
        tls
    }

    async fn server_closed(tls: &mut MeshClient) -> bool {
        tokio::time::timeout(Duration::from_millis(500), wire::framing::read_frame(tls))
            .await
            .is_ok_and(|read| read.is_err())
    }

    #[tokio::test]
    async fn idle_kept_alive_connection_drains_on_cancel() {
        let server = mesh_server(ConnectionAdmission::new(
            MAX_MESH_CONNECTIONS,
            MAX_CONNECTIONS_PER_PEER,
        ))
        .await;
        let mut client = connect_and_request(&server).await;
        assert!(
            !server_closed(&mut client).await,
            "connection is kept alive"
        );

        server.shutdown.cancel();
        server.tracker.close();
        tokio::time::timeout(Duration::from_secs(5), server.tracker.wait())
            .await
            .expect("tracker drains while the client holds the socket open");
        assert!(server_closed(&mut client).await);
    }

    #[tokio::test]
    async fn shutdown_waits_for_a_request_in_flight() {
        let server = mesh_server(ConnectionAdmission::new(
            MAX_MESH_CONNECTIONS,
            MAX_CONNECTIONS_PER_PEER,
        ))
        .await;
        let mut tls = connect(&server).await;
        let request = wire::jsonrpc::Request::new(1, "mesh/unsupported-test-method", None);
        let body = serde_json::to_vec(&request).expect("serialize");
        let (head, tail) = body.split_at(body.len() / 2);
        let len = u32::try_from(body.len()).expect("frame length");
        tls.write_all(&len.to_be_bytes())
            .await
            .expect("write header");
        tls.write_all(head).await.expect("write head");
        tls.flush().await.expect("flush head");
        tokio::time::sleep(Duration::from_millis(100)).await;

        server.shutdown.cancel();
        server.tracker.close();
        assert!(
            tokio::time::timeout(Duration::from_millis(300), server.tracker.wait())
                .await
                .is_err(),
            "shutdown must wait for the request in flight"
        );

        tls.write_all(tail).await.expect("write tail");
        tls.flush().await.expect("flush tail");
        wire::framing::read_frame(&mut tls)
            .await
            .expect("the in-flight request is answered");
        tokio::time::timeout(Duration::from_secs(5), server.tracker.wait())
            .await
            .expect("tracker drains once the request is answered");
    }

    async fn stalled_socket(server: &MeshServer) -> tokio::net::TcpStream {
        let tcp = tokio::net::TcpStream::connect(server.addr)
            .await
            .expect("connect");
        tokio::time::sleep(Duration::from_millis(100)).await;
        tcp
    }

    async fn socket_closed(tcp: &mut tokio::net::TcpStream) -> bool {
        let mut byte = [0u8; 1];
        tokio::time::timeout(Duration::from_millis(500), tcp.read(&mut byte))
            .await
            .is_ok_and(|read| read.is_ok_and(|n| n == 0))
    }

    #[tokio::test]
    async fn shutdown_is_not_blocked_by_a_pending_handshake() {
        let server = mesh_server(ConnectionAdmission::new(
            MAX_MESH_CONNECTIONS,
            MAX_CONNECTIONS_PER_PEER,
        ))
        .await;
        let _stalled = stalled_socket(&server).await;
        assert_eq!(server.tracker.len(), 1);

        server.shutdown.cancel();
        server.tracker.close();
        tokio::time::timeout(Duration::from_secs(2), server.tracker.wait())
            .await
            .expect("a pending handshake ends on shutdown");
    }

    #[tokio::test]
    async fn a_stalled_handshake_releases_its_permit_after_the_timeout() {
        let server = mesh_server(ConnectionAdmission::with_handshakes(
            1,
            MAX_MESH_CONNECTIONS,
            MAX_CONNECTIONS_PER_PEER,
            Duration::from_millis(200),
        ))
        .await;
        let mut stalled = stalled_socket(&server).await;
        assert!(socket_closed(&mut stalled).await);
        let mut admitted = connect_and_request(&server).await;
        assert!(!server_closed(&mut admitted).await);
    }

    #[tokio::test]
    async fn connections_over_the_global_cap_are_closed_after_the_handshake() {
        let server = mesh_server(ConnectionAdmission::new(1, MAX_CONNECTIONS_PER_PEER)).await;
        let mut admitted = connect_and_request(&server).await;
        let mut over_cap = connect(&server).await;
        assert!(server_closed(&mut over_cap).await);
        assert!(!server_closed(&mut admitted).await);
    }

    #[tokio::test]
    async fn sockets_over_the_handshake_cap_are_closed_without_a_task() {
        let server = mesh_server(ConnectionAdmission::with_handshakes(
            1,
            MAX_MESH_CONNECTIONS,
            MAX_CONNECTIONS_PER_PEER,
            TLS_HANDSHAKE_TIMEOUT,
        ))
        .await;
        let _pending = stalled_socket(&server).await;
        let mut over_cap = stalled_socket(&server).await;
        assert!(socket_closed(&mut over_cap).await);
        assert_eq!(server.tracker.len(), 1);
    }

    #[tokio::test]
    async fn a_pending_handshake_does_not_hold_a_connection_slot() {
        let server = mesh_server(ConnectionAdmission::with_handshakes(
            2,
            1,
            MAX_CONNECTIONS_PER_PEER,
            TLS_HANDSHAKE_TIMEOUT,
        ))
        .await;
        let _pending = stalled_socket(&server).await;
        let mut admitted = connect_and_request(&server).await;
        assert!(!server_closed(&mut admitted).await);
    }

    #[tokio::test]
    async fn a_kept_alive_connection_opened_before_a_ca_rotation_is_closed_after_it() {
        let server = mesh_server(ConnectionAdmission::new(
            MAX_MESH_CONNECTIONS,
            MAX_CONNECTIONS_PER_PEER,
        ))
        .await;
        let mut opened = connect_and_request(&server).await;
        pki::rotate_mesh_ca(server.pki.path()).expect("rotate mesh ca");
        write_request(&mut opened, 2).await;
        assert!(server_closed(&mut opened).await);
    }

    #[tokio::test]
    async fn an_invalidated_trust_gate_closes_kept_alive_connections() {
        let server = mesh_server(ConnectionAdmission::new(
            MAX_MESH_CONNECTIONS,
            MAX_CONNECTIONS_PER_PEER,
        ))
        .await;
        let mut opened = connect_and_request(&server).await;
        server.gate.invalidate();
        write_request(&mut opened, 2).await;
        assert!(server_closed(&mut opened).await);
    }

    #[tokio::test]
    async fn a_peer_slot_is_reused_after_a_kept_alive_connection_drops() {
        let admission = ConnectionAdmission::new(MAX_MESH_CONNECTIONS, 1);
        let server = mesh_server(Arc::clone(&admission)).await;
        drop(connect_and_request(&server).await);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !admission.lock_per_peer().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the dropped connection releases its peer slot");
        let mut reused = connect_and_request(&server).await;
        assert!(!server_closed(&mut reused).await);
    }

    #[tokio::test]
    async fn connections_over_the_per_peer_cap_are_served_one_shot() {
        let server = mesh_server(ConnectionAdmission::new(MAX_MESH_CONNECTIONS, 1)).await;
        let mut admitted = connect_and_request(&server).await;
        let mut over_cap = connect_and_request(&server).await;
        assert!(server_closed(&mut over_cap).await);
        assert!(!server_closed(&mut admitted).await);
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
        let leaf = certs(&mut cert_pem.as_bytes())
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
