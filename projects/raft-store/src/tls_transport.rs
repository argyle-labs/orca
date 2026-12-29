use crate::handler::{Caller, RaftHandler};
use crate::protocol::{RaftRequest, RaftResponse};
use anyhow::Context;
use rustls::pki_types::ServerName;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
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
        if let Some(mut idle) = self.stream.take() {
            match exchange(&mut idle, &request).await {
                Ok(response) => {
                    self.stream = Some(idle);
                    return Ok(response);
                }
                Err(error) => {
                    tracing::debug!(error = %format!("{error:#}"), addr = %self.addr, "[raft] idle connection failed; redialing");
                }
            }
        }
        let mut stream = self.dial().await?;
        let response = exchange(&mut stream, &request).await?;
        self.stream = Some(stream);
        Ok(response)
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

async fn exchange(
    stream: &mut TlsStream<TcpStream>,
    request: &RaftRequest,
) -> anyhow::Result<RaftResponse> {
    write_request(stream, request).await?;
    Ok(serde_json::from_slice(&read_frame(stream).await?)?)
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
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, _)) = accepted else { continue };
                let Ok(handshake) = Arc::clone(&handshakes).try_acquire_owned() else { continue };
                connections.spawn(serve_connection(acceptor.clone(), tcp, Arc::clone(&handler), ConnectionPermits { handshake, connections: Arc::clone(&limit) }));
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

struct ConnectionPermits {
    handshake: OwnedSemaphorePermit,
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
