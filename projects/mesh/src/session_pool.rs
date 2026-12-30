use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};
use system::system_id::SystemId;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use wire::framing::{read_frame, write_frame};
use wire::jsonrpc::{Message, Request, RpcResponse};

use crate::mesh_listener::MESH_BUSY_CODE;

const POOL_IDLE: Duration = Duration::from_mins(1);
const POOL_LIFETIME: Duration = Duration::from_mins(10);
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
    peer.filter(|p| crate::keep_alive::advertised(p))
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

#[derive(Debug)]
pub(crate) struct ServerIdentityMismatch {
    pub(crate) expected: SystemId,
    pub(crate) presented: Option<String>,
}

impl std::fmt::Display for ServerIdentityMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.presented {
            Some(presented) => write!(
                f,
                "dialled system {} but the server presented {presented}; refusing",
                self.expected
            ),
            None => write!(
                f,
                "dialled system {} but the server presented no identity; refusing",
                self.expected
            ),
        }
    }
}

impl std::error::Error for ServerIdentityMismatch {}

#[derive(Debug)]
pub(crate) struct PeerBusy {
    pub(crate) message: String,
}

impl std::fmt::Display for PeerBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mesh peer is busy: {}", self.message)
    }
}

impl std::error::Error for PeerBusy {}

#[derive(Debug)]
struct ClosedBeforeResponse;

impl std::fmt::Display for ClosedBeforeResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("mesh session closed before any response byte arrived")
    }
}

impl std::error::Error for ClosedBeforeResponse {}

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
        .map_err(|e| e.context(ClosedBeforeResponse))
        .context("write request frame")
}

struct CountedRead<'a, S> {
    inner: &'a mut S,
    read: usize,
}

impl<S: AsyncRead + Unpin> AsyncRead for CountedRead<'_, S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut *self.inner).poll_read(cx, buf);
        self.read += buf.filled().len() - before;
        polled
    }
}

fn closed_by_peer(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|io| {
        matches!(
            io.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
        )
    })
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
    let mut counted = CountedRead {
        inner: stream,
        read: 0,
    };
    let raw = match tokio::time::timeout(timeout, read_frame(&mut counted))
        .await
        .with_context(|| format!("{method} read timed out"))?
    {
        Ok(raw) => raw,
        Err(e) if counted.read == 0 && closed_by_peer(&e) => {
            return Err(e.context(ClosedBeforeResponse));
        }
        Err(e) => return Err(e.context("read response")),
    };
    let msg: Message =
        serde_json::from_slice(&raw).context("parse response as JSON-RPC Message")?;
    let Message::Response(resp) = msg else {
        anyhow::bail!("unexpected message type in response to {method}");
    };
    if let Some(busy) = resp.error.as_ref().filter(|e| e.code == MESH_BUSY_CODE) {
        return Err(PeerBusy {
            message: busy.message.clone(),
        }
        .into());
    }
    if resp.id != id {
        return Err(MismatchedResponseId {
            expected: id,
            received: resp.id.to_string(),
        }
        .into());
    }
    Ok(resp)
}

fn check_server_identity(stream: &MeshStream, expected: &SystemId) -> Result<()> {
    let leaf = stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .context("peer presented no server cert")?;
    let presented = pki::mesh_server_identity(leaf.as_ref())?;
    if presented.as_deref() == Some(expected.as_str()) {
        return Ok(());
    }
    Err(ServerIdentityMismatch {
        expected: expected.clone(),
        presented,
    }
    .into())
}

#[derive(Debug)]
struct PooledSession {
    stream: MeshStream,
    last_id: u64,
    opened: Instant,
    idle_since: Instant,
}

impl PooledSession {
    fn new(stream: MeshStream) -> Self {
        let now = Instant::now();
        Self {
            stream,
            last_id: 0,
            opened: now,
            idle_since: now,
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

    async fn exchange<P: Serialize + Sync>(
        &mut self,
        method: &str,
        params: Option<&P>,
        timeout: Duration,
    ) -> Result<RpcResponse> {
        let id = self.next_id();
        send_request(&mut self.stream, &request_envelope(id, method, params)?).await?;
        read_response(&mut self.stream, id, method, timeout).await
    }
}

#[derive(Debug)]
struct PeerSessions {
    permits: Arc<Semaphore>,
    idle: Vec<PooledSession>,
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

type Peers = Mutex<HashMap<PeerKey, PeerSessions>>;

#[derive(Debug)]
pub(crate) struct SessionPool {
    connector: Arc<dyn Connector>,
    idle_after: Duration,
    probe: fn(PooledSession) -> Option<PooledSession>,
    peers: Arc<Peers>,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl Default for SessionPool {
    fn default() -> Self {
        Self::new(Arc::new(MeshTlsConnector), POOL_IDLE)
    }
}

static SHARED: LazyLock<SessionPool> = LazyLock::new(SessionPool::default);

pub(crate) fn shared() -> &'static SessionPool {
    &SHARED
}

fn lock(peers: &Peers) -> MutexGuard<'_, HashMap<PeerKey, PeerSessions>> {
    peers.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SessionPool {
    pub(crate) fn new(connector: Arc<dyn Connector>, idle_after: Duration) -> Self {
        Self {
            connector,
            idle_after,
            probe: PooledSession::still_open,
            peers: Arc::new(Mutex::new(HashMap::new())),
            reaper: Mutex::new(None),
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
        let reused = self.take_idle(key).and_then(self.probe);
        let redial_allowed = reused.is_some();
        let mut session = match reused {
            Some(session) => session,
            None => self.dial(key).await?,
        };
        let response = match session.exchange(method, params, timeout).await {
            Err(e) if redial_allowed && e.is::<ClosedBeforeResponse>() => {
                session = self.dial(key).await?;
                session.exchange(method, params, timeout).await?
            }
            answered => answered?,
        };
        session.idle_since = Instant::now();
        self.put_back(key, session);
        Ok(response)
    }

    async fn dial(&self, key: &PeerKey) -> Result<PooledSession> {
        let stream = self.connector.connect(&key.endpoint).await?;
        check_server_identity(&stream, &key.system)?;
        Ok(PooledSession::new(stream))
    }

    fn permits(&self, key: &PeerKey) -> Arc<Semaphore> {
        let now = Instant::now();
        let mut peers = lock(&self.peers);
        prune(&mut peers, self.idle_after, now);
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

    fn take_idle(&self, key: &PeerKey) -> Option<PooledSession> {
        let now = Instant::now();
        let mut peers = lock(&self.peers);
        let idle = &mut peers.get_mut(key)?.idle;
        idle.retain(|s| now.duration_since(s.opened) < POOL_LIFETIME);
        idle.pop()
    }

    fn put_back(&self, key: &PeerKey, session: PooledSession) {
        if let Some(peer) = lock(&self.peers).get_mut(key) {
            peer.idle.push(session);
        }
        self.ensure_reaper();
    }

    fn ensure_reaper(&self) {
        let mut reaper = self.reaper.lock().unwrap_or_else(PoisonError::into_inner);
        if reaper.as_ref().is_some_and(|r| !r.is_finished()) {
            return;
        }
        *reaper = Some(tokio::spawn(reap(
            Arc::downgrade(&self.peers),
            self.idle_after,
        )));
    }
}

impl Drop for SessionPool {
    fn drop(&mut self) {
        if let Some(reaper) = self
            .reaper
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            reaper.abort();
        }
    }
}

async fn reap(peers: Weak<Peers>, idle_after: Duration) {
    let mut tick = tokio::time::interval(idle_after / 2);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(peers) = peers.upgrade() else {
            return;
        };
        let mut held = lock(&peers);
        prune(&mut held, idle_after, Instant::now());
        let empty = held.is_empty();
        drop(held);
        if empty {
            return;
        }
    }
}

fn prune(peers: &mut HashMap<PeerKey, PeerSessions>, idle_after: Duration, now: Instant) {
    peers.retain(|_, peer| {
        peer.idle.retain(|s| {
            now.duration_since(s.idle_since) < idle_after
                && now.duration_since(s.opened) < POOL_LIFETIME
        });
        !peer.idle.is_empty() || peer.in_flight() || now.duration_since(peer.last_used) < idle_after
    });
}

fn evict_least_recent(peers: &mut HashMap<PeerKey, PeerSessions>) {
    let oldest = peers
        .iter()
        .filter(|(_, peer)| !peer.in_flight())
        .min_by_key(|(_, peer)| peer.last_used)
        .map(|(key, _)| key.clone());
    if let Some(key) = oldest {
        peers.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh_listener::{SESSION_LIMITS, SessionLimits};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;
    use tokio_util::task::TaskTracker;

    const CALL_TIMEOUT: Duration = Duration::from_secs(5);
    const SETTLE: Duration = Duration::from_secs(5);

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
        system: SystemId,
        connector: Arc<CountingConnector>,
        shutdown: CancellationToken,
        tracker: TaskTracker,
    }

    impl Drop for Mesh {
        fn drop(&mut self) {
            self.shutdown.cancel();
        }
    }

    impl Mesh {
        async fn start(limits: SessionLimits) -> Self {
            tls::ensure_crypto_provider();
            let home = tempfile::tempdir().unwrap();
            system::host_identity::init(home.path()).ok();
            let db_path = home.path().join("pool-test.db");
            db::set_thread_db_path(db_path.to_str());
            let system: SystemId = utils::id::new().parse().unwrap();
            let pki = home.path().join("pki");
            pki::init_mesh_ca(&pki, system.as_str()).unwrap();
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
                limits,
            ));
            let bundle = pki::load_mesh_client(&pki).unwrap();
            let config = Arc::new(pki::mesh_tls::mesh_client_config(&bundle).unwrap());
            Self {
                _home: home,
                system,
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

        fn pooled(&self) -> Dial {
            Dial::Pooled(PeerKey {
                system: self.system.clone(),
                endpoint: "127.0.0.1".to_owned(),
            })
        }

        async fn closed_by_server(&self) {
            self.tracker.close();
            tokio::time::timeout(SETTLE, self.tracker.wait())
                .await
                .expect("server closes the session");
            self.tracker.reopen();
        }
    }

    fn limits(change: fn(&mut SessionLimits)) -> SessionLimits {
        let mut limits = SESSION_LIMITS;
        change(&mut limits);
        limits
    }

    async fn ping(pool: &SessionPool, dial: &Dial) -> Result<crate::MeshPingResult> {
        let resp = pool
            .call(dial, crate::MESH_PING_METHOD, None::<&()>, CALL_TIMEOUT)
            .await?;
        Ok(serde_json::from_value(resp.result.context("no result")?)?)
    }

    async fn raw_ping(stream: &mut MeshStream) -> Result<RpcResponse> {
        send_request(
            stream,
            &request_envelope(SINGLE_CALL_ID, crate::MESH_PING_METHOD, None::<&()>)?,
        )
        .await?;
        read_response(
            stream,
            SINGLE_CALL_ID,
            crate::MESH_PING_METHOD,
            CALL_TIMEOUT,
        )
        .await
    }

    impl SessionPool {
        fn idle_sessions(&self) -> usize {
            let mut peers = lock(&self.peers);
            prune(&mut peers, self.idle_after, Instant::now());
            peers.values().map(|p| p.idle.len()).sum()
        }

        fn held_sessions(&self) -> usize {
            lock(&self.peers).values().map(|p| p.idle.len()).sum()
        }

        fn take_any_idle(&self) -> (PeerKey, PooledSession) {
            let mut peers = lock(&self.peers);
            let taken = peers
                .iter_mut()
                .find_map(|(key, p)| p.idle.pop().map(|s| (key.clone(), s)));
            drop(peers);
            taken.unwrap()
        }

        fn trusting_idle_sessions(mut self) -> Self {
            self.probe = Some;
            self
        }
    }

    #[test]
    fn only_a_peer_advertising_keep_alive_is_pooled() {
        let peer = utils::id::new();
        assert_eq!(
            dial_for("10.0.0.5", Some(&peer)),
            Dial::Once("10.0.0.5".to_owned())
        );
        crate::keep_alive::record(&peer, true);
        assert!(matches!(dial_for("10.0.0.5", Some(&peer)), Dial::Pooled(_)));
        assert_eq!(
            dial_for("10.0.0.5", None),
            Dial::Once("10.0.0.5".to_owned())
        );
        crate::keep_alive::record(&peer, false);
        assert_eq!(
            dial_for("10.0.0.5", Some(&peer)),
            Dial::Once("10.0.0.5".to_owned())
        );
    }

    #[test]
    fn eviction_skips_a_peer_with_calls_in_flight() {
        let now = Instant::now();
        let busy = PeerKey {
            system: utils::id::new().parse().unwrap(),
            endpoint: "10.0.0.1".to_owned(),
        };
        let quiet = PeerKey {
            system: utils::id::new().parse().unwrap(),
            endpoint: "10.0.0.2".to_owned(),
        };
        let mut peers = HashMap::new();
        peers.insert(busy.clone(), PeerSessions::new(now));
        peers.insert(
            quiet.clone(),
            PeerSessions::new(now + Duration::from_secs(1)),
        );
        let _held = Arc::clone(&peers[&busy].permits)
            .try_acquire_owned()
            .unwrap();
        evict_least_recent(&mut peers);
        assert!(peers.contains_key(&busy));
        assert!(!peers.contains_key(&quiet));
    }

    #[tokio::test]
    async fn sequential_calls_on_a_keep_alive_peer_share_one_handshake() {
        let mesh = Mesh::start(SESSION_LIMITS).await;
        let pool = mesh.pool(POOL_IDLE);
        let dial = mesh.pooled();
        for _ in 0..10 {
            assert!(ping(&pool, &dial).await.unwrap().keep_alive.0);
        }
        assert_eq!(mesh.handshakes(), 1);
    }

    #[tokio::test]
    async fn a_peer_without_keep_alive_gets_one_connection_per_call() {
        let mesh = Mesh::start(SESSION_LIMITS).await;
        let pool = mesh.pool(POOL_IDLE);
        let dial = Dial::Once("127.0.0.1".to_owned());
        for _ in 0..10 {
            ping(&pool, &dial).await.unwrap();
        }
        assert_eq!(mesh.handshakes(), 10);
        assert_eq!(pool.idle_sessions(), 0);
    }

    #[tokio::test]
    async fn an_idle_session_expires_on_both_sides_without_another_call() {
        let idle = Duration::from_millis(200);
        let mesh = Mesh::start(limits(|l| l.idle = Duration::from_millis(200))).await;
        let pool = mesh.pool(idle);
        ping(&pool, &mesh.pooled()).await.unwrap();
        assert_eq!(pool.held_sessions(), 1);
        mesh.closed_by_server().await;
        tokio::time::timeout(SETTLE, async {
            while pool.held_sessions() > 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the pool timer closes the idle session");
    }

    #[tokio::test]
    async fn a_mismatched_response_id_evicts_the_session() {
        let mesh = Mesh::start(SESSION_LIMITS).await;
        let pool = mesh.pool(POOL_IDLE);
        let dial = mesh.pooled();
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
    async fn eof_on_a_reused_session_redials_once() {
        let mesh = Mesh::start(limits(|l| l.idle = Duration::from_millis(100))).await;
        let pool = mesh.pool(POOL_IDLE).trusting_idle_sessions();
        let dial = mesh.pooled();
        ping(&pool, &dial).await.unwrap();
        mesh.closed_by_server().await;

        ping(&pool, &dial).await.unwrap();
        assert_eq!(mesh.handshakes(), 2);
        let (_, session) = pool.take_any_idle();
        assert_eq!(session.last_id, 1);
    }

    #[tokio::test]
    async fn an_old_server_that_closes_after_one_response_still_answers_every_call() {
        let mesh = Mesh::start(limits(|l| l.lifetime = Duration::ZERO)).await;
        let pool = mesh.pool(POOL_IDLE).trusting_idle_sessions();
        let dial = mesh.pooled();
        for _ in 0..3 {
            assert!(ping(&pool, &dial).await.unwrap().keep_alive.0);
        }
        assert_eq!(mesh.handshakes(), 3);
    }

    #[tokio::test]
    async fn the_server_closes_a_silent_connection_after_the_first_frame_timeout() {
        let mesh = Mesh::start(limits(|l| l.first_frame = Duration::from_millis(200))).await;
        let mut stream = mesh.connector.connect("127.0.0.1").await.unwrap();
        let closed = tokio::time::timeout(SETTLE, read_frame(&mut stream))
            .await
            .expect("the server closes the connection");
        assert!(closed_by_peer(&closed.unwrap_err()));
    }

    async fn assert_third_connection_is_busy(limits: SessionLimits) {
        let mesh = Mesh::start(limits).await;
        let mut held = Vec::new();
        for _ in 0..2 {
            let mut stream = mesh.connector.connect("127.0.0.1").await.unwrap();
            raw_ping(&mut stream).await.unwrap();
            held.push(stream);
        }
        let mut refused = mesh.connector.connect("127.0.0.1").await.unwrap();
        let err = raw_ping(&mut refused).await.unwrap_err();
        assert!(err.is::<PeerBusy>(), "{err:#}");
        let closed = tokio::time::timeout(SETTLE, read_frame(&mut refused))
            .await
            .expect("the server closes a refused connection");
        assert!(closed.is_err());
        drop(held);
    }

    #[tokio::test]
    async fn connections_over_the_per_peer_cap_are_refused_busy() {
        assert_third_connection_is_busy(limits(|l| l.per_peer = 2)).await;
    }

    #[tokio::test]
    async fn connections_over_the_global_cap_are_refused_busy() {
        assert_third_connection_is_busy(limits(|l| l.global = 2)).await;
    }

    #[tokio::test]
    async fn the_lifetime_cap_closes_a_busy_connection_and_the_client_redials() {
        let mesh = Mesh::start(limits(|l| l.lifetime = Duration::from_millis(300))).await;
        let pool = mesh.pool(POOL_IDLE);
        let dial = mesh.pooled();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(1) {
            ping(&pool, &dial).await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(mesh.handshakes() >= 3, "{}", mesh.handshakes());
    }

    #[tokio::test]
    async fn a_departed_peer_is_refused_on_its_next_request() {
        let mesh = Mesh::start(SESSION_LIMITS).await;
        let pool = mesh.pool(POOL_IDLE);
        let dial = mesh.pooled();
        ping(&pool, &dial).await.unwrap();
        let conn = db::open_default().unwrap();
        db::mesh::upsert_peer(
            &conn,
            db::mesh::PeerEndpoint {
                peer_id: mesh.system.as_str(),
                hostname: "host-d",
                addr: "127.0.0.1",
                port: 1,
            },
            Some("fp-d"),
            "",
        )
        .unwrap();
        db::mesh::mark_peer_departed(&conn, mesh.system.as_str()).unwrap();
        drop(conn);

        let resp = pool
            .call(&dial, crate::MESH_PING_METHOD, None::<&()>, CALL_TIMEOUT)
            .await
            .unwrap();
        assert!(resp.error.unwrap().message.contains("departed"));
        assert_eq!(mesh.handshakes(), 1);
    }

    #[tokio::test]
    async fn a_server_presenting_another_identity_is_refused() {
        let mesh = Mesh::start(SESSION_LIMITS).await;
        let pool = mesh.pool(POOL_IDLE);
        let other = Dial::Pooled(PeerKey {
            system: utils::id::new().parse().unwrap(),
            endpoint: "127.0.0.1".to_owned(),
        });
        let err = ping(&pool, &other).await.unwrap_err();
        assert!(err.is::<ServerIdentityMismatch>(), "{err:#}");
    }

    #[tokio::test]
    async fn concurrent_calls_use_at_most_four_sessions() {
        let mesh = Mesh::start(SESSION_LIMITS).await;
        let pool = mesh.pool(POOL_IDLE);
        let dial = mesh.pooled();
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
    }
}
