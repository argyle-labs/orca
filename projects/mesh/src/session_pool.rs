use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};
use system::system_id::SystemId;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use wire::framing::{read_frame, write_frame};
use wire::jsonrpc::{Message, Request, RpcResponse};

use crate::mesh_listener::SESSION_IDLE;

const SESSIONS_PER_PEER: usize = 4;
const MAX_PEERS: usize = 64;
const SINGLE_CALL_ID: u64 = 1;

pub(crate) type MeshStream = tokio_rustls::client::TlsStream<TcpStream>;

#[async_trait::async_trait]
pub(crate) trait Connector: Send + Sync + std::fmt::Debug {
    async fn connect(&self, endpoint: &str) -> Result<MeshStream>;
}

#[derive(Debug)]
struct MeshTlsConnector;

#[async_trait::async_trait]
impl Connector for MeshTlsConnector {
    async fn connect(&self, endpoint: &str) -> Result<MeshStream> {
        crate::connect_mesh_tls(endpoint).await
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PeerKey {
    pub(crate) system: SystemId,
    pub(crate) endpoint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dial {
    Pooled(PeerKey),
    Once(String),
}

pub(crate) fn dial_for(endpoint: &str, peer: Option<&str>) -> Dial {
    peer.filter(|p| pki::mesh_compat::advertises_keep_alive(p))
        .and_then(|p| p.parse::<SystemId>().ok())
        .map_or_else(
            || Dial::Once(endpoint.to_owned()),
            |system| {
                Dial::Pooled(PeerKey {
                    system,
                    endpoint: endpoint.to_owned(),
                })
            },
        )
}

#[derive(Debug)]
pub(crate) struct MismatchedResponseId {
    pub(crate) expected: u64,
    pub(crate) received: String,
}

impl std::fmt::Display for MismatchedResponseId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "mesh session answered request {} with response id {}",
            self.expected, self.received
        )
    }
}

impl std::error::Error for MismatchedResponseId {}

fn request_envelope<P: Serialize + Sync>(
    id: u64,
    method: &str,
    params: Option<&P>,
) -> Result<Vec<u8>> {
    let params = params
        .map(serde_json::to_value)
        .transpose()
        .context("serialize request params")?;
    serde_json::to_vec(&Request::new(id, method, params)).context("serialize request")
}

async fn send_request<S>(stream: &mut S, envelope: &[u8]) -> Result<()>
where
    S: AsyncWrite + Unpin + Send,
{
    write_frame(stream, envelope)
        .await
        .context("write request frame")
}

async fn read_response<S>(
    stream: &mut S,
    id: u64,
    method: &str,
    timeout: Duration,
) -> Result<RpcResponse>
where
    S: AsyncRead + Unpin + Send,
{
    let raw = tokio::time::timeout(timeout, read_frame(stream))
        .await
        .with_context(|| format!("{method} read timed out"))?
        .context("read response")?;
    let msg: Message =
        serde_json::from_slice(&raw).context("parse response as JSON-RPC Message")?;
    let Message::Response(resp) = msg else {
        anyhow::bail!("unexpected message type in response to {method}");
    };
    if resp.id != id {
        return Err(MismatchedResponseId {
            expected: id,
            received: resp.id.to_string(),
        }
        .into());
    }
    Ok(resp)
}

#[derive(Debug)]
struct Session {
    stream: MeshStream,
    last_id: u64,
    idle_since: Instant,
}

impl Session {
    fn new(stream: MeshStream) -> Self {
        Self {
            stream,
            last_id: 0,
            idle_since: Instant::now(),
        }
    }

    const fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn still_open(mut self) -> Option<Self> {
        let mut probe = [0_u8; 1];
        let mut buf = ReadBuf::new(&mut probe);
        let mut cx = std::task::Context::from_waker(Waker::noop());
        matches!(
            Pin::new(&mut self.stream).poll_read(&mut cx, &mut buf),
            Poll::Pending
        )
        .then_some(self)
    }
}

#[derive(Debug)]
struct PeerSessions {
    permits: Arc<Semaphore>,
    idle: Vec<Session>,
    last_used: Instant,
}

impl PeerSessions {
    fn new(now: Instant) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(SESSIONS_PER_PEER)),
            idle: Vec::new(),
            last_used: now,
        }
    }

    fn in_flight(&self) -> bool {
        self.permits.available_permits() < SESSIONS_PER_PEER
    }
}

#[derive(Debug)]
pub(crate) struct SessionPool {
    connector: Arc<dyn Connector>,
    idle_after: Duration,
    peers: Mutex<HashMap<PeerKey, PeerSessions>>,
}

impl Default for SessionPool {
    fn default() -> Self {
        Self::new(Arc::new(MeshTlsConnector), SESSION_IDLE)
    }
}

static SHARED: LazyLock<SessionPool> = LazyLock::new(SessionPool::default);

pub(crate) fn shared() -> &'static SessionPool {
    &SHARED
}

impl SessionPool {
    pub(crate) fn new(connector: Arc<dyn Connector>, idle_after: Duration) -> Self {
        Self {
            connector,
            idle_after,
            peers: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) async fn call<P: Serialize + Sync>(
        &self,
        dial: &Dial,
        method: &str,
        params: Option<&P>,
        timeout: Duration,
    ) -> Result<RpcResponse> {
        match dial {
            Dial::Once(endpoint) => {
                let mut stream = self.connector.connect(endpoint).await?;
                send_request(
                    &mut stream,
                    &request_envelope(SINGLE_CALL_ID, method, params)?,
                )
                .await?;
                read_response(&mut stream, SINGLE_CALL_ID, method, timeout).await
            }
            Dial::Pooled(key) => self.call_pooled(key, method, params, timeout).await,
        }
    }

    async fn call_pooled<P: Serialize + Sync>(
        &self,
        key: &PeerKey,
        method: &str,
        params: Option<&P>,
        timeout: Duration,
    ) -> Result<RpcResponse> {
        let permits = self.permits(key);
        let _permit = permits
            .acquire()
            .await
            .context("mesh session pool closed")?;
        let reused = self.take_idle(key).and_then(Session::still_open);
        let redial_allowed = reused.is_some();
        let mut session = match reused {
            Some(session) => session,
            None => self.dial(key).await?,
        };
        let mut id = session.next_id();
        if let Err(e) =
            send_request(&mut session.stream, &request_envelope(id, method, params)?).await
        {
            if !redial_allowed {
                return Err(e);
            }
            session = self.dial(key).await?;
            id = session.next_id();
            send_request(&mut session.stream, &request_envelope(id, method, params)?).await?;
        }
        let response = read_response(&mut session.stream, id, method, timeout).await?;
        session.idle_since = Instant::now();
        self.put_back(key, session);
        Ok(response)
    }

    async fn dial(&self, key: &PeerKey) -> Result<Session> {
        Ok(Session::new(self.connector.connect(&key.endpoint).await?))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<PeerKey, PeerSessions>> {
        self.peers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn permits(&self, key: &PeerKey) -> Arc<Semaphore> {
        let now = Instant::now();
        let mut peers = self.lock();
        self.prune(&mut peers, now);
        if !peers.contains_key(key) && peers.len() >= MAX_PEERS {
            evict_least_recent(&mut peers);
        }
        let entry = peers
            .entry(key.clone())
            .or_insert_with(|| PeerSessions::new(now));
        entry.last_used = now;
        let permits = Arc::clone(&entry.permits);
        drop(peers);
        permits
    }

    fn take_idle(&self, key: &PeerKey) -> Option<Session> {
        self.lock().get_mut(key).and_then(|p| p.idle.pop())
    }

    fn put_back(&self, key: &PeerKey, session: Session) {
        if let Some(peer) = self.lock().get_mut(key) {
            peer.idle.push(session);
        }
    }

    fn prune(&self, peers: &mut HashMap<PeerKey, PeerSessions>, now: Instant) {
        let idle_after = self.idle_after;
        peers.retain(|_, peer| {
            peer.idle
                .retain(|s| now.duration_since(s.idle_since) < idle_after);
            !peer.idle.is_empty()
                || peer.in_flight()
                || now.duration_since(peer.last_used) < idle_after
        });
    }
}

fn evict_least_recent(peers: &mut HashMap<PeerKey, PeerSessions>) {
    let oldest = peers
        .iter()
        .min_by_key(|(_, peer)| peer.last_used)
        .map(|(key, _)| key.clone());
    if let Some(key) = oldest {
        peers.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;
    use tokio_util::task::TaskTracker;

    const CALL_TIMEOUT: Duration = Duration::from_secs(5);

    #[derive(Debug)]
    struct CountingConnector {
        addr: std::net::SocketAddr,
        config: Arc<rustls::ClientConfig>,
        handshakes: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Connector for CountingConnector {
        async fn connect(&self, _endpoint: &str) -> Result<MeshStream> {
            self.handshakes.fetch_add(1, Ordering::SeqCst);
            let tcp = TcpStream::connect(self.addr).await?;
            let sni = rustls::pki_types::ServerName::try_from(pki::MESH_SERVER_SAN)?.to_owned();
            Ok(tokio_rustls::TlsConnector::from(Arc::clone(&self.config))
                .connect(sni, tcp)
                .await?)
        }
    }

    struct Mesh {
        _home: tempfile::TempDir,
        connector: Arc<CountingConnector>,
        shutdown: CancellationToken,
        tracker: TaskTracker,
    }

    impl Mesh {
        async fn start(server_idle: Duration) -> Self {
            tls::ensure_crypto_provider();
            let home = tempfile::tempdir().unwrap();
            system::host_identity::init(home.path()).ok();
            let db_path = home.path().join("pool-test.db");
            db::set_thread_db_path(db_path.to_str());
            let pki = home.path().join("pki");
            pki::init_mesh_ca(&pki, "test-host").unwrap();
            let acceptor = crate::mesh_listener::build_acceptor(&pki).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let shutdown = CancellationToken::new();
            let tracker = TaskTracker::new();
            tokio::spawn(crate::mesh_listener::serve(
                listener,
                acceptor,
                shutdown.clone(),
                tracker.clone(),
                server_idle,
            ));
            let bundle = pki::load_mesh_client(&pki).unwrap();
            let config = Arc::new(pki::mesh_tls::mesh_client_config(&bundle).unwrap());
            Self {
                _home: home,
                connector: Arc::new(CountingConnector {
                    addr,
                    config,
                    handshakes: AtomicUsize::new(0),
                }),
                shutdown,
                tracker,
            }
        }

        fn pool(&self, idle_after: Duration) -> SessionPool {
            let connector: Arc<CountingConnector> = Arc::clone(&self.connector);
            SessionPool::new(connector, idle_after)
        }

        fn handshakes(&self) -> usize {
            self.connector.handshakes.load(Ordering::SeqCst)
        }
    }

    fn pooled() -> Dial {
        Dial::Pooled(PeerKey {
            system: utils::id::new().parse().unwrap(),
            endpoint: "127.0.0.1".to_owned(),
        })
    }

    async fn ping(pool: &SessionPool, dial: &Dial) -> Result<crate::MeshPingResult> {
        let resp = pool
            .call(dial, crate::MESH_PING_METHOD, None::<&()>, CALL_TIMEOUT)
            .await?;
        Ok(serde_json::from_value(resp.result.context("no result")?)?)
    }

    impl SessionPool {
        fn idle_sessions(&self) -> usize {
            let mut peers = self.lock();
            self.prune(&mut peers, Instant::now());
            peers.values().map(|p| p.idle.len()).sum()
        }

        fn take_any_idle(&self) -> (PeerKey, Session) {
            let mut peers = self.lock();
            let taken = peers
                .iter_mut()
                .find_map(|(key, p)| p.idle.pop().map(|s| (key.clone(), s)));
            drop(peers);
            taken.unwrap()
        }
    }

    #[test]
    fn only_a_peer_advertising_keep_alive_is_pooled() {
        let peer = utils::id::new();
        assert_eq!(
            dial_for("10.0.0.5", Some(&peer)),
            Dial::Once("10.0.0.5".to_owned())
        );
        pki::mesh_compat::record_keep_alive(&peer, true);
        assert!(matches!(dial_for("10.0.0.5", Some(&peer)), Dial::Pooled(_)));
        assert_eq!(
            dial_for("10.0.0.5", None),
            Dial::Once("10.0.0.5".to_owned())
        );
        pki::mesh_compat::record_keep_alive(&peer, false);
        assert_eq!(
            dial_for("10.0.0.5", Some(&peer)),
            Dial::Once("10.0.0.5".to_owned())
        );
    }

    #[tokio::test]
    async fn sequential_calls_on_a_keep_alive_peer_share_one_handshake() {
        let mesh = Mesh::start(SESSION_IDLE).await;
        let pool = mesh.pool(SESSION_IDLE);
        let dial = pooled();
        for _ in 0..10 {
            assert!(ping(&pool, &dial).await.unwrap().keep_alive.0);
        }
        assert_eq!(mesh.handshakes(), 1);
    }

    #[tokio::test]
    async fn a_peer_without_keep_alive_gets_one_connection_per_call() {
        let mesh = Mesh::start(SESSION_IDLE).await;
        let pool = mesh.pool(SESSION_IDLE);
        let dial = Dial::Once("127.0.0.1".to_owned());
        for _ in 0..10 {
            ping(&pool, &dial).await.unwrap();
        }
        assert_eq!(mesh.handshakes(), 10);
        assert_eq!(pool.idle_sessions(), 0);
    }

    #[tokio::test]
    async fn an_idle_session_expires_on_both_sides() {
        let idle = Duration::from_millis(200);
        let mesh = Mesh::start(idle).await;
        let pool = mesh.pool(idle);
        ping(&pool, &pooled()).await.unwrap();
        mesh.tracker.close();
        tokio::time::timeout(Duration::from_secs(5), mesh.tracker.wait())
            .await
            .expect("server ends the idle session");
        assert_eq!(pool.idle_sessions(), 0);
    }

    #[tokio::test]
    async fn a_mismatched_response_id_evicts_the_session() {
        let mesh = Mesh::start(SESSION_IDLE).await;
        let pool = mesh.pool(SESSION_IDLE);
        let dial = pooled();
        ping(&pool, &dial).await.unwrap();
        let (key, mut session) = pool.take_any_idle();
        let stray =
            serde_json::to_vec(&Request::new(999_u64, crate::MESH_PING_METHOD, None)).unwrap();
        write_frame(&mut session.stream, &stray).await.unwrap();
        pool.put_back(&key, session);

        let err = ping(&pool, &dial).await.unwrap_err();
        let mismatch = err.downcast_ref::<MismatchedResponseId>().unwrap();
        assert_eq!((mismatch.expected, mismatch.received.as_str()), (2, "999"));
        assert_eq!(pool.idle_sessions(), 0);
        ping(&pool, &dial).await.unwrap();
        assert_eq!(mesh.handshakes(), 2);
    }

    #[tokio::test]
    async fn a_dead_pooled_session_redials_once_without_resending() {
        let mesh = Mesh::start(Duration::from_millis(100)).await;
        let pool = mesh.pool(SESSION_IDLE);
        let dial = pooled();
        ping(&pool, &dial).await.unwrap();
        mesh.tracker.close();
        tokio::time::timeout(Duration::from_secs(5), mesh.tracker.wait())
            .await
            .expect("server closes the session");
        mesh.tracker.reopen();

        ping(&pool, &dial).await.unwrap();
        assert_eq!(mesh.handshakes(), 2);
        let (_, session) = pool.take_any_idle();
        assert_eq!(session.last_id, 1);
    }

    #[tokio::test]
    async fn concurrent_calls_use_at_most_four_sessions() {
        let mesh = Mesh::start(SESSION_IDLE).await;
        let pool = mesh.pool(SESSION_IDLE);
        let dial = pooled();
        let calls = (0..8).map(|_| ping(&pool, &dial));
        for result in futures::future::join_all(calls).await {
            result.unwrap();
        }
        assert!(
            mesh.handshakes() <= SESSIONS_PER_PEER,
            "{}",
            mesh.handshakes()
        );
        assert!(pool.idle_sessions() <= SESSIONS_PER_PEER);
        mesh.shutdown.cancel();
    }
}
