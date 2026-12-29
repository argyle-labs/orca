use crate::handler::RaftHandler;
use crate::protocol::{RaftRequest, RaftResponse};
use anyhow::Context;
use rustls::pki_types::ServerName;
use rustls::server::WebPkiClientVerifier;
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
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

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
        let server = pki::load_mesh_server(pki_dir)?;
        let client = pki::load_mesh_client(pki_dir)?;
        let verifier = WebPkiClientVerifier::builder_with_provider(
            Arc::new(pki::ca_root_store(&server.ca_cert_pem)?),
            Arc::new(tls::crypto_provider()),
        )
        .build()
        .context("build raft client cert verifier")?;
        let server_config = tls::server_config(tls::TlsVersions::Tls13)?
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(pki::single_cert_resolver(pki::certified_key(
                &server.cert_pem,
                &server.key_pem,
            )?));
        let client_config = tls::client_config(tls::TlsVersions::Tls13)?
            .with_root_certificates(pki::ca_root_store(&client.ca_cert_pem)?)
            .with_client_cert_resolver(pki::single_cert_resolver(pki::certified_key(
                &client.cert_pem,
                &client.key_pem,
            )?));
        Ok(Self {
            connector: TlsConnector::from(Arc::new(client_config)),
            acceptor: TlsAcceptor::from(Arc::new(server_config)),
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
            Some(stream) => stream,
            None => self.dial().await?,
        };
        write_request(&mut stream, &request).await?;
        let response = serde_json::from_slice(&read_frame(&mut stream).await?)?;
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
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, _)) = accepted else { continue };
                let Ok(permit) = Arc::clone(&limit).try_acquire_owned() else { continue };
                connections.spawn(serve_connection(acceptor.clone(), tcp, Arc::clone(&handler), permit));
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

async fn serve_connection(
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    handler: Arc<RaftHandler>,
    _permit: OwnedSemaphorePermit,
) {
    if let Err(error) = exchange_requests(acceptor, tcp, &handler).await {
        tracing::debug!(error = %format!("{error:#}"), "[raft] connection closed");
    }
}

async fn exchange_requests(
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    handler: &RaftHandler,
) -> anyhow::Result<()> {
    tcp.set_nodelay(true)?;
    let mut tls = acceptor.accept(tcp).await?;
    loop {
        let request = read_request(&mut tls).await?;
        let response = handler.handle(request).await;
        write_frame(&mut tls, &serde_json::to_vec(&response)?).await?;
    }
}
