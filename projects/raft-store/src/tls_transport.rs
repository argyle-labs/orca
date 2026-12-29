use crate::handler::{Caller, RaftHandler};
use crate::protocol::{RaftRequest, RaftResponse};
use anyhow::Context;
use rustls::pki_types::ServerName;
use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::client::TlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use wire::framing::{read_frame, write_frame};

const MAX_CONNECTIONS: usize = 64;
const MAX_HANDSHAKES: usize = 128;
const MAX_HANDSHAKES_PER_SOURCE: usize = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_mins(1);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct RaftTls {
    connector: TlsConnector,
    acceptor: TlsAcceptor,
}

impl fmt::Debug for RaftTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RaftTls").finish_non_exhaustive()
    }
}

impl RaftTls {
    pub fn from_mesh_pki(pki_dir: &Path) -> anyhow::Result<Self> {
        let client = pki::mesh_tls::mesh_client_config(&pki::load_mesh_client(pki_dir)?)?;
        let server = pki::mesh_tls::mesh_server_config(pki_dir)?;
        Ok(Self {
            connector: TlsConnector::from(Arc::new(client)),
            acceptor: TlsAcceptor::from(Arc::new(server)),
        })
    }

    pub(crate) fn connect(&self, addr: &str) -> TlsConn {
        TlsConn {
            connector: self.connector.clone(),
            addr: addr.to_owned(),
            stream: None,
        }
    }

    pub(crate) async fn serve(
        &self,
        addr: &str,
        handler: Arc<RaftHandler>,
    ) -> anyhow::Result<JoinHandle<()>> {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind raft listener {addr}"))?;
        Ok(tokio::spawn(accept_loop(
            listener,
            self.acceptor.clone(),
            handler,
        )))
    }
}

pub(crate) struct TlsConn {
    connector: TlsConnector,
    addr: String,
    stream: Option<TlsStream<TcpStream>>,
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
        let mut stream = match self.stream.take() {
            Some(mut idle) => match write_request(&mut idle, &request).await {
                Ok(()) => idle,
                Err(error) => {
                    tracing::debug!(error = %format!("{error:#}"), addr = %self.addr, "[raft] idle connection failed; redialing");
                    self.redial(&request).await?
                }
            },
            None => self.redial(&request).await?,
        };
        let response = read_response(&mut stream).await.with_context(|| {
            format!(
                "raft request sent to {} but its outcome is unknown",
                self.addr
            )
        })?;
        self.stream = Some(stream);
        Ok(response)
    }

    async fn redial(&self, request: &RaftRequest) -> anyhow::Result<TlsStream<TcpStream>> {
        let mut stream = self.dial().await?;
        write_request(&mut stream, request).await?;
        Ok(stream)
    }

    async fn dial(&self) -> anyhow::Result<TlsStream<TcpStream>> {
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&self.addr))
            .await
            .with_context(|| format!("connect {} timed out", self.addr))??;
        tcp.set_nodelay(true)?;
        let sni = ServerName::try_from(pki::MESH_SERVER_SAN)?.to_owned();
        Ok(self.connector.connect(sni, tcp).await?)
    }
}

async fn read_response<R: AsyncRead + Unpin>(r: &mut R) -> anyhow::Result<RaftResponse> {
    Ok(serde_json::from_slice(&read_frame(r).await?)?)
}

async fn write_request<W: AsyncWrite + Unpin>(
    w: &mut W,
    request: &RaftRequest,
) -> anyhow::Result<()> {
    write_frame(w, &serde_json::to_vec(request)?).await?;
    if let RaftRequest::SnapshotChunk { bytes, .. } = request {
        write_frame(w, bytes).await?;
    }
    Ok(())
}

async fn read_request<R: AsyncRead + Unpin>(r: &mut R) -> anyhow::Result<RaftRequest> {
    let mut request: RaftRequest = serde_json::from_slice(&read_frame(r).await?)?;
    if let RaftRequest::SnapshotChunk { bytes, .. } = &mut request {
        *bytes = read_frame(r).await?;
    }
    Ok(request)
}

async fn accept_loop(listener: TcpListener, acceptor: TlsAcceptor, handler: Arc<RaftHandler>) {
    let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let handshakes = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    let sources = SourceHandshakes::default();
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else { continue };
                let Ok(handshake) = Arc::clone(&handshakes).try_acquire_owned() else { continue };
                let Some(source) = sources.try_acquire(peer.ip()) else { continue };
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
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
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
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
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

    #[test]
    fn one_source_cannot_hold_more_than_its_handshake_share() {
        let sources = SourceHandshakes::default();
        let flooder = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let held: Vec<_> = (0..MAX_HANDSHAKES_PER_SOURCE)
            .filter_map(|_| sources.try_acquire(flooder))
            .collect();
        assert_eq!(held.len(), MAX_HANDSHAKES_PER_SOURCE);
        assert!(sources.try_acquire(flooder).is_none());
        let peer = sources.try_acquire(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)));
        assert!(peer.is_some());
        drop(held);
        assert!(sources.try_acquire(flooder).is_some());
        drop(peer);
        assert!(
            sources
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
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
        let mut conn = client.connect(&addr);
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
}
