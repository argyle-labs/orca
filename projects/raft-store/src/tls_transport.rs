use crate::handler::{Caller, RaftHandler};
use crate::protocol::{RaftRequest, RaftResponse};
use anyhow::Context;
use rustls::pki_types::ServerName;
use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use tokio_rustls::client::TlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use utils::sync::LockExt;
use wire::framing::{read_frame, write_frame};

const MAX_CONNECTIONS: usize = 64;
const MAX_HANDSHAKES: usize = 128;
const MAX_HANDSHAKES_PER_SOURCE: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_mins(1);
const CLIENT_IDLE_LIMIT: Duration = Duration::from_secs(45);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const IPV6_SOURCE_PREFIX: u128 = !0 << 64;

type SourceClassifier = Arc<dyn Fn(SocketAddr) -> IpAddr + Send + Sync>;

#[derive(Clone)]
pub struct RaftTls {
    connector: TlsConnector,
    acceptor: TlsAcceptor,
    source_of: SourceClassifier,
}

impl fmt::Debug for RaftTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RaftTls").finish_non_exhaustive()
    }
}

impl RaftTls {
    pub fn from_mesh_pki(pki_dir: &Path) -> anyhow::Result<Self> {
        let client = pki::mesh_tls::mesh_client_config(&pki::load_mesh_client(pki_dir)?, &[])?;
        let server = pki::mesh_tls::mesh_server_config(pki_dir, &[])?;
        Ok(Self {
            connector: TlsConnector::from(Arc::new(client)),
            acceptor: TlsAcceptor::from(Arc::new(server)),
            source_of: Arc::new(|peer: SocketAddr| source_key(peer.ip())),
        })
    }

    #[must_use]
    pub fn with_source_classifier(
        mut self,
        source_of: impl Fn(SocketAddr) -> IpAddr + Send + Sync + 'static,
    ) -> Self {
        self.source_of = Arc::new(source_of);
        self
    }

    pub(crate) fn connect(&self, addr: &str, expect: Option<&str>) -> TlsConn {
        TlsConn {
            connector: self.connector.clone(),
            addr: addr.to_owned(),
            expect: expect.map(str::to_owned),
            stream: None,
            last_used: Instant::now(),
        }
    }

    pub(crate) async fn serve(
        &self,
        addr: &str,
        handler: Arc<RaftHandler>,
    ) -> anyhow::Result<(JoinHandle<()>, String)> {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind raft listener {addr}"))?;
        let bound = listener.local_addr()?.to_string();
        let task = tokio::spawn(accept_loop(
            listener,
            self.acceptor.clone(),
            Arc::clone(&self.source_of),
            handler,
        ));
        Ok((task, bound))
    }
}

pub(crate) struct TlsConn {
    connector: TlsConnector,
    addr: String,
    expect: Option<String>,
    stream: Option<TlsStream<TcpStream>>,
    last_used: Instant,
}

impl fmt::Debug for TlsConn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsConn")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl TlsConn {
    pub(crate) async fn call(&mut self, request: RaftRequest) -> anyhow::Result<RaftResponse> {
        let (mut stream, reused) = match self.reusable() {
            Some(mut idle) => match write_request(&mut idle, &request).await {
                Ok(()) => (idle, true),
                Err(error) => {
                    tracing::debug!(error = %format!("{error:#}"), addr = %self.addr, "[raft] idle connection failed; redialing");
                    (self.redial(&request).await?, false)
                }
            },
            None => (self.redial(&request).await?, false),
        };
        let mut answer = read_response_unless_closed(&mut stream).await;
        if reused && matches!(answer, Ok(None)) {
            tracing::debug!(addr = %self.addr, "[raft] reused connection closed before reading; redialing");
            stream = self.redial(&request).await?;
            answer = read_response_unless_closed(&mut stream).await;
        }
        let response = answer
            .and_then(|response| response.context("peer closed the connection"))
            .with_context(|| {
                format!(
                    "raft request sent to {} but its outcome is unknown",
                    self.addr
                )
            })?;
        self.stream = Some(stream);
        self.last_used = Instant::now();
        Ok(response)
    }

    fn reusable(&mut self) -> Option<TlsStream<TcpStream>> {
        let idle = self.stream.take()?;
        if self.last_used.elapsed() >= CLIENT_IDLE_LIMIT || peer_closed(&idle) {
            tracing::debug!(addr = %self.addr, "[raft] idle connection stale; redialing");
            return None;
        }
        Some(idle)
    }

    async fn redial(&self, request: &RaftRequest) -> anyhow::Result<TlsStream<TcpStream>> {
        let mut stream = self.dial().await?;
        write_request(&mut stream, request).await?;
        Ok(stream)
    }

    pub(crate) async fn server_system(&self) -> anyhow::Result<String> {
        server_system(&self.connect_tls().await?)
    }

    async fn connect_tls(&self) -> anyhow::Result<TlsStream<TcpStream>> {
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&self.addr))
            .await
            .with_context(|| format!("connect {} timed out", self.addr))??;
        tcp.set_nodelay(true)?;
        let sni = ServerName::try_from(pki::MESH_SERVER_SAN)?.to_owned();
        Ok(self.connector.connect(sni, tcp).await?)
    }

    async fn dial(&self) -> anyhow::Result<TlsStream<TcpStream>> {
        let stream = self.connect_tls().await?;
        if let Some(expected) = &self.expect {
            let presented = server_system(&stream)?;
            anyhow::ensure!(
                presented == *expected,
                "{} presents the mesh certificate of {presented}, not its member {expected}",
                self.addr
            );
        }
        Ok(stream)
    }
}

fn server_system(stream: &TlsStream<TcpStream>) -> anyhow::Result<String> {
    let leaf = stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(<[_]>::first)
        .context("raft peer presented no mesh server certificate")?;
    pki::mesh_server_identity(leaf)?.context("raft peer cert names no mesh system")
}

fn peer_closed(stream: &TlsStream<TcpStream>) -> bool {
    !matches!(
        stream.get_ref().0.try_read(&mut [0; 1]),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    )
}

const fn source_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & IPV6_SOURCE_PREFIX)),
        v4 @ IpAddr::V4(_) => v4,
    }
}

pub(crate) async fn read_response_unless_closed<R: AsyncRead + Unpin>(
    r: &mut R,
) -> anyhow::Result<Option<RaftResponse>> {
    let mut first = [0; 1];
    if r.read(&mut first).await? == 0 {
        return Ok(None);
    }
    let frame = read_frame(&mut first.as_slice().chain(r)).await?;
    Ok(Some(serde_json::from_slice(&frame)?))
}

pub(crate) async fn write_request<W: AsyncWrite + Unpin>(
    w: &mut W,
    request: &RaftRequest,
) -> anyhow::Result<()> {
    write_frame(w, &serde_json::to_vec(request)?).await?;
    if let RaftRequest::SnapshotChunk { bytes, .. } = request {
        write_frame(w, bytes).await?;
    }
    Ok(())
}

pub(crate) async fn read_request<R: AsyncRead + Unpin>(r: &mut R) -> anyhow::Result<RaftRequest> {
    let mut request: RaftRequest = serde_json::from_slice(&read_frame(r).await?)?;
    if let RaftRequest::SnapshotChunk { bytes, .. } = &mut request {
        *bytes = read_frame(r).await?;
    }
    Ok(request)
}

async fn accept_loop(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    source_of: SourceClassifier,
    handler: Arc<RaftHandler>,
) {
    let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let handshakes = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    let sources = SourceHandshakes::default();
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else { continue };
                let Some(source) = sources.try_acquire(source_of(peer)) else { continue };
                let Ok(handshake) = Arc::clone(&handshakes).try_acquire_owned() else { continue };
                connections.spawn(serve_connection(acceptor.clone(), tcp, Arc::clone(&handler), ConnectionPermits { handshake, source, connections: Arc::clone(&limit) }));
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

#[derive(Clone, Default)]
struct SourceHandshakes(Arc<Mutex<HashMap<IpAddr, usize>>>);

impl SourceHandshakes {
    fn try_acquire(&self, ip: IpAddr) -> Option<SourcePermit> {
        let mut counts = self.0.locked();
        let count = counts.entry(ip).or_default();
        if *count >= MAX_HANDSHAKES_PER_SOURCE {
            return None;
        }
        *count += 1;
        drop(counts);
        Some(SourcePermit {
            ip,
            sources: self.clone(),
        })
    }

    fn release(&self, ip: IpAddr) {
        let mut counts = self.0.locked();
        if let Some(count) = counts.get_mut(&ip) {
            *count -= 1;
            if *count == 0 {
                counts.remove(&ip);
            }
        }
    }
}

struct SourcePermit {
    ip: IpAddr,
    sources: SourceHandshakes,
}

impl Drop for SourcePermit {
    fn drop(&mut self) {
        self.sources.release(self.ip);
    }
}

struct ConnectionPermits {
    handshake: OwnedSemaphorePermit,
    source: SourcePermit,
    connections: Arc<Semaphore>,
}

async fn serve_connection(
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    handler: Arc<RaftHandler>,
    limits: ConnectionPermits,
) {
    if let Err(error) = exchange_requests(acceptor, tcp, &handler, limits).await {
        tracing::debug!(error = %format!("{error:#}"), "[raft] connection closed");
    }
}

async fn exchange_requests(
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    handler: &RaftHandler,
    limits: ConnectionPermits,
) -> anyhow::Result<()> {
    tcp.set_nodelay(true)?;
    let mut tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
        .await
        .context("raft tls handshake timed out")??;
    drop(limits.handshake);
    drop(limits.source);
    let leaf = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(<[_]>::first)
        .context("raft peer presented no mesh client certificate")?;
    let caller = Caller::Peer(
        pki::mesh_server_identity(leaf)?.context("raft peer cert names no mesh system")?,
    );
    let _permit = limits
        .connections
        .try_acquire_owned()
        .context("raft connection limit reached")?;
    loop {
        let request = tokio::time::timeout(IDLE_TIMEOUT, read_request(&mut tls))
            .await
            .context("raft connection idle")??;
        let response = handler.handle(&caller, request).await;
        tokio::time::timeout(
            WRITE_TIMEOUT,
            write_frame(&mut tls, &serde_json::to_vec(&response)?),
        )
        .await
        .context("raft response write timed out")??;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;
    use tokio::io::AsyncWriteExt;

    impl SourceHandshakes {
        fn try_acquire_from(&self, ip: IpAddr) -> Option<SourcePermit> {
            self.try_acquire(source_key(ip))
        }
    }

    fn exhaust(sources: &SourceHandshakes, ip: IpAddr) -> Vec<SourcePermit> {
        (0..MAX_HANDSHAKES_PER_SOURCE)
            .filter_map(|_| sources.try_acquire_from(ip))
            .collect()
    }

    #[tokio::test]
    async fn stream_closed_before_any_response_byte_reads_as_closed() -> anyhow::Result<()> {
        assert!(
            read_response_unless_closed(&mut [].as_slice())
                .await?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn ipv4_mapped_ipv6_shares_the_ipv4_source() -> anyhow::Result<()> {
        let sources = SourceHandshakes::default();
        let held = exhaust(&sources, "10.0.0.1".parse()?);
        assert_eq!(held.len(), MAX_HANDSHAKES_PER_SOURCE);
        assert!(
            sources
                .try_acquire_from("::ffff:10.0.0.1".parse()?)
                .is_none()
        );
        assert!(
            sources
                .try_acquire_from("::ffff:10.0.0.2".parse()?)
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn ipv6_sources_are_grouped_by_64_prefix() -> anyhow::Result<()> {
        let sources = SourceHandshakes::default();
        let held = exhaust(&sources, "2001:db8:1:2::1".parse()?);
        assert_eq!(held.len(), MAX_HANDSHAKES_PER_SOURCE);
        assert!(
            sources
                .try_acquire_from("2001:db8:1:2:ffff::9".parse()?)
                .is_none()
        );
        assert!(
            sources
                .try_acquire_from("2001:db8:1:3::1".parse()?)
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn one_source_cannot_hold_more_than_its_handshake_share() {
        let sources = SourceHandshakes::default();
        let flooder = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let held: Vec<_> = (0..MAX_HANDSHAKES_PER_SOURCE)
            .filter_map(|_| sources.try_acquire_from(flooder))
            .collect();
        assert_eq!(held.len(), MAX_HANDSHAKES_PER_SOURCE);
        assert!(sources.try_acquire_from(flooder).is_none());
        let peer = sources.try_acquire_from(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)));
        assert!(peer.is_some());
        drop(held);
        assert!(sources.try_acquire_from(flooder).is_some());
        drop(peer);
        assert!(sources.0.locked().is_empty());
    }

    async fn answer_first_request_only(
        listener: TcpListener,
        acceptor: TlsAcceptor,
        received: Arc<AtomicUsize>,
    ) {
        while let Ok((tcp, _)) = listener.accept().await {
            let Ok(mut tls) = acceptor.accept(tcp).await else {
                continue;
            };
            while read_request(&mut tls).await.is_ok()
                && received.fetch_add(1, Ordering::SeqCst) == 0
            {
                let done = serde_json::to_vec(&RaftResponse::Done).unwrap_or_default();
                if write_frame(&mut tls, &done).await.is_err() {
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn request_lost_after_sending_is_not_resent() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        pki::init_mesh_ca(root.path(), "raft-unit")?;
        let client = RaftTls::from_mesh_pki(root.path())?;
        let server = client.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?.to_string();
        let received = Arc::new(AtomicUsize::new(0));
        let received_by_server = Arc::clone(&received);
        let serving = tokio::spawn(answer_first_request_only(
            listener,
            server.acceptor,
            received_by_server,
        ));
        let mut conn = client.connect(&addr, None);
        assert!(matches!(
            conn.call(RaftRequest::Status).await?,
            RaftResponse::Done
        ));
        let lost = conn
            .call(RaftRequest::Status)
            .await
            .err()
            .context("lost response reported success")?;
        assert!(format!("{lost:#}").contains("outcome is unknown"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(received.load(Ordering::SeqCst), 2);
        serving.abort();
        Ok(())
    }

    async fn answer_connection(acceptor: TlsAcceptor, tcp: TcpStream, close_idle_after: Duration) {
        let Ok(mut tls) = acceptor.accept(tcp).await else {
            return;
        };
        let done = serde_json::to_vec(&RaftResponse::Done).unwrap_or_default();
        loop {
            match tokio::time::timeout(close_idle_after, read_request(&mut tls)).await {
                Ok(Ok(_)) if write_frame(&mut tls, &done).await.is_ok() => {}
                Ok(Ok(_)) => return,
                Ok(Err(_)) => std::future::pending::<()>().await,
                Err(_) => {
                    drop(tls.shutdown().await);
                    return;
                }
            }
        }
    }

    async fn answer_until_idle(
        listener: TcpListener,
        acceptor: TlsAcceptor,
        close_idle_after: Duration,
        accepted: Arc<AtomicUsize>,
    ) {
        let mut connections = JoinSet::new();
        while let Ok((tcp, _)) = listener.accept().await {
            accepted.fetch_add(1, Ordering::SeqCst);
            connections.spawn(answer_connection(acceptor.clone(), tcp, close_idle_after));
        }
    }

    async fn idle_closing_server(
        close_idle_after: Duration,
    ) -> anyhow::Result<(TempDir, RaftTls, String, Arc<AtomicUsize>, JoinHandle<()>)> {
        let root = tempfile::tempdir()?;
        pki::init_mesh_ca(root.path(), "raft-unit")?;
        let client = RaftTls::from_mesh_pki(root.path())?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?.to_string();
        let accepted = Arc::new(AtomicUsize::new(0));
        let serving = tokio::spawn(answer_until_idle(
            listener,
            client.acceptor.clone(),
            close_idle_after,
            Arc::clone(&accepted),
        ));
        Ok((root, client, addr, accepted, serving))
    }

    #[tokio::test]
    async fn connection_closed_by_the_server_while_idle_is_redialed() -> anyhow::Result<()> {
        let close_idle_after = Duration::from_millis(50);
        let (_pki, client, addr, accepted, serving) = idle_closing_server(close_idle_after).await?;
        let mut conn = client.connect(&addr, None);
        assert!(matches!(
            conn.call(RaftRequest::Status).await?,
            RaftResponse::Done
        ));
        tokio::time::sleep(close_idle_after * 4).await;
        assert!(matches!(
            conn.call(RaftRequest::Status).await?,
            RaftResponse::Done
        ));
        assert_eq!(accepted.load(Ordering::SeqCst), 2);
        serving.abort();
        Ok(())
    }

    #[tokio::test]
    async fn failed_write_on_an_idle_connection_redials() -> anyhow::Result<()> {
        let (_pki, client, addr, accepted, serving) = idle_closing_server(IDLE_TIMEOUT).await?;
        let mut conn = client.connect(&addr, None);
        assert!(matches!(
            conn.call(RaftRequest::Status).await?,
            RaftResponse::Done
        ));
        let idle = conn.stream.as_mut().context("no idle connection kept")?;
        idle.get_mut().0.shutdown().await?;
        assert!(!peer_closed(idle));
        assert!(matches!(
            conn.call(RaftRequest::Status).await?,
            RaftResponse::Done
        ));
        assert_eq!(accepted.load(Ordering::SeqCst), 2);
        serving.abort();
        Ok(())
    }

    #[tokio::test]
    async fn a_revoked_member_cert_is_refused_by_the_raft_server() -> anyhow::Result<()> {
        let (pki, client, addr, _accepted, serving) = idle_closing_server(IDLE_TIMEOUT).await?;
        assert!(matches!(
            client
                .connect(&addr, None)
                .call(RaftRequest::Status)
                .await?,
            RaftResponse::Done
        ));
        let client_pem = std::fs::read_to_string(pki::mesh_client_cert_path(pki.path()))?;
        let window = pki::leaf::LeafWindow::of_pem(&client_pem)?;
        pki::revocation::write_revocations(
            pki.path(),
            &[pki::revocation::Revocation::of_serial(&window)],
        )?;
        assert!(
            client
                .connect(&addr, None)
                .call(RaftRequest::Status)
                .await
                .is_err()
        );
        serving.abort();
        Ok(())
    }
}
