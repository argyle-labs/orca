use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use auth::throttle::{CheckOutcome, InviteThrottle};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};

use crate::admission::{HANDSHAKE_TIMEOUT, HANDSHAKES};
use crate::bootstrap::BootstrapSurface;

const RECHECK_EVERY: Duration = Duration::from_secs(30);
const JOIN_ATTEMPTS_PER_SOURCE: usize = 5;
const JOIN_ATTEMPTS_GLOBAL: usize = 30;

static WAKE: Notify = Notify::const_new();

static ATTEMPTS: LazyLock<InviteThrottle> =
    LazyLock::new(|| InviteThrottle::with_limits(JOIN_ATTEMPTS_PER_SOURCE, JOIN_ATTEMPTS_GLOBAL));

#[must_use]
pub const fn join_port(mesh_port: u16) -> u16 {
    mesh_port.saturating_add(1)
}

pub fn wake() {
    WAKE.notify_one();
}

#[must_use]
pub fn window_wanted(closes_at: Option<i64>, bound: &[IpAddr]) -> bool {
    closes_at.is_some() && !bound.is_empty()
}

struct Window {
    addrs: Vec<IpAddr>,
    stop: CancellationToken,
}

pub fn spawn(pki_dir: &Path) -> tokio::task::JoinHandle<()> {
    tokio::spawn(supervise(pki_dir.to_path_buf()))
}

async fn supervise(pki_dir: PathBuf) {
    let shutdown = utils::shutdown::token().clone();
    let tracker = utils::shutdown::tracker().clone();
    let port = join_port(db::ports::mesh_port());
    let mut open: Option<Window> = None;
    loop {
        let closes_at = db::pool::with_read_pooled_or_open(db::mesh::join_window_closes_at)
            .inspect_err(|e| warn!("[mesh-join] join window unreadable: {e:#}"))
            .unwrap_or_default();
        let bound = crate::mesh_listener::bound_addrs();
        let wanted = window_wanted(closes_at, &bound);
        if open.as_ref().is_some_and(|w| !wanted || w.addrs != bound) {
            close(open.take());
        }
        if wanted && open.is_none() {
            match open_window(&pki_dir, &bound, port, &shutdown, &tracker).await {
                Ok(window) => open = Some(window),
                Err(e) => warn!("[mesh-join] join listener: {e:#}"),
            }
        }
        crate::mesh_listener::set_join_open(open.is_some());
        let wait = closes_at.map_or(RECHECK_EVERY, |at| {
            let left = at.saturating_sub(utils::time::now_secs_since_epoch()) + 1;
            Duration::from_secs(u64::try_from(left).unwrap_or(1)).min(RECHECK_EVERY)
        });
        tokio::select! {
            () = shutdown.cancelled() => return close(open.take()),
            () = WAKE.notified() => {}
            () = tokio::time::sleep(wait) => {}
        }
    }
}

fn close(window: Option<Window>) {
    if let Some(window) = window {
        window.stop.cancel();
        info!("[mesh-join] join listener closed");
    }
}

async fn open_window(
    pki_dir: &Path,
    addrs: &[IpAddr],
    port: u16,
    shutdown: &CancellationToken,
    tracker: &TaskTracker,
) -> Result<Window> {
    let acceptor = crate::mesh_listener::build_join_acceptor(pki_dir)?;
    let stop = shutdown.child_token();
    for ip in addrs {
        let addr = SocketAddr::new(*ip, port);
        match TcpListener::bind(addr).await {
            Ok(listener) => {
                tracker.spawn(serve(
                    listener,
                    acceptor.clone(),
                    stop.clone(),
                    tracker.clone(),
                ));
                info!("[mesh-join] join listener open on {addr}");
            }
            Err(e) => warn!("[mesh-join] bind join listener {addr}: {e}"),
        }
    }
    Ok(Window {
        addrs: addrs.to_vec(),
        stop,
    })
}

async fn serve(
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
                    warn!("[mesh-join] accept error: {e}");
                    continue;
                }
            },
        };
        let source = peer.ip().to_canonical();
        if matches!(
            ATTEMPTS.failure(&source.to_string()),
            CheckOutcome::Throttled { .. }
        ) {
            debug!(peer_addr = %peer, "[mesh-join] join attempts throttled");
            continue;
        }
        let Some(permit) = HANDSHAKES.try_acquire(source) else {
            continue;
        };
        let acceptor = acceptor.clone();
        tracker.spawn(async move {
            let accepted = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await;
            drop(permit);
            let tls = match accepted {
                Ok(Ok(tls)) => tls,
                Ok(Err(e)) => {
                    return crate::mesh_listener::log_accept_failure(peer, &format!("{e:#}"));
                }
                Err(_) => {
                    return crate::mesh_listener::log_accept_failure(
                        peer,
                        "TLS handshake timed out",
                    );
                }
            };
            let sni = tls.get_ref().1.server_name().unwrap_or_default().to_owned();
            if !pki::mesh_compat::accepts_bootstrap_sni(&sni) {
                warn!("[mesh-join] {peer} asked for {sni:?}; the join listener serves only joins");
                return;
            }
            if let Err(e) =
                crate::handle_mesh_bootstrap_connection(tls, peer, BootstrapSurface::Join).await
            {
                warn!("[mesh-join] {peer} join exchange error: {e:#}");
            }
            wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_closed_without_an_outstanding_token() {
        let bound: Vec<IpAddr> = vec!["10.0.0.5".parse().unwrap()];
        assert!(!window_wanted(None, &bound));
        assert!(window_wanted(Some(1), &bound));
        assert!(!window_wanted(Some(1), &[]));
    }

    #[test]
    fn the_join_port_sits_beside_the_mesh_port() {
        assert_eq!(join_port(12000), 12001);
        assert_eq!(join_port(u16::MAX), u16::MAX);
    }

    #[test]
    fn the_join_surface_serves_only_the_join_exchange() {
        for method in ["mesh/ca-attest", "mesh/request-offer", "mesh/join-confirm"] {
            assert!(BootstrapSurface::Join.serves(method), "{method}");
        }
        for method in ["mesh/offer", "mesh/refresh-cert-bootstrap", "mesh/exec"] {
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
