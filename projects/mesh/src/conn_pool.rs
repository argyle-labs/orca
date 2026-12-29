use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use wire::framing::{read_frame, write_frame};

pub(crate) const MAX_IDLE_PER_PEER: usize = 2;
pub(crate) const MAX_POOLED_PEERS: usize = 256;
pub(crate) const SERVER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const POOL_IDLE_TIMEOUT: Duration =
    SERVER_IDLE_TIMEOUT.saturating_sub(Duration::from_secs(5));

struct Idle<C> {
    since: Instant,
    conn: C,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Generation {
    epoch: u64,
    trust: u64,
}

struct Idles<K, C> {
    generation: Option<Generation>,
    conns: HashMap<K, Vec<Idle<C>>>,
}

pub(crate) struct IdlePool<K, C> {
    idle: Mutex<Idles<K, C>>,
    epoch: AtomicU64,
    trust: fn() -> u64,
    idle_timeout: Duration,
}

impl<K: Eq + Hash, C> IdlePool<K, C> {
    #[cfg(test)]
    fn new(idle_timeout: Duration) -> Self {
        Self::with_trust(idle_timeout, || 0)
    }

    pub(crate) fn with_trust(idle_timeout: Duration, trust: fn() -> u64) -> Self {
        Self {
            idle: Mutex::new(Idles {
                generation: None,
                conns: HashMap::new(),
            }),
            epoch: AtomicU64::new(0),
            trust,
            idle_timeout,
        }
    }

    pub(crate) fn generation(&self) -> Generation {
        Generation {
            epoch: self.epoch.load(Ordering::Acquire),
            trust: (self.trust)(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Idles<K, C>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_at(&self, generation: Generation) -> MutexGuard<'_, Idles<K, C>> {
        let mut idle = self.lock();
        if idle.generation != Some(generation) {
            idle.conns.clear();
            idle.generation = Some(generation);
        }
        idle
    }

    fn is_fresh(&self, idle: &Idle<C>, now: Instant) -> bool {
        now.saturating_duration_since(idle.since) < self.idle_timeout
    }

    pub(crate) fn take(&self, key: &K, now: Instant) -> Option<(C, Generation)> {
        let generation = self.generation();
        let mut idle = self.lock_at(generation);
        let conns = idle.conns.get_mut(key)?;
        conns.retain(|c| self.is_fresh(c, now));
        let conn = conns.pop().map(|c| (c.conn, generation));
        if conns.is_empty() {
            idle.conns.remove(key);
        }
        conn
    }

    pub(crate) fn clear(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.lock().conns.clear();
    }

    pub(crate) fn evict(&self, mut doomed: impl FnMut(&K) -> bool) {
        self.lock().conns.retain(|key, _| !doomed(key));
    }

    pub(crate) fn put(&self, key: K, conn: C, generation: Generation, now: Instant) {
        let rejected = self.admit(key, conn, generation, now);
        drop(rejected);
    }

    fn admit(&self, key: K, conn: C, generation: Generation, now: Instant) -> Option<C> {
        if generation != self.generation() {
            return Some(conn);
        }
        let mut idle = self.lock_at(generation);
        idle.conns.retain(|_, conns| {
            conns.retain(|c| self.is_fresh(c, now));
            !conns.is_empty()
        });
        if !idle.conns.contains_key(&key) && idle.conns.len() >= MAX_POOLED_PEERS {
            return Some(conn);
        }
        let conns = idle.conns.entry(key).or_default();
        if conns.len() >= MAX_IDLE_PER_PEER {
            return Some(conn);
        }
        conns.push(Idle { since: now, conn });
        drop(idle);
        None
    }

    #[cfg(test)]
    fn idle_count(&self, key: &K) -> usize {
        self.lock().conns.get(key).map_or(0, Vec::len)
    }

    #[cfg(test)]
    fn peer_count(&self) -> usize {
        self.lock().conns.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resend {
    Idempotent,
    AtMostOnce,
}

#[derive(Debug)]
pub struct OutcomeUnknown {
    pub method: String,
    source: anyhow::Error,
}

impl std::fmt::Display for OutcomeUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} was sent but the connection failed before a reply; outcome unknown: {:#}",
            self.method, self.source
        )
    }
}

impl std::error::Error for OutcomeUnknown {}

enum RoundTrip {
    Reply(Vec<u8>),
    Unsent(anyhow::Error),
    SentThenBroken(anyhow::Error),
    TimedOut,
}

fn peer_closed_or_desynced_before_send<C: AsyncRead + Unpin>(conn: &mut C) -> bool {
    let mut byte = [0u8; 1];
    let mut buf = ReadBuf::new(&mut byte);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    std::pin::Pin::new(conn)
        .poll_read(&mut cx, &mut buf)
        .is_ready()
}

async fn round_trip<C>(conn: &mut C, request: &[u8], read_timeout: Duration) -> RoundTrip
where
    C: AsyncRead + AsyncWrite + Unpin,
{
    if let Err(e) = write_frame(conn, request).await {
        return RoundTrip::Unsent(e.context("write request frame"));
    }
    match tokio::time::timeout(read_timeout, read_frame(conn)).await {
        Ok(Ok(reply)) => RoundTrip::Reply(reply),
        Ok(Err(e)) => RoundTrip::SentThenBroken(e.context("read response")),
        Err(_) => RoundTrip::TimedOut,
    }
}

pub(crate) struct Exchange<'a> {
    pub(crate) method: &'a str,
    pub(crate) request: &'a [u8],
    pub(crate) read_timeout: Duration,
    pub(crate) resend: Resend,
}

pub(crate) async fn exchange<K, C, D, F>(
    pool: &IdlePool<K, C>,
    key: K,
    dial: D,
    call: Exchange<'_>,
) -> Result<Vec<u8>>
where
    K: Eq + Hash,
    C: AsyncRead + AsyncWrite + Unpin,
    D: FnOnce() -> F,
    F: Future<Output = Result<C>>,
{
    let timed_out = || anyhow::anyhow!("{} read timed out", call.method);
    let outcome_unknown = |source| {
        anyhow::Error::new(OutcomeUnknown {
            method: call.method.to_owned(),
            source,
        })
    };
    if let Some((mut conn, generation)) = pool.take(&key, Instant::now()) {
        let attempt = if peer_closed_or_desynced_before_send(&mut conn) {
            RoundTrip::Unsent(anyhow::anyhow!("pooled connection closed by peer"))
        } else {
            round_trip(&mut conn, call.request, call.read_timeout).await
        };
        match attempt {
            RoundTrip::Reply(reply) => {
                pool.put(key, conn, generation, Instant::now());
                return Ok(reply);
            }
            RoundTrip::TimedOut => return Err(timed_out()),
            RoundTrip::SentThenBroken(e) if call.resend == Resend::AtMostOnce => {
                return Err(outcome_unknown(e));
            }
            RoundTrip::Unsent(e) | RoundTrip::SentThenBroken(e) => {
                tracing::debug!("pooled mesh connection was stale; redialling: {e:#}");
            }
        }
    }
    let generation = pool.generation();
    let mut conn = dial().await?;
    match round_trip(&mut conn, call.request, call.read_timeout).await {
        RoundTrip::Reply(reply) => {
            pool.put(key, conn, generation, Instant::now());
            Ok(reply)
        }
        RoundTrip::TimedOut => Err(timed_out()),
        RoundTrip::SentThenBroken(e) if call.resend == Resend::AtMostOnce => {
            Err(outcome_unknown(e))
        }
        RoundTrip::Unsent(e) | RoundTrip::SentThenBroken(e) => {
            Err(e).with_context(|| format!("{} exchange", call.method))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context as TaskContext, Poll};
    use tokio::io::DuplexStream;
    use tokio::net::{TcpListener, TcpStream};

    #[derive(Clone, Copy)]
    enum ServerStyle {
        Persistent,
        OneShot,
    }

    struct EchoServer {
        addr: String,
        accepts: Arc<AtomicUsize>,
    }

    async fn serve_echo(tcp: &mut TcpStream, style: ServerStyle) {
        while let Ok(frame) = read_frame(tcp).await {
            if write_frame(tcp, &frame).await.is_err() || matches!(style, ServerStyle::OneShot) {
                return;
            }
        }
    }

    async fn echo_server(style: ServerStyle) -> EchoServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let accepts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&accepts);
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move { serve_echo(&mut tcp, style).await });
            }
        });
        EchoServer { addr, accepts }
    }

    fn call(request: &[u8]) -> Exchange<'_> {
        Exchange {
            method: "test/echo",
            request,
            read_timeout: Duration::from_secs(5),
            resend: Resend::Idempotent,
        }
    }

    async fn echo(pool: &IdlePool<String, TcpStream>, addr: &str, body: &[u8]) -> Vec<u8> {
        exchange(
            pool,
            addr.to_owned(),
            || async { Ok(TcpStream::connect(addr).await?) },
            call(body),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_second_call_reuses_the_pooled_connection() {
        let server = echo_server(ServerStyle::Persistent).await;
        let pool = IdlePool::new(POOL_IDLE_TIMEOUT);
        assert_eq!(echo(&pool, &server.addr, b"one").await, b"one");
        assert_eq!(echo(&pool, &server.addr, b"two").await, b"two");
        assert_eq!(server.accepts.load(Ordering::SeqCst), 1);
        assert_eq!(pool.idle_count(&server.addr), 1);
    }

    #[tokio::test]
    async fn a_stale_pooled_connection_is_replaced_by_a_fresh_dial() {
        let server = echo_server(ServerStyle::Persistent).await;
        let pool = IdlePool::new(POOL_IDLE_TIMEOUT);
        let stale_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stale_addr = stale_listener.local_addr().unwrap();
        let (stale, accepted) =
            tokio::join!(TcpStream::connect(stale_addr), stale_listener.accept());
        drop(accepted.unwrap());
        drop(stale_listener);
        pool.put(
            server.addr.clone(),
            stale.unwrap(),
            pool.generation(),
            Instant::now(),
        );

        let dials = AtomicUsize::new(0);
        let reply = exchange(
            &pool,
            server.addr.clone(),
            || async {
                dials.fetch_add(1, Ordering::SeqCst);
                Ok(TcpStream::connect(&server.addr).await?)
            },
            call(b"fresh"),
        )
        .await
        .unwrap();
        assert_eq!(reply, b"fresh");
        assert_eq!(dials.load(Ordering::SeqCst), 1);
        assert_eq!(pool.idle_count(&server.addr), 1);
    }

    #[tokio::test]
    async fn an_idle_connection_past_the_timeout_is_not_reused() {
        let server = echo_server(ServerStyle::Persistent).await;
        let pool = IdlePool::new(POOL_IDLE_TIMEOUT);
        let conn = TcpStream::connect(&server.addr).await.unwrap();
        let then = Instant::now();
        pool.put(server.addr.clone(), conn, pool.generation(), then);
        assert!(pool.take(&server.addr, then + POOL_IDLE_TIMEOUT).is_none());
        assert_eq!(pool.peer_count(), 0);
    }

    #[tokio::test]
    async fn the_pool_keeps_at_most_two_idle_connections_per_peer() {
        let server = echo_server(ServerStyle::Persistent).await;
        let pool = IdlePool::new(POOL_IDLE_TIMEOUT);
        let now = Instant::now();
        for _ in 0..=MAX_IDLE_PER_PEER {
            let conn = TcpStream::connect(&server.addr).await.unwrap();
            pool.put(server.addr.clone(), conn, pool.generation(), now);
        }
        assert_eq!(pool.idle_count(&server.addr), MAX_IDLE_PER_PEER);
    }

    #[test]
    fn the_pool_tracks_a_bounded_number_of_peers() {
        let pool: IdlePool<usize, ()> = IdlePool::new(POOL_IDLE_TIMEOUT);
        let now = Instant::now();
        for peer in 0..=MAX_POOLED_PEERS {
            pool.put(peer, (), pool.generation(), now);
        }
        assert_eq!(pool.peer_count(), MAX_POOLED_PEERS);
    }

    #[tokio::test]
    async fn clearing_the_pool_drops_every_idle_connection() {
        let server = echo_server(ServerStyle::Persistent).await;
        let pool = IdlePool::new(POOL_IDLE_TIMEOUT);
        assert_eq!(echo(&pool, &server.addr, b"one").await, b"one");
        pool.clear();
        assert_eq!(pool.peer_count(), 0);
        assert_eq!(echo(&pool, &server.addr, b"two").await, b"two");
        assert_eq!(server.accepts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_connection_checked_out_before_a_clear_is_not_pooled_again() {
        let pool: IdlePool<&str, ()> = IdlePool::new(POOL_IDLE_TIMEOUT);
        let now = Instant::now();
        pool.put("peer", (), pool.generation(), now);
        let (conn, generation) = pool.take(&"peer", now).unwrap();
        pool.clear();
        pool.put("peer", conn, generation, now);
        assert!(pool.take(&"peer", now).is_none());
    }

    static TRUST: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn a_trust_change_drops_idle_and_checked_out_connections() {
        let pool: IdlePool<&str, ()> =
            IdlePool::with_trust(POOL_IDLE_TIMEOUT, || TRUST.load(Ordering::SeqCst));
        let now = Instant::now();
        pool.put("idle", (), pool.generation(), now);
        pool.put("out", (), pool.generation(), now);
        let (conn, generation) = pool.take(&"out", now).unwrap();
        TRUST.fetch_add(1, Ordering::SeqCst);
        pool.put("out", conn, generation, now);
        assert!(pool.take(&"idle", now).is_none());
        assert!(pool.take(&"out", now).is_none());
    }

    #[test]
    fn evicting_a_peer_keeps_the_other_peers() {
        let pool: IdlePool<&str, ()> = IdlePool::new(POOL_IDLE_TIMEOUT);
        let now = Instant::now();
        pool.put("gone", (), pool.generation(), now);
        pool.put("kept", (), pool.generation(), now);
        pool.evict(|key| *key == "gone");
        assert_eq!(pool.idle_count(&"gone"), 0);
        assert_eq!(pool.idle_count(&"kept"), 1);
    }

    #[tokio::test]
    async fn a_one_shot_server_is_redialled_after_it_closes() {
        let server = echo_server(ServerStyle::OneShot).await;
        let pool = IdlePool::new(POOL_IDLE_TIMEOUT);
        assert_eq!(echo(&pool, &server.addr, b"one").await, b"one");
        assert_eq!(echo(&pool, &server.addr, b"two").await, b"two");
        assert_eq!(echo(&pool, &server.addr, b"three").await, b"three");
        assert_eq!(server.accepts.load(Ordering::SeqCst), 3);
    }

    struct TestConn {
        io: DuplexStream,
        fail_writes: bool,
    }

    impl AsyncRead for TestConn {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.io).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for TestConn {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            if self.fail_writes {
                return Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
            }
            Pin::new(&mut self.io).poll_write(cx, buf)
        }

        fn poll_flush(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.io).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.io).poll_shutdown(cx)
        }
    }

    #[derive(Clone, Copy)]
    enum Peer {
        Echo,
        HangUpAfterReceiving,
    }

    fn connect(peer: Peer, received: &Arc<AtomicUsize>, fail_writes: bool) -> TestConn {
        let (io, mut remote) = tokio::io::duplex(1024);
        let received = Arc::clone(received);
        tokio::spawn(async move {
            while let Ok(frame) = read_frame(&mut remote).await {
                received.fetch_add(1, Ordering::SeqCst);
                if matches!(peer, Peer::HangUpAfterReceiving)
                    || write_frame(&mut remote, &frame).await.is_err()
                {
                    return;
                }
            }
        });
        TestConn { io, fail_writes }
    }

    async fn exchange_after(
        pooled: TestConn,
        received: &Arc<AtomicUsize>,
        resend: Resend,
        dials: &AtomicUsize,
    ) -> Result<Vec<u8>> {
        let pool = IdlePool::new(POOL_IDLE_TIMEOUT);
        pool.put("peer", pooled, pool.generation(), Instant::now());
        exchange(
            &pool,
            "peer",
            || async {
                dials.fetch_add(1, Ordering::SeqCst);
                Ok(connect(Peer::Echo, received, false))
            },
            Exchange {
                resend,
                ..call(b"request")
            },
        )
        .await
    }

    #[tokio::test]
    async fn a_mutation_whose_write_failed_is_retried_on_a_fresh_dial() {
        let received = Arc::new(AtomicUsize::new(0));
        let dials = AtomicUsize::new(0);
        let pooled = connect(Peer::Echo, &received, true);
        let reply = exchange_after(pooled, &received, Resend::AtMostOnce, &dials)
            .await
            .unwrap();
        assert_eq!(reply, b"request");
        assert_eq!(dials.load(Ordering::SeqCst), 1);
        assert_eq!(received.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_sent_mutation_whose_connection_died_is_not_resent() {
        let received = Arc::new(AtomicUsize::new(0));
        let dials = AtomicUsize::new(0);
        let pooled = connect(Peer::HangUpAfterReceiving, &received, false);
        let err = exchange_after(pooled, &received, Resend::AtMostOnce, &dials)
            .await
            .unwrap_err();
        assert!(err.downcast_ref::<OutcomeUnknown>().is_some(), "{err:#}");
        assert_eq!(dials.load(Ordering::SeqCst), 0);
        assert_eq!(received.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_sent_idempotent_read_whose_connection_died_is_resent() {
        let received = Arc::new(AtomicUsize::new(0));
        let dials = AtomicUsize::new(0);
        let pooled = connect(Peer::HangUpAfterReceiving, &received, false);
        let reply = exchange_after(pooled, &received, Resend::Idempotent, &dials)
            .await
            .unwrap();
        assert_eq!(reply, b"request");
        assert_eq!(dials.load(Ordering::SeqCst), 1);
        assert_eq!(received.load(Ordering::SeqCst), 2);
    }
}
