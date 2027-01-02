use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use auth::throttle::{CheckOutcome, InviteThrottle};
use db::ports::MeshSidePort;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};
use utils::BoxFuture;

use crate::admission::{HANDSHAKE_TIMEOUT, HANDSHAKES};
use crate::bootstrap::BootstrapSurface;

const RECHECK_EVERY: Duration = Duration::from_secs(30);
const ATTEMPTS_PER_SOURCE: usize = 5;
const ATTEMPTS_GLOBAL: usize = 30;

pub(crate) type ServeConnection =
    fn(TlsStream<TcpStream>, SocketAddr) -> BoxFuture<'static, Result<()>>;

pub(crate) struct WindowedSurface {
    pub(crate) name: &'static str,
    pub(crate) port: MeshSidePort,
    pub(crate) wake: &'static Notify,
    pub(crate) attempts: &'static LazyLock<InviteThrottle>,
    pub(crate) always_open: bool,
    pub(crate) closes_at: fn() -> Option<i64>,
    pub(crate) admit: fn(IpAddr) -> bool,
    pub(crate) acceptor: fn(&Path) -> Result<TlsAcceptor>,
    pub(crate) serve: ServeConnection,
    pub(crate) set_open: fn(bool),
}

pub(crate) fn new_attempts() -> InviteThrottle {
    InviteThrottle::with_limits(ATTEMPTS_PER_SOURCE, ATTEMPTS_GLOBAL)
}

static JOIN_WAKE: Notify = Notify::const_new();
static JOIN_ATTEMPTS: LazyLock<InviteThrottle> = LazyLock::new(new_attempts);

pub(crate) static JOIN: WindowedSurface = WindowedSurface {
    name: "mesh-join",
    port: MeshSidePort::Join,
    wake: &JOIN_WAKE,
    attempts: &JOIN_ATTEMPTS,
    always_open: true,
    closes_at: join_closes_at,
    admit: admit_join_source,
    acceptor: crate::mesh_listener::build_join_acceptor,
    serve: serve_join,
    set_open: crate::mesh_listener::set_join_open,
};

#[must_use]
pub const fn join_port(mesh_port: u16) -> u16 {
    MeshSidePort::Join.beside(mesh_port)
}

pub fn wake() {
    JOIN.wake.notify_one();
}

fn join_closes_at() -> Option<i64> {
    db::pool::with_read_pooled_or_open(db::mesh::join_window_closes_at)
        .inspect_err(|e| warn!("[mesh-join] join window unreadable: {e:#}"))
        .unwrap_or_default()
}

const fn join_surface(closes_at: Option<i64>, roster_member: bool) -> Option<BootstrapSurface> {
    match (closes_at.is_some(), roster_member) {
        (true, true) => Some(BootstrapSurface::JoinOrReEnroll),
        (true, false) => Some(BootstrapSurface::Join),
        (false, true) => Some(BootstrapSurface::ReEnroll),
        (false, false) => None,
    }
}

fn surface_for(source: IpAddr) -> Option<BootstrapSurface> {
    join_surface(
        join_closes_at(),
        crate::admission::admitted_peers().is_roster(source),
    )
}

fn admit_join_source(source: IpAddr) -> bool {
    surface_for(source).is_some()
}

fn serve_join(tls: TlsStream<TcpStream>, peer: SocketAddr) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
        let sni = tls.get_ref().1.server_name().unwrap_or_default().to_owned();
        anyhow::ensure!(
            pki::mesh_compat::accepts_bootstrap_sni(&sni),
            "asked for {sni:?}; the join listener serves only joins"
        );
        let surface = surface_for(peer.ip().to_canonical())
            .ok_or_else(|| anyhow::anyhow!("the join window closed during the handshake"))?;
        let served = crate::handle_mesh_bootstrap_connection(tls, peer, surface).await;
        wake();
        served
    })
}

#[must_use]
pub const fn window_wanted(always_open: bool, closes_at: Option<i64>, bound: &[IpAddr]) -> bool {
    (always_open || closes_at.is_some()) && !bound.is_empty()
}

struct JoinWindow {
    addrs: Vec<IpAddr>,
    stop: CancellationToken,
}

#[must_use]
pub fn spawn(pki_dir: &Path) -> tokio::task::JoinHandle<()> {
    spawn_surface(&JOIN, pki_dir)
}

pub(crate) fn spawn_surface(
    surface: &'static WindowedSurface,
    pki_dir: &Path,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(supervise(surface, pki_dir.to_path_buf()))
}

async fn supervise(surface: &'static WindowedSurface, pki_dir: PathBuf) {
    let shutdown = utils::shutdown::token().clone();
    let tracker = utils::shutdown::tracker().clone();
    let mut open: Option<JoinWindow> = None;
    loop {
        let closes_at = (surface.closes_at)();
        let bound = crate::mesh_listener::bound_addrs();
        let wanted = window_wanted(surface.always_open, closes_at, &bound);
        if open.as_ref().is_some_and(|w| !wanted || w.addrs != bound) {
            close(surface, open.take());
        }
        if wanted && open.is_none() {
            match open_window(surface, &pki_dir, &bound, &shutdown, &tracker).await {
                Ok(window) => open = Some(window),
                Err(e) => warn!("[{}] listener: {e:#}", surface.name),
            }
        }
        (surface.set_open)(open.is_some() && closes_at.is_some());
        let wait = closes_at.map_or(RECHECK_EVERY, |at| {
            let left = at.saturating_sub(utils::time::now_secs_since_epoch()) + 1;
            Duration::from_secs(u64::try_from(left).unwrap_or(1)).min(RECHECK_EVERY)
        });
        tokio::select! {
            () = shutdown.cancelled() => return close(surface, open.take()),
            () = surface.wake.notified() => {}
            () = tokio::time::sleep(wait) => {}
        }
    }
}

fn close(surface: &WindowedSurface, window: Option<JoinWindow>) {
    if let Some(window) = window {
        window.stop.cancel();
        info!("[{}] listener closed", surface.name);
    }
}

async fn open_window(
    surface: &'static WindowedSurface,
    pki_dir: &Path,
    addrs: &[IpAddr],
    shutdown: &CancellationToken,
    tracker: &TaskTracker,
) -> Result<JoinWindow> {
    let port = surface.port.beside(db::ports::mesh_port());
    let acceptor = (surface.acceptor)(pki_dir)?;
    let stop = shutdown.child_token();
    for ip in addrs {
        let addr = SocketAddr::new(*ip, port);
        match TcpListener::bind(addr).await {
            Ok(listener) => {
                tracker.spawn(serve(
                    surface,
                    listener,
                    acceptor.clone(),
                    stop.clone(),
                    tracker.clone(),
                ));
                info!("[{}] listener open on {addr}", surface.name);
            }
            Err(e) => warn!("[{}] bind {addr}: {e}", surface.name),
        }
    }
    Ok(JoinWindow {
        addrs: addrs.to_vec(),
        stop,
    })
}

async fn serve(
    surface: &'static WindowedSurface,
    listener: TcpListener,
    acceptor: TlsAcceptor,
    stop: CancellationToken,
    tracker: TaskTracker,
) {
    loop {
        let (tcp, peer) = tokio::select! {
            () = stop.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    warn!("[{}] accept error: {e}", surface.name);
                    continue;
                }
            },
        };
        let source = peer.ip().to_canonical();
        if !(surface.admit)(source) {
            debug!(peer_addr = %peer, "[{}] dropped a source before TLS", surface.name);
            continue;
        }
        if matches!(
            surface.attempts.failure(&source.to_string()),
            CheckOutcome::Throttled { .. }
        ) {
            debug!(peer_addr = %peer, "[{}] attempts throttled", surface.name);
            continue;
        }
        let Some(permit) = HANDSHAKES.try_acquire(source) else {
            continue;
        };
        let acceptor = acceptor.clone();
        tracker.spawn(async move {
            let accepted = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await;
            drop(permit);
            match accepted {
                Ok(Ok(tls)) => {
                    if let Err(e) = (surface.serve)(tls, peer).await {
                        warn!("[{}] {peer}: {e:#}", surface.name);
                    }
                }
                Ok(Err(e)) => crate::mesh_listener::log_accept_failure(peer, &format!("{e:#}")),
                Err(_) => crate::mesh_listener::log_accept_failure(peer, "TLS handshake timed out"),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_closed_without_an_outstanding_token() {
        let bound: Vec<IpAddr> = vec!["10.0.0.5".parse().unwrap()];
        assert!(!window_wanted(false, None, &bound));
        assert!(window_wanted(false, Some(1), &bound));
        assert!(!window_wanted(false, Some(1), &[]));
        assert!(window_wanted(true, None, &bound));
    }

    #[test]
    fn the_join_port_sits_beside_the_mesh_port() {
        assert_eq!(join_port(12000), 12001);
        assert_eq!(join_port(u16::MAX), u16::MAX);
    }

    #[test]
    fn a_non_roster_source_cannot_reach_re_enroll() {
        assert_eq!(join_surface(None, false), None);
        let outsider = join_surface(Some(1), false).unwrap();
        assert!(!outsider.serves(crate::bootstrap::MESH_RE_ENROLL_METHOD));
        assert!(outsider.serves("mesh/request-offer"));
        let member = join_surface(None, true).unwrap();
        assert!(member.serves(crate::bootstrap::MESH_RE_ENROLL_METHOD));
        assert!(!member.serves("mesh/request-offer"));
        let both = join_surface(Some(1), true).unwrap();
        assert!(both.serves(crate::bootstrap::MESH_RE_ENROLL_METHOD));
        assert!(both.serves("mesh/join-confirm"));
    }

    #[test]
    fn the_join_surface_serves_only_the_join_exchange() {
        for method in ["mesh/ca-attest", "mesh/request-offer", "mesh/join-confirm"] {
            assert!(BootstrapSurface::Join.serves(method), "{method}");
        }
        for method in [
            "mesh/offer",
            "mesh/refresh-cert-bootstrap",
            "mesh/exec",
            "mesh/re-enroll",
        ] {
            assert!(!BootstrapSurface::Join.serves(method), "{method}");
        }
        assert!(BootstrapSurface::CertlessRoster.serves("mesh/refresh-cert-bootstrap"));
    }

    #[tokio::test]
    async fn the_window_follows_the_token_ledger() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async {
            let conn = db::open_default().unwrap();
            assert_eq!(db::mesh::join_window_closes_at(&conn).unwrap(), None);
            let expires = db::mesh::insert_join_token(&conn, "tok", 300).unwrap();
            assert_eq!(
                db::mesh::join_window_closes_at(&conn).unwrap(),
                Some(expires)
            );
            assert!(db::mesh::consume_join_token(&conn, "tok").unwrap());
            assert_eq!(db::mesh::join_window_closes_at(&conn).unwrap(), None);
        })
        .await;
    }
}
