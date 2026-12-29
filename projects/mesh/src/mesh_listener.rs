use anyhow::{Context, Result};
use rustls::server::WebPkiClientVerifier;
use rustls_pemfile::certs;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};
use wire::framing::write_frame;

use crate::listener::ConnectionReuse;

const TLS_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_MESH_CONNECTIONS: usize = 256;
const MAX_CONNECTIONS_PER_PEER: usize = 4;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

struct ConnectionAdmission {
    connections: Arc<Semaphore>,
    handshake_timeout: Duration,
    per_peer_limit: usize,
    per_peer: StdMutex<HashMap<String, usize>>,
}

struct PeerSlot {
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
        Self::with_handshake_timeout(total_limit, per_peer_limit, TLS_HANDSHAKE_TIMEOUT)
    }

    fn with_handshake_timeout(
        total_limit: usize,
        per_peer_limit: usize,
        handshake_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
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
        utils::shutdown::token().clone(),
        utils::shutdown::tracker().clone(),
        ConnectionAdmission::new(MAX_MESH_CONNECTIONS, MAX_CONNECTIONS_PER_PEER),
    ));
    Ok(handle)
}

async fn serve(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    shutdown: tokio_util::sync::CancellationToken,
    tracker: tokio_util::task::TaskTracker,
    admission: Arc<ConnectionAdmission>,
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
        let Some(connection_permit) = admission.admit_connection() else {
            debug!(peer_addr = %peer, "[mesh] connection cap reached; closing socket");
            drop(tcp);
            continue;
        };
        let acceptor = acceptor.clone();
        let conn_id = utils::id::new();
        let admission = Arc::clone(&admission);
        let shutdown = shutdown.clone();
        tracker.spawn(async move {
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
                serve_mesh_peer(tls, peer, connection_permit, &admission, &shutdown).await;
                return;
            }

            warn!("[mesh] {peer} closed connection with unknown SNI: {sni:?}");
        });
    }
}

async fn serve_mesh_peer(
    tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    peer: std::net::SocketAddr,
    connection_permit: OwnedSemaphorePermit,
    admission: &Arc<ConnectionAdmission>,
    shutdown: &tokio_util::sync::CancellationToken,
) {
    let peer_cn = match extract_peer_cn(&tls) {
        Ok(cn) => cn,
        Err(e) => {
            warn!("[mesh] {peer} connection lacks valid peer cert: {e:#}");
            return;
        }
    };
    let peer_slot = admission.admit_peer(&peer_cn);
    let reuse = if peer_slot.is_some() {
        ConnectionReuse::KeepAlive
    } else {
        debug!(peer_cn = %peer_cn, "[mesh] per-peer connection cap reached; serving one-shot");
        ConnectionReuse::OneShot
    };
    if let Err(e) = crate::listener::handle_mesh_connection(tls, peer_cn, reuse, shutdown).await {
        warn!("[mesh] {peer} connection error: {e:#}");
    }
    drop((connection_permit, peer_slot));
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
    pki::load_or_init_bootstrap_cert(pki_dir).context("init bootstrap TLS cert")?;

    let resolver = Arc::new(HotReloadResolver::new(pki_dir));

    let client_cert_verifier = Arc::new(HotReloadClientVerifier::new(pki_dir)?);

    let server_config = tls::server_config(tls::TlsVersions::Tls13)?
        .with_client_cert_verifier(client_cert_verifier)
        .with_cert_resolver(resolver);

    Ok(TlsAcceptor::from(Arc::new(server_config)))
}

#[derive(Debug)]
struct HotReloadResolver {
    pki_dir: PathBuf,
    mesh_server: CachedKey,
    bootstrap: CachedKey,
}

type CachedKey = crate::file_cache::StampedCache<Arc<rustls::sign::CertifiedKey>>;

impl HotReloadResolver {
    fn new(pki_dir: &Path) -> Self {
        Self {
            pki_dir: pki_dir.to_path_buf(),
            mesh_server: CachedKey::default(),
            bootstrap: CachedKey::default(),
        }
    }

    fn load_mesh_server_ck(&self) -> Result<Arc<rustls::sign::CertifiedKey>> {
        let cert_path = pki::mesh_server_cert_path(&self.pki_dir);
        let key_path = pki::mesh_server_key_path(&self.pki_dir);
        self.mesh_server
            .get_or_load(&[cert_path.clone(), key_path.clone()], || {
                let cert_pem =
                    std::fs::read_to_string(&cert_path).context("read mesh server cert")?;
                let key_pem = pki::read_key_file(&key_path).context("read mesh server key")?;
                pki::certified_key(&cert_pem, &key_pem)
            })
    }

    fn load_bootstrap_ck(&self) -> Result<Arc<rustls::sign::CertifiedKey>> {
        let cert_path = pki::bootstrap_cert_path(&self.pki_dir);
        let key_path = pki::bootstrap_key_path(&self.pki_dir);
        let ca_path = pki::mesh_ca_cert_path(&self.pki_dir);
        self.bootstrap.get_or_load(
            &[cert_path.clone(), key_path.clone(), ca_path.clone()],
            || {
                let mut cert_pem =
                    std::fs::read_to_string(&cert_path).context("read bootstrap cert")?;
                let key_pem = pki::read_key_file(&key_path).context("read bootstrap key")?;
                if let Ok(ca_pem) = std::fs::read_to_string(&ca_path) {
                    cert_pem.push('\n');
                    cert_pem.push_str(&ca_pem);
                }
                pki::certified_key(&cert_pem, &key_pem)
            },
        )
    }
}

impl rustls::server::ResolvesServerCert for HotReloadResolver {
    fn resolve(
        &self,
        client_hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        let sni = client_hello.server_name()?;
        match sni {
            s if pki::mesh_compat::accepts_server_sni(s) => self.load_mesh_server_ck().ok(),
            s if pki::mesh_compat::accepts_bootstrap_sni(s) => self.load_bootstrap_ck().ok(),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct HotReloadClientVerifier {
    pki_dir: PathBuf,
    state: StdMutex<VerifierState>,
}

#[derive(Debug)]
struct VerifierState {
    inner: Arc<dyn rustls::server::danger::ClientCertVerifier>,
    mesh_mtime: Option<std::time::SystemTime>,
    prev_mtime: Option<std::time::SystemTime>,
}

impl HotReloadClientVerifier {
    fn new(pki_dir: &Path) -> Result<Self> {
        let inner = Self::build(pki_dir)?;
        let mesh_mtime = std::fs::metadata(pki::mesh_ca_cert_path(pki_dir))
            .and_then(|m| m.modified())
            .ok();
        let prev_mtime = std::fs::metadata(pki::mesh_ca_previous_cert_path(pki_dir))
            .and_then(|m| m.modified())
            .ok();
        if mesh_mtime.is_some() {
            info!("[mesh] mesh CA detected — mesh SNI surface active");
        }
        Ok(Self {
            pki_dir: pki_dir.to_path_buf(),
            state: StdMutex::new(VerifierState {
                inner,
                mesh_mtime,
                prev_mtime,
            }),
        })
    }

    fn build(pki_dir: &Path) -> Result<Arc<dyn rustls::server::danger::ClientCertVerifier>> {
        let mesh = pki::mesh_ca_cert_path(pki_dir);
        let mut roots = rustls::RootCertStore::empty();
        if mesh.exists() {
            let cur_ca = std::fs::read_to_string(&mesh).context("read current mesh CA cert")?;
            for der in certs(&mut cur_ca.as_bytes()) {
                roots.add(der.context("parsing current mesh CA cert")?)?;
            }
            if let Ok(prev) = std::fs::read_to_string(pki::mesh_ca_previous_cert_path(pki_dir)) {
                for der in certs(&mut prev.as_bytes()) {
                    roots.add(der.context("parsing previous mesh CA cert")?)?;
                }
            }
        }
        if roots.is_empty() {
            return Ok(WebPkiClientVerifier::no_client_auth());
        }
        let v = WebPkiClientVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(tls::crypto_provider()),
        )
        .allow_unauthenticated()
        .build()
        .context("build mesh client cert verifier")?;
        Ok(v)
    }

    fn current(&self) -> Arc<dyn rustls::server::danger::ClientCertVerifier> {
        let mesh_mtime = std::fs::metadata(pki::mesh_ca_cert_path(&self.pki_dir))
            .and_then(|m| m.modified())
            .ok();
        let prev_mtime = std::fs::metadata(pki::mesh_ca_previous_cert_path(&self.pki_dir))
            .and_then(|m| m.modified())
            .ok();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.mesh_mtime != mesh_mtime || state.prev_mtime != prev_mtime {
            match Self::build(&self.pki_dir) {
                Ok(v) => {
                    state.inner = v;
                    state.mesh_mtime = mesh_mtime;
                    state.prev_mtime = prev_mtime;
                    info!("[mesh] reloaded mesh client cert verifier (CA changed on disk)");
                }
                Err(e) => warn!("[mesh] mesh CA reload failed: {e:#}; using cached verifier"),
            }
        }
        Arc::clone(&state.inner)
    }
}

impl rustls::server::danger::ClientCertVerifier for HotReloadClientVerifier {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        intermediates: &[rustls::pki_types::CertificateDer<'_>],
        now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        self.current()
            .verify_client_cert(end_entity, intermediates, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.current().verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.current().verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        tls::crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }

    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        _pki: tempfile::TempDir,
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
        let client = crate::mesh_client_tls(&bundle).expect("client config");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let shutdown = CancellationToken::new();
        let tracker = TaskTracker::new();
        tokio::spawn(serve(
            listener,
            acceptor,
            shutdown.clone(),
            tracker.clone(),
            admission,
        ));
        MeshServer {
            _pki: pki,
            addr,
            client,
            shutdown,
            tracker,
        }
    }

    type MeshClient = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

    async fn connect_and_request(server: &MeshServer) -> MeshClient {
        let tcp = tokio::net::TcpStream::connect(server.addr)
            .await
            .expect("connect");
        let sni = rustls::pki_types::ServerName::try_from(pki::MESH_SERVER_SAN).expect("sni");
        let mut tls = tokio_rustls::TlsConnector::from(Arc::new(server.client.clone()))
            .connect(sni, tcp)
            .await
            .expect("client handshake");
        let request = wire::jsonrpc::Request::new(1, "mesh/unsupported-test-method", None);
        write_frame(&mut tls, &serde_json::to_vec(&request).expect("serialize"))
            .await
            .expect("write request");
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
        let tcp = tokio::net::TcpStream::connect(server.addr)
            .await
            .expect("connect");
        let sni = rustls::pki_types::ServerName::try_from(pki::MESH_SERVER_SAN).expect("sni");
        let mut tls = tokio_rustls::TlsConnector::from(Arc::new(server.client.clone()))
            .connect(sni, tcp)
            .await
            .expect("client handshake");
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
        let server = mesh_server(ConnectionAdmission::with_handshake_timeout(
            1,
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
    async fn sockets_over_the_global_cap_are_closed_without_a_task() {
        let server = mesh_server(ConnectionAdmission::new(1, MAX_CONNECTIONS_PER_PEER)).await;
        let mut admitted = connect_and_request(&server).await;
        let mut over_cap = stalled_socket(&server).await;
        assert!(socket_closed(&mut over_cap).await);
        assert_eq!(server.tracker.len(), 1);
        assert!(!server_closed(&mut admitted).await);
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

    #[test]
    fn supported_verify_schemes_pre_pair_does_not_panic() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        let verifier = HotReloadClientVerifier::new(pki.path()).expect("verifier");
        let schemes =
            rustls::server::danger::ClientCertVerifier::supported_verify_schemes(&verifier);
        assert!(
            !schemes.is_empty(),
            "pre-pair verifier must advertise real signature schemes, not panic/empty"
        );
    }

    fn install_provider() {
        tls::ensure_crypto_provider();
    }

    #[test]
    fn resolver_loads_server_and_bootstrap_certified_keys() {
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let _acceptor = build_acceptor(pki.path()).expect("acceptor");

        let resolver = HotReloadResolver::new(pki.path());
        let server_ck = resolver.load_mesh_server_ck().expect("server ck");
        assert!(
            !server_ck.cert.is_empty(),
            "server certified key must carry a non-empty chain"
        );
        let boot_ck = resolver.load_bootstrap_ck().expect("bootstrap ck");
        assert!(
            !boot_ck.cert.is_empty(),
            "bootstrap certified key must carry a non-empty chain"
        );
        let ca_pem = std::fs::read_to_string(pki::mesh_ca_cert_path(pki.path())).expect("read ca");
        assert_eq!(boot_ck.cert.len(), 2);
        assert_eq!(
            pki::mesh_ca_pin_der(boot_ck.cert[1].as_ref()),
            pki::mesh_ca_pin(&ca_pem).unwrap()
        );
    }

    #[test]
    fn resolver_missing_files_error() {
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        let resolver = HotReloadResolver::new(pki.path());
        assert!(
            resolver.load_mesh_server_ck().is_err(),
            "loading a server cert with no files on disk must error"
        );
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
        let client_cfg = crate::mesh_client_tls(&bundle).expect("client config");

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
        let client_cfg = crate::mesh_client_tls(&bundle).expect("client config");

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

    #[test]
    fn resolver_reuses_the_cached_key_until_a_file_changes() {
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let resolver = HotReloadResolver::new(pki.path());
        let first = resolver.load_mesh_server_ck().expect("server ck");
        let again = resolver.load_mesh_server_ck().expect("server ck");
        assert!(Arc::ptr_eq(&first, &again));

        pki::reissue_mesh_server_cert(pki.path(), "test-host").expect("reissue");
        let rotated = resolver.load_mesh_server_ck().expect("server ck");
        assert!(!Arc::ptr_eq(&first, &rotated));
        assert_ne!(first.cert, rotated.cert);
    }

    #[test]
    fn verifier_accepts_mesh_issued_rejects_foreign_cert() {
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        pki::load_or_init_bootstrap_cert(pki.path()).expect("bootstrap cert");

        let verifier = HotReloadClientVerifier::new(pki.path()).expect("verifier");
        let now = rustls::pki_types::UnixTime::now();

        let client_pem =
            std::fs::read_to_string(pki::mesh_client_cert_path(pki.path())).expect("read");
        let client_der = certs(&mut client_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        rustls::server::danger::ClientCertVerifier::verify_client_cert(
            &verifier,
            &client_der,
            &[],
            now,
        )
        .expect("mesh-issued client cert must verify");

        let boot_pem = std::fs::read_to_string(pki::bootstrap_cert_path(pki.path())).expect("read");
        let boot_der = certs(&mut boot_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        let rejected = rustls::server::danger::ClientCertVerifier::verify_client_cert(
            &verifier,
            &boot_der,
            &[],
            now,
        );
        assert!(
            rejected.is_err(),
            "a cert not signed by the mesh CA must be rejected"
        );
    }

    #[test]
    fn verifier_rejects_an_expired_mesh_issued_cert() {
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let verifier = HotReloadClientVerifier::new(pki.path()).expect("verifier");
        let client_pem =
            std::fs::read_to_string(pki::mesh_client_cert_path(pki.path())).expect("read");
        let client_der = certs(&mut client_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        let days = pki::cert_days_remaining(&client_pem).expect("days");
        let after_expiry = rustls::pki_types::UnixTime::since_unix_epoch(Duration::from_secs(
            u64::try_from(utils::time::now().unix_seconds() + (days + 2) * 86_400).unwrap(),
        ));
        let rejected = rustls::server::danger::ClientCertVerifier::verify_client_cert(
            &verifier,
            &client_der,
            &[],
            after_expiry,
        );
        assert!(rejected.is_err(), "an expired mesh cert must be rejected");
    }

    #[test]
    fn verifier_static_policy() {
        use rustls::server::danger::ClientCertVerifier;
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        let verifier = HotReloadClientVerifier::new(pki.path()).expect("verifier");
        assert!(verifier.root_hint_subjects().is_empty());
        assert!(verifier.offer_client_auth());
        assert!(!verifier.client_auth_mandatory());
    }

    #[test]
    fn verifier_hot_reloads_when_ca_appears() {
        install_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        let verifier = HotReloadClientVerifier::new(pki.path()).expect("verifier");
        let now = rustls::pki_types::UnixTime::now();

        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let client_pem =
            std::fs::read_to_string(pki::mesh_client_cert_path(pki.path())).expect("read");
        let client_der = certs(&mut client_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");

        rustls::server::danger::ClientCertVerifier::verify_client_cert(
            &verifier,
            &client_der,
            &[],
            now,
        )
        .expect("verifier must hot-reload and trust the freshly-written CA");
    }
}
