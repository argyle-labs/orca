use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fmt::Display;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};
use utils::route::{Route, RouteKind};
use utils::sync::RwLockExt;
use wire::jsonrpc::{Message, RpcResponse};
use wire::mesh_frame::{Codec, write_message};

use crate::admission::{AdmittedPeers, HANDSHAKE_TIMEOUT, HANDSHAKES, admitted_peers};
use crate::bootstrap::BootstrapSurface;

const TLS_CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const REBIND_EVERY: Duration = Duration::from_secs(30);
pub const MESH_ROUTES_SETTING: &str = "mesh.routes";
const DIALABLE_ROUTE_KINDS: [RouteKind; 4] = [
    RouteKind::LanV4,
    RouteKind::LanV6,
    RouteKind::TailscaleV4,
    RouteKind::TailscaleV6,
];
const AUDIT: &str = "mesh-transport";

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Whether the mesh port is open, and why not."
)]
pub enum ListenerState {
    #[default]
    Stopped,
    Listening,
    NoMeshCa,
    NoMeshRoute,
}

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Whether the firewall admits only the admitted peers to the mesh port."
)]
pub enum FirewallSync {
    #[default]
    Pending,
    Synced,
    Failed,
    Unsupported,
}

#[orca::object(
    default,
    description = "This system's mesh port: where it listens, whom it admits and whether the firewall agrees."
)]
pub struct MeshPortStatus {
    pub listener: ListenerState,
    #[orca(description = "The mesh-facing routes the mesh port is bound to.")]
    pub bound_routes: Vec<MeshRoute>,
    #[orca(description = "Every dialable route of this system, by the id `mesh_routes` takes.")]
    pub dialable_routes: Vec<MeshRoute>,
    #[orca(description = "Whether the join listener is open for an outstanding join token.")]
    pub join_open: bool,
    pub admitted_peers: u32,
    pub firewall: FirewallSync,
    #[orca(description = "Whether this system advertises itself over mDNS.")]
    pub mdns: bool,
    #[orca(
        optional,
        description = "The route ids marked mesh-facing; unset binds every dialable route."
    )]
    pub mesh_routes: Option<Vec<String>>,
}

#[orca::object(
    eq,
    description = "A route of this system and the id that marks it mesh-facing."
)]
pub struct MeshRoute {
    pub id: String,
    #[orca(flatten)]
    pub route: Route,
}

impl From<Route> for MeshRoute {
    fn from(route: Route) -> Self {
        Self {
            id: route.id(),
            route,
        }
    }
}

static STATUS: RwLock<Option<MeshPortStatus>> = RwLock::new(None);
static ROUTES_CHANGED: Notify = Notify::const_new();

#[must_use]
pub fn status() -> MeshPortStatus {
    STATUS.read_now().clone().unwrap_or_default()
}

fn update_status(f: impl FnOnce(&mut MeshPortStatus)) {
    let mut slot = STATUS.write_now();
    f(slot.get_or_insert_with(MeshPortStatus::default));
}

pub fn set_firewall_sync(state: FirewallSync) {
    update_status(|s| s.firewall = state);
}

pub(crate) fn set_join_open(open: bool) {
    update_status(|s| s.join_open = open);
}

pub fn routes_changed() {
    ROUTES_CHANGED.notify_one();
}

#[must_use]
pub fn bound_addrs() -> Vec<IpAddr> {
    status()
        .bound_routes
        .iter()
        .filter_map(|r| r.route.value.parse().ok())
        .collect()
}

pub fn marked_mesh_routes(conn: &rusqlite::Connection) -> Result<Option<Vec<String>>> {
    db::settings::get(conn, MESH_ROUTES_SETTING)?
        .map(|raw| serde_json::from_str(&raw).context("parse the mesh route ids"))
        .transpose()
}

pub fn set_marked_mesh_routes(conn: &rusqlite::Connection, ids: &[String]) -> Result<()> {
    let dialable = dialable_routes(&local_routes(conn)?);
    if let Some(unknown) = ids
        .iter()
        .find(|id| !dialable.iter().any(|r| &r.id() == *id))
    {
        return Err(contract::OrcaError::invalid_field(
            "mesh_routes",
            format!("`{unknown}` is not a dialable route of this system"),
        ));
    }
    db::settings::set(conn, MESH_ROUTES_SETTING, &serde_json::to_string(ids)?)
}

#[must_use]
pub fn dialable_routes(routes: &[Route]) -> Vec<Route> {
    routes
        .iter()
        .filter(|r| r.enabled)
        .filter(|r| {
            r.route_kind()
                .is_some_and(|k| DIALABLE_ROUTE_KINDS.contains(&k))
        })
        .filter(|r| r.value.parse::<IpAddr>().is_ok())
        .cloned()
        .collect()
}

#[must_use]
pub fn mesh_routes(dialable: &[Route], marked: Option<&[String]>) -> Vec<Route> {
    dialable
        .iter()
        .filter(|r| marked.is_none_or(|ids| ids.contains(&r.id())))
        .cloned()
        .collect()
}

fn local_routes(conn: &rusqlite::Connection) -> Result<Vec<Route>> {
    Ok(db::host_addressing::list_host_addressing(conn)?
        .iter()
        .map(Route::from)
        .collect())
}

struct LocalRoutes {
    dialable: Vec<Route>,
    marked: Option<Vec<String>>,
}

fn read_local_routes() -> Result<LocalRoutes> {
    db::pool::with_read_pooled_or_open(|conn| {
        Ok(LocalRoutes {
            dialable: dialable_routes(&local_routes(conn)?),
            marked: marked_mesh_routes(conn)?,
        })
    })
}

#[must_use]
pub const fn listener_state(has_ca: bool, routes: &[Route]) -> ListenerState {
    if !has_ca {
        ListenerState::NoMeshCa
    } else if routes.is_empty() {
        ListenerState::NoMeshRoute
    } else {
        ListenerState::Listening
    }
}

#[derive(Clone)]
pub(crate) struct Acceptors {
    strict: TlsAcceptor,
    certless_roster: Option<TlsAcceptor>,
    federation: TlsAcceptor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberInbound {
    Member,
    Federated,
}

impl Acceptors {
    pub(crate) fn build(pki_dir: &Path) -> Result<Self> {
        let certless_roster = pki::mesh_compat::ACCEPT_CERTLESS_ROSTER_PEERS
            .then(|| build_certless_acceptor(pki_dir))
            .transpose()?;
        let federation = pki::federation_tls::federation_server_config(
            pki_dir,
            crate::federation_transport::admitted_ca_pins,
            &wire::mesh_frame::ALPN_PROTOCOLS,
        )?;
        Ok(Self {
            strict: build_acceptor(pki_dir)?,
            certless_roster,
            federation: TlsAcceptor::from(Arc::new(federation)),
        })
    }

    fn for_source(
        &self,
        peers: &AdmittedPeers,
        source: IpAddr,
    ) -> Option<(&TlsAcceptor, MemberInbound)> {
        if peers.is_roster(source) {
            let acceptor = self.certless_roster.as_ref().unwrap_or(&self.strict);
            return Some((acceptor, MemberInbound::Member));
        }
        peers
            .contains(source)
            .then_some((&self.federation, MemberInbound::Federated))
    }
}

struct Binder {
    port: u16,
    bound: BTreeMap<IpAddr, (Route, CancellationToken)>,
    shutdown: CancellationToken,
    tracker: TaskTracker,
}

impl Binder {
    const fn new(port: u16, shutdown: CancellationToken, tracker: TaskTracker) -> Self {
        Self {
            port,
            bound: BTreeMap::new(),
            shutdown,
            tracker,
        }
    }

    async fn apply(&mut self, acceptors: &Acceptors, routes: Vec<Route>) {
        let desired: BTreeMap<IpAddr, Route> = routes
            .into_iter()
            .filter_map(|r| Some((r.value.parse::<IpAddr>().ok()?, r)))
            .collect();
        self.bound.retain(|ip, (_, stop)| {
            let keep = desired.contains_key(ip);
            if !keep {
                stop.cancel();
                info!("[mesh] mesh port unbound from {ip}");
            }
            keep
        });
        for (ip, route) in desired {
            if self.bound.contains_key(&ip) {
                continue;
            }
            let addr = SocketAddr::new(ip, self.port);
            match TcpListener::bind(addr).await {
                Ok(listener) => {
                    let stop = self.shutdown.child_token();
                    self.tracker.spawn(serve(
                        listener,
                        acceptors.clone(),
                        stop.clone(),
                        self.tracker.clone(),
                    ));
                    info!("[mesh] mesh port bound to {addr}");
                    self.bound.insert(ip, (route, stop));
                }
                Err(e) => warn!("[mesh] bind mesh port {addr}: {e}"),
            }
        }
    }

    fn clear(&mut self) {
        for (_, stop) in std::mem::take(&mut self.bound).into_values() {
            stop.cancel();
        }
    }

    fn routes(&self) -> Vec<Route> {
        self.bound.values().map(|(r, _)| r.clone()).collect()
    }
}

pub fn spawn(pki_dir: &Path) -> tokio::task::JoinHandle<()> {
    contract::diagnostics::register_audit(AUDIT, audit);
    crate::federation::wire::set_courier(crate::federation_transport::courier);
    crate::federation::wire::set_requester(crate::federation_transport::requester);
    let pki_dir = pki_dir.to_path_buf();
    let binder = Binder::new(
        db::ports::mesh_port(),
        utils::shutdown::token().clone(),
        utils::shutdown::tracker().clone(),
    );
    tokio::spawn(supervise(pki_dir, binder))
}

async fn supervise(pki_dir: PathBuf, mut binder: Binder) {
    let mut acceptors: Option<Acceptors> = None;
    loop {
        rebind(&pki_dir, &mut binder, &mut acceptors).await;
        tokio::select! {
            () = binder.shutdown.cancelled() => return,
            () = ROUTES_CHANGED.notified() => {}
            () = tokio::time::sleep(REBIND_EVERY) => {}
        }
    }
}

async fn rebind(pki_dir: &Path, binder: &mut Binder, acceptors: &mut Option<Acceptors>) {
    let has_ca = pki::mesh_ca_cert_path(pki_dir).exists();
    let local = read_local_routes()
        .inspect_err(|e| warn!("[mesh] mesh routes unreadable: {e:#}"))
        .unwrap_or(LocalRoutes {
            dialable: Vec::new(),
            marked: None,
        });
    let routes = mesh_routes(&local.dialable, local.marked.as_deref());
    let mut state = listener_state(has_ca, &routes);
    if state == ListenerState::Listening && acceptors.is_none() {
        match Acceptors::build(pki_dir) {
            Ok(built) => *acceptors = Some(built),
            Err(e) => {
                warn!("[mesh] mesh TLS acceptor: {e:#}");
                state = ListenerState::Stopped;
            }
        }
    }
    match (state, acceptors.as_ref()) {
        (ListenerState::Listening, Some(built)) => binder.apply(built, routes).await,
        (ListenerState::NoMeshRoute, _) => {
            warn!("[mesh] no route is mesh-facing; the mesh port stays closed");
            binder.clear();
        }
        _ => binder.clear(),
    }
    let bound_routes = binder.routes();
    if state == ListenerState::Listening && bound_routes.is_empty() {
        state = ListenerState::Stopped;
    }
    system::mesh_status::set_listening(!bound_routes.is_empty());
    let admitted = u32::try_from(admitted_peers().len()).unwrap_or(u32::MAX);
    let mdns = db::pool::with_read_pooled_or_open(crate::mdns::enabled).unwrap_or_default();
    update_status(|s| {
        s.listener = state;
        s.bound_routes = bound_routes.into_iter().map(MeshRoute::from).collect();
        s.dialable_routes = local.dialable.into_iter().map(MeshRoute::from).collect();
        s.admitted_peers = admitted;
        s.mdns = mdns;
        s.mesh_routes = local.marked;
    });
}

fn audit() -> utils::BoxFuture<'static, Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async { Ok(findings(&status())) })
}

fn findings(status: &MeshPortStatus) -> Vec<contract::diagnostics::Finding> {
    let ids: Vec<&str> = status
        .dialable_routes
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    let example = ids.first().copied().unwrap_or("tailscale_v4:100.64.0.1");
    let (id, severity, title, detail) = match status.listener {
        ListenerState::NoMeshRoute => (
            "no-mesh-route",
            contract::diagnostics::Severity::Crit,
            "No route is mesh-facing, so the mesh port is closed",
            "orca binds the mesh port only to mesh-facing routes and never to every interface. \
             None of this system's routes is marked mesh-facing.",
        ),
        ListenerState::Listening if status.mesh_routes.is_none() => (
            "mesh-routes-unnarrowed",
            contract::diagnostics::Severity::Info,
            "The mesh port listens on every dialable route",
            "No route is marked mesh-facing yet, so the mesh port binds every LAN and tailnet \
             address. Narrow it to the mesh VLAN or the tailnet.",
        ),
        ListenerState::Listening | ListenerState::Stopped | ListenerState::NoMeshCa => {
            return Vec::new();
        }
    };
    let mut finding = contract::diagnostics::finding(id, "mesh-port", severity, title, detail);
    finding.remediation = Some(
        contract::ManualSteps::new("Which route is mesh-facing is the operator's call")
            .step(
                "Mark the mesh VLAN or tailnet route as mesh-facing",
                format!(
                    "Set `mesh_routes` with `systems.patch`, e.g. `[\"{example}\"]`, from this \
                     system's routes ({}); the mesh port rebinds to it at once.",
                    ids.join(", ")
                ),
            )
            .into(),
    );
    vec![finding]
}

async fn serve(
    listener: TcpListener,
    acceptors: Acceptors,
    shutdown: CancellationToken,
    tracker: TaskTracker,
) {
    loop {
        let (tcp, peer) = tokio::select! {
            () = shutdown.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    warn!(
                        error = %format!("{e:#}"),
                        kind = e.kind().to_string(),
                        "[mesh] accept error"
                    );
                    continue;
                }
            },
        };
        let source = peer.ip().to_canonical();
        let Some((acceptor, inbound)) = acceptors
            .for_source(&admitted_peers(), source)
            .map(|(a, inbound)| (a.clone(), inbound))
        else {
            debug!(peer_addr = %peer, "[mesh] dropped a source outside the roster before TLS");
            continue;
        };
        let Some(permit) = HANDSHAKES.try_acquire(source) else {
            debug!(peer_addr = %peer, "[mesh] too many handshakes in flight from this source");
            continue;
        };
        tracker.spawn(async move {
            let accepted = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await;
            drop(permit);
            match accepted {
                Ok(Ok(tls)) if inbound == MemberInbound::Federated => {
                    if let Err(e) = crate::federation_transport::serve(tls, peer).await {
                        warn!("[federation] {peer} connection error: {e:#}");
                    }
                }
                Ok(Ok(tls)) => serve_connection(tls, peer).await,
                Ok(Err(e)) => log_accept_failure(peer, &format!("{e:#}")),
                Err(_) => log_accept_failure(peer, "TLS handshake timed out"),
            }
        });
    }
}

async fn serve_connection(tls: tokio_rustls::server::TlsStream<TcpStream>, peer: SocketAddr) {
    let sni = tls
        .get_ref()
        .1
        .server_name()
        .map(str::to_owned)
        .unwrap_or_default();
    let certless = tls.get_ref().1.peer_certificates().is_none();
    if certless && admit_accept_failure(peer.ip(), "certless").is_some() {
        warn!(
            "[mesh] {peer} is a roster member without a mesh client certificate; \
             this is accepted for one release only"
        );
    }

    if pki::mesh_compat::accepts_bootstrap_sni(&sni) {
        if let Err(e) =
            crate::handle_mesh_bootstrap_connection(tls, peer, BootstrapSurface::CertlessRoster)
                .await
        {
            warn!("[mesh] {peer} bootstrap connection error: {e:#}");
        }
        return;
    }

    if pki::mesh_compat::accepts_server_sni(&sni) {
        let peer_cn = match extract_peer_cn(&tls) {
            Ok(cn) => cn,
            Err(e) => {
                warn!("[mesh] {peer} connection lacks valid peer cert: {e:#}");
                return;
            }
        };
        if let Err(e) = crate::handle_mesh_connection(tls, peer_cn).await {
            warn!("[mesh] {peer} connection error: {e:#}");
        }
        return;
    }

    warn!("[mesh] {peer} closed connection with unknown SNI: {sni:?}");
}

pub(crate) fn log_accept_failure(peer: SocketAddr, error: &str) {
    if let Some(count) = admit_accept_failure(peer.ip(), error) {
        warn!(
            peer_addr = %peer,
            peer_ip = %peer.ip(),
            peer_port = peer.port(),
            error = %error,
            count,
            "[mesh] TLS accept failed"
        );
    } else {
        debug!(peer_addr = %peer, error = %error, "[mesh] TLS accept failed (repeat)");
    }
}

const ACCEPT_FAILURE_WINDOW: Duration = Duration::from_mins(5);

static ACCEPT_FAILURES: utils::time::SharedRepeatThrottle<(IpAddr, String)> =
    utils::time::SharedRepeatThrottle::new(ACCEPT_FAILURE_WINDOW);

fn admit_accept_failure(ip: IpAddr, error: &str) -> Option<u64> {
    ACCEPT_FAILURES.admit((ip, error.to_owned()), 1, std::time::Instant::now())
}

fn extract_peer_cn(tls: &tokio_rustls::server::TlsStream<TcpStream>) -> Result<String> {
    let (_, conn) = tls.get_ref();
    let certs = conn
        .peer_certificates()
        .context("peer presented no client cert (mTLS misconfigured?)")?;
    let leaf = certs.first().context("peer cert chain empty")?;
    pki::peer_common_name(leaf.as_ref())
}

pub(crate) async fn close_tls<S: AsyncWrite + Unpin + Send>(
    tls: &mut S,
    peer: impl Display + Send,
) {
    match tokio::time::timeout(TLS_CLOSE_TIMEOUT, tls.shutdown()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => warn!("[mesh] {peer} TLS shutdown failed: {e}"),
        Err(_) => warn!("[mesh] {peer} TLS shutdown timed out after {TLS_CLOSE_TIMEOUT:?}"),
    }
}

pub(crate) fn negotiated_codec<IO>(tls: &tokio_rustls::server::TlsStream<IO>) -> Codec {
    Codec::negotiated(tls.get_ref().1.alpn_protocol())
}

pub(crate) async fn respond_and_close<S: AsyncWrite + Unpin + Send>(
    tls: &mut S,
    codec: Codec,
    response: RpcResponse,
    peer: impl Display + Send,
) -> Result<()> {
    write_message(tls, codec, &Message::Response(response))
        .await
        .context("write mesh response")?;
    close_tls(tls, peer).await;
    Ok(())
}

pub(crate) fn build_acceptor(pki_dir: &Path) -> Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(
        pki::mesh_tls::mesh_server_config(pki_dir, &wire::mesh_frame::ALPN_PROTOCOLS)?,
    )))
}

pub(crate) fn build_certless_acceptor(pki_dir: &Path) -> Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(
        pki::mesh_tls::certless_roster_server_config(pki_dir, &wire::mesh_frame::ALPN_PROTOCOLS)?,
    )))
}

pub(crate) fn build_join_acceptor(pki_dir: &Path) -> Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(
        pki::mesh_tls::join_server_config(pki_dir, &wire::mesh_frame::ALPN_PROTOCOLS)?,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls_pki_types::CertificateDer;
    use rustls_pki_types::pem::PemObject;
    use tokio::io::AsyncReadExt;

    fn route(kind: &str, value: &str) -> Route {
        Route::learned(kind, value, "test", 0)
    }

    #[test]
    fn only_marked_routes_are_bound_and_two_lan_routes_are_told_apart() {
        let routes = vec![
            route("lan_v4", "10.0.20.5"),
            route("lan_v4", "10.0.30.5"),
            route("tailscale_v4", "100.64.0.9"),
            route("fqdn", "nas.example"),
        ];
        let dialable = dialable_routes(&routes);
        assert_eq!(dialable.len(), 3);
        assert_eq!(mesh_routes(&dialable, None), dialable);
        let marked = vec!["lan_v4:10.0.30.5".to_owned()];
        let bound = mesh_routes(&dialable, Some(&marked));
        assert_eq!(bound, vec![route("lan_v4", "10.0.30.5")]);
        assert_eq!(listener_state(true, &bound), ListenerState::Listening);
    }

    #[test]
    fn no_mesh_route_means_no_bind_and_a_finding() {
        let routes = vec![route("fqdn", "nas.example")];
        let bound = mesh_routes(&dialable_routes(&routes), None);
        assert!(bound.is_empty());
        assert_eq!(listener_state(true, &bound), ListenerState::NoMeshRoute);
        assert_eq!(listener_state(false, &bound), ListenerState::NoMeshCa);
        let status = MeshPortStatus {
            listener: ListenerState::NoMeshRoute,
            ..MeshPortStatus::default()
        };
        let found = findings(&status);
        assert_eq!(found.len(), 1);
        assert!(found[0].remediation.is_some());
        assert!(findings(&MeshPortStatus::default()).is_empty());
        let unnarrowed = MeshPortStatus {
            listener: ListenerState::Listening,
            ..MeshPortStatus::default()
        };
        assert_eq!(findings(&unnarrowed)[0].kind, "mesh-routes-unnarrowed");
        let narrowed = MeshPortStatus {
            listener: ListenerState::Listening,
            mesh_routes: Some(vec!["tailscale_v4:100.64.0.9".to_owned()]),
            ..MeshPortStatus::default()
        };
        assert!(findings(&narrowed).is_empty());
    }

    fn acceptors_for(pki: &Path) -> Acceptors {
        pki::init_mesh_ca(pki, "test-host").expect("init mesh ca");
        Acceptors::build(pki).expect("acceptors")
    }

    #[test]
    fn a_source_outside_the_roster_is_dropped_before_tls() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        let acceptors = acceptors_for(pki.path());
        let member: IpAddr = "10.0.0.5".parse().unwrap();
        let linked: IpAddr = "10.0.9.1".parse().unwrap();
        let peers = AdmittedPeers::from_roster([member]).with_federated([linked]);
        assert!(
            acceptors
                .for_source(&peers, "10.0.0.6".parse().unwrap())
                .is_none()
        );
        assert_eq!(
            acceptors.for_source(&peers, member).map(|(_, i)| i),
            Some(MemberInbound::Member)
        );
        assert_eq!(
            acceptors.for_source(&peers, linked).map(|(_, i)| i),
            Some(MemberInbound::Federated)
        );
    }

    #[tokio::test]
    async fn binding_follows_route_changes() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        let acceptors = acceptors_for(pki.path());
        let shutdown = CancellationToken::new();
        let mut binder = Binder::new(0, shutdown.clone(), TaskTracker::new());
        binder
            .apply(&acceptors, vec![route("lan_v4", "127.0.0.1")])
            .await;
        assert_eq!(binder.routes(), vec![route("lan_v4", "127.0.0.1")]);
        binder
            .apply(&acceptors, vec![route("lan_v4", "0.0.0.0")])
            .await;
        assert_eq!(binder.routes(), vec![route("lan_v4", "0.0.0.0")]);
        binder.clear();
        assert!(binder.routes().is_empty());
        shutdown.cancel();
    }

    #[tokio::test]
    async fn in_flight_connection_drains_through_tracker() {
        tls::ensure_crypto_provider();
        let tmp = tempfile::NamedTempFile::new().expect("db");
        db::with_db_path(tmp.path().to_path_buf(), async {
            let conn = db::open_default().expect("open db");
            db::mesh::upsert_peer(
                &conn,
                db::mesh::PeerEndpoint {
                    peer_id: &utils::id::new(),
                    hostname: "member",
                    addr: "127.0.0.1",
                    port: 12000,
                },
                Some("fp-member"),
                "",
            )
            .expect("seed roster");
            let pki = tempfile::tempdir().expect("tempdir");
            let acceptors = acceptors_for(pki.path());
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");

            let shutdown = CancellationToken::new();
            let tracker = TaskTracker::new();
            let serve_handle = tokio::spawn(db::with_db_path(
                tmp.path().to_path_buf(),
                serve(listener, acceptors, shutdown.clone(), tracker.clone()),
            ));

            let mut client = TcpStream::connect(addr).await.expect("connect");
            tokio::time::timeout(Duration::from_secs(10), tracked(&tracker))
                .await
                .expect("the listener never tracked the connection");

            shutdown.cancel();
            tokio::time::timeout(Duration::from_secs(2), serve_handle)
                .await
                .expect("accept loop returns on cancel")
                .expect("serve task joins");

            tracker.close();
            assert_eq!(
                tracker.len(),
                1,
                "tracker.wait() must block while the roster member's handshake is in flight"
            );

            client.shutdown().await.ok();
            drop(client);
            tokio::time::timeout(Duration::from_secs(5), tracker.wait())
                .await
                .expect("tracker drains once the in-flight connection completes");
        })
        .await;
    }

    #[tokio::test]
    async fn a_handshake_without_a_client_cert_is_refused() {
        tls::ensure_crypto_provider();
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let acceptor = build_acceptor(pki.path()).expect("acceptor");
        let ca_pem = std::fs::read_to_string(pki::mesh_ca_cert_path(pki.path())).expect("ca");
        let client = tls::client_config(tls::TlsVersions::Tls13)
            .expect("client")
            .with_root_certificates(pki::ca_root_store(&ca_pem).expect("roots"))
            .with_no_client_auth();
        let (client_io, server_io) = tokio::io::duplex(HANDSHAKE_BUFFER_BYTES);
        let server = tokio::spawn(async move { acceptor.accept(server_io).await });
        let sni = rustls::pki_types::ServerName::try_from(pki::MESH_SERVER_SAN).expect("sni");
        let client = tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect(sni, client_io)
            .await;
        let server = server.await.expect("join");
        assert!(server.is_err(), "the mesh port must refuse a certless peer");
        drop(client);
    }

    async fn tracked(tracker: &TaskTracker) {
        while tracker.is_empty() {
            tokio::task::yield_now().await;
        }
    }

    fn install_provider() {
        tls::ensure_crypto_provider();
    }

    const HANDSHAKE_BUFFER_BYTES: usize = 64 * 1024;
    const BACKPRESSURE_BUFFER_BYTES: usize = 4 * 1024;
    const MULTI_MEGABYTE_BODY_BYTES: usize = 8 * 1024 * 1024;
    const BODY_PATTERN: &str = "0123456789abcdef";

    async fn handshake(
        acceptor: TlsAcceptor,
        client: rustls::ClientConfig,
        sni: &'static str,
        buffer_bytes: usize,
    ) -> (
        tokio_rustls::client::TlsStream<tokio::io::DuplexStream>,
        tokio_rustls::server::TlsStream<tokio::io::DuplexStream>,
    ) {
        let (client_io, server_io) = tokio::io::duplex(buffer_bytes);
        let server = tokio::spawn(async move { acceptor.accept(server_io).await });
        let sni = rustls::pki_types::ServerName::try_from(sni).expect("sni");
        let client = tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect(sni, client_io)
            .await
            .expect("client handshake");
        let server = server.await.expect("join").expect("server handshake");
        (client, server)
    }

    fn assert_post_quantum_tls13(conn: &rustls::CommonState) {
        assert_eq!(
            conn.negotiated_key_exchange_group()
                .map(rustls::crypto::SupportedKxGroup::name),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
        assert_eq!(
            conn.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_3)
        );
    }

    async fn member_handshake(
        buffer: usize,
    ) -> (
        tokio_rustls::client::TlsStream<tokio::io::DuplexStream>,
        tokio_rustls::server::TlsStream<tokio::io::DuplexStream>,
    ) {
        let pki = tempfile::tempdir().expect("tempdir");
        pki::init_mesh_ca(pki.path(), "test-host").expect("init mesh ca");
        let acceptor = build_acceptor(pki.path()).expect("acceptor");
        let bundle = pki::load_mesh_client(pki.path()).expect("client bundle");
        let client_cfg =
            pki::mesh_tls::mesh_client_config(&bundle, &wire::mesh_frame::ALPN_PROTOCOLS)
                .expect("client config");
        handshake(acceptor, client_cfg, pki::MESH_SERVER_SAN, buffer).await
    }

    #[tokio::test]
    async fn mesh_client_and_listener_negotiate_x25519mlkem768_over_tls13() {
        let (client, server) = member_handshake(HANDSHAKE_BUFFER_BYTES).await;

        assert_post_quantum_tls13(client.get_ref().1);
        assert_post_quantum_tls13(server.get_ref().1);
        let presented = server.get_ref().1.peer_certificates().expect("client cert");
        assert_eq!(
            pki::peer_common_name(presented[0].as_ref()).expect("cn"),
            "test-host"
        );
    }

    #[tokio::test]
    async fn respond_and_close_delivers_a_multi_megabyte_frame_then_close_notify_under_backpressure()
     {
        install_provider();
        let (mut client, mut server) = member_handshake(BACKPRESSURE_BUFFER_BYTES).await;
        let body = BODY_PATTERN.repeat(MULTI_MEGABYTE_BODY_BYTES / BODY_PATTERN.len());
        let codec = negotiated_codec(&server);
        assert_eq!(codec, Codec::Binary);
        let sent = RpcResponse::ok(serde_json::json!(1), serde_json::json!(body.clone()));
        let server = tokio::spawn(async move {
            respond_and_close(&mut server, codec, sent, "test-peer")
                .await
                .expect("respond and close");
        });

        let message = wire::mesh_frame::read_message(&mut client, codec)
            .await
            .expect("read frame");
        let Message::Response(reply) = message else {
            panic!("expected a response");
        };
        let received = reply
            .result
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let mut trailing = [0_u8; 1];
        let after_frame = client.read(&mut trailing).await.expect("close_notify");
        server.await.expect("server task");
        assert_eq!(received, body);
        assert_eq!(after_frame, 0);
    }

    #[tokio::test]
    async fn bootstrap_client_and_listener_negotiate_x25519mlkem768_over_tls13() {
        let pki = tempfile::tempdir().expect("tempdir");
        let acceptor = build_join_acceptor(pki.path()).expect("acceptor");
        let (cert_pem, _) = pki::load_or_init_bootstrap_cert(pki.path()).expect("bootstrap cert");
        let leaf = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
            .next()
            .expect("one cert")
            .expect("der");
        let fp = pki::spki_fingerprint_der(leaf.as_ref()).expect("fingerprint");
        let verifier = pki::pinned_bootstrap_verifier(fp);
        let client_cfg = crate::bootstrap_client_tls(verifier).expect("client config");

        let (client, server) = handshake(
            acceptor,
            client_cfg,
            pki::MESH_BOOTSTRAP_SAN,
            HANDSHAKE_BUFFER_BYTES,
        )
        .await;

        assert_post_quantum_tls13(client.get_ref().1);
        assert_post_quantum_tls13(server.get_ref().1);
    }
}
