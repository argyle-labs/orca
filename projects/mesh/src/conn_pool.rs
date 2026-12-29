use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::io::{AsyncRead, AsyncWrite};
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

pub(crate) struct IdlePool<K, C> {
    idle: Mutex<HashMap<K, Vec<Idle<C>>>>,
    idle_timeout: Duration,
}

impl<K: Eq + Hash, C> IdlePool<K, C> {
    pub(crate) fn new(idle_timeout: Duration) -> Self {
        Self {
            idle: Mutex::new(HashMap::new()),
            idle_timeout,
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<K, Vec<Idle<C>>>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_fresh(&self, idle: &Idle<C>, now: Instant) -> bool {
        now.saturating_duration_since(idle.since) < self.idle_timeout
    }

    pub(crate) fn take(&self, key: &K, now: Instant) -> Option<C> {
        let mut idle = self.lock();
        let conns = idle.get_mut(key)?;
        conns.retain(|c| self.is_fresh(c, now));
        let conn = conns.pop().map(|c| c.conn);
        if conns.is_empty() {
            idle.remove(key);
        }
        conn
    }

    pub(crate) fn put(&self, key: K, conn: C, now: Instant) {
        let rejected = self.admit(key, conn, now);
        drop(rejected);
    }

    fn admit(&self, key: K, conn: C, now: Instant) -> Option<C> {
        let mut idle = self.lock();
        idle.retain(|_, conns| {
            conns.retain(|c| self.is_fresh(c, now));
            !conns.is_empty()
        });
        if !idle.contains_key(&key) && idle.len() >= MAX_POOLED_PEERS {
            return Some(conn);
        }
        let conns = idle.entry(key).or_default();
        if conns.len() >= MAX_IDLE_PER_PEER {
            return Some(conn);
        }
        conns.push(Idle { since: now, conn });
        drop(idle);
        None
    }

    #[cfg(test)]
    fn idle_count(&self, key: &K) -> usize {
        self.lock().get(key).map_or(0, Vec::len)
    }

    #[cfg(test)]
    fn peer_count(&self) -> usize {
        self.lock().len()
    }
}

enum RoundTrip {
    Reply(Vec<u8>),
    Broken(anyhow::Error),
    TimedOut,
}

async fn round_trip<C>(conn: &mut C, request: &[u8], read_timeout: Duration) -> RoundTrip
where
    C: AsyncRead + AsyncWrite + Unpin,
{
    if let Err(e) = write_frame(conn, request).await {
        return RoundTrip::Broken(e.context("write request frame"));
    }
    match tokio::time::timeout(read_timeout, read_frame(conn)).await {
        Ok(Ok(reply)) => RoundTrip::Reply(reply),
        Ok(Err(e)) => RoundTrip::Broken(e.context("read response")),
        Err(_) => RoundTrip::TimedOut,
    }
}

pub(crate) struct Exchange<'a> {
    pub(crate) method: &'a str,
    pub(crate) request: &'a [u8],
    pub(crate) read_timeout: Duration,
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
    if let Some(mut conn) = pool.take(&key, Instant::now()) {
        match round_trip(&mut conn, call.request, call.read_timeout).await {
            RoundTrip::Reply(reply) => {
                pool.put(key, conn, Instant::now());
                return Ok(reply);
            }
            RoundTrip::TimedOut => return Err(timed_out()),
            RoundTrip::Broken(e) => {
                tracing::debug!("pooled mesh connection was stale; redialling: {e:#}");
            }
        }
    }
    let mut conn = dial().await?;
    match round_trip(&mut conn, call.request, call.read_timeout).await {
        RoundTrip::Reply(reply) => {
            pool.put(key, conn, Instant::now());
            Ok(reply)
        }
        RoundTrip::TimedOut => Err(timed_out()),
        RoundTrip::Broken(e) => Err(e).with_context(|| format!("{} exchange", call.method)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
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
        pool.put(server.addr.clone(), stale.unwrap(), Instant::now());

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
        pool.put(server.addr.clone(), conn, then);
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
            pool.put(server.addr.clone(), conn, now);
        }
        assert_eq!(pool.idle_count(&server.addr), MAX_IDLE_PER_PEER);
    }

    #[test]
    fn the_pool_tracks_a_bounded_number_of_peers() {
        let pool: IdlePool<usize, ()> = IdlePool::new(POOL_IDLE_TIMEOUT);
        let now = Instant::now();
        for peer in 0..=MAX_POOLED_PEERS {
            pool.put(peer, (), now);
        }
        assert_eq!(pool.peer_count(), MAX_POOLED_PEERS);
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
}
