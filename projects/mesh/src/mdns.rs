use anyhow::{Context, Result};
use mdns_sd::{DaemonEvent, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::path::Path;
use tracing::{debug, info, warn};

const SERVICE_TYPE: &str = "_orca._tcp.local.";

#[derive(Debug, Clone)]
pub struct Advertisement {
    pub peer_id: String,
    pub state: String, // "unclaimed" | "mesh:<mesh_id>"
    pub can_invite: bool,
    pub pubkey_fp: String,
    pub hostname: String, // bare hostname, no .local
    pub port: u16,
}

impl Advertisement {
    fn into_service_info(self) -> Result<ServiceInfo> {
        let host_fqdn = format!("{}.local.", self.hostname);
        let mut props: HashMap<String, String> = HashMap::new();
        props.insert("peer_id".into(), self.peer_id);
        props.insert("state".into(), self.state);
        props.insert(
            "can_invite".into(),
            if self.can_invite { "1" } else { "0" }.into(),
        );
        props.insert("pubkey_fp".into(), self.pubkey_fp.clone());
        props.insert("port".into(), self.port.to_string());

        // We deliberately bind addresses via "" — mdns-sd auto-detects local
        // interfaces. The instance name is the pubkey fp so two orcas on the
        // same hostname don't collide (e.g. mid-rename, dual-boot).
        let instance = format!(
            "orca-{}",
            self.pubkey_fp.get(..8).unwrap_or(&self.pubkey_fp)
        );
        ServiceInfo::new(
            SERVICE_TYPE,
            &instance,
            &host_fqdn,
            "", // auto-detect IPs
            self.port,
            Some(props),
        )
        .context("build mDNS ServiceInfo")
        .map(ServiceInfo::enable_addr_auto)
    }
}

/// Per-host mDNS state. Drop to stop advertising and browsing.
pub struct Mdns {
    instance_fullname: String,
    _daemon: ServiceDaemon,
    _browse_task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for Mdns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mdns")
            .field("instance_fullname", &self.instance_fullname)
            .finish_non_exhaustive()
    }
}

fn log_daemon_event(ev: DaemonEvent) {
    match ev {
        DaemonEvent::IpAdd(ip) => info!("[mdns] iface IP added: {ip}"),
        DaemonEvent::IpDel(ip) => info!("[mdns] iface IP removed: {ip}"),
        DaemonEvent::Error(e) => warn!("[mdns] daemon error: {e}"),
        DaemonEvent::Announce(name, addr) => debug!("[mdns] announced {name} via {addr}"),
        DaemonEvent::NameChange(c) => info!("[mdns] name change: {c:?}"),
        DaemonEvent::Respond(addr) => debug!("[mdns] respond via {addr}"),
        _ => {}
    }
}

impl Mdns {
    pub fn start(ad: Advertisement) -> Result<Self> {
        let daemon = ServiceDaemon::new().context("create mDNS daemon")?;
        // Accept gratuitous announces from peer register() calls. Without
        // this, the browser silently drops every response that didn't match
        // a query WE sent — which on a quiet LAN means we only ever see our
        // own loopback announce. See mdns-sd ServiceDaemon::accept_unsolicited.
        if let Err(e) = daemon.accept_unsolicited(true) {
            warn!("[mdns] accept_unsolicited(true) failed: {e}");
        }
        let info = ad.into_service_info()?;
        let instance_fullname = info.get_fullname().to_owned();
        daemon.register(info).context("register mDNS service")?;

        let browse_rx = daemon.browse(SERVICE_TYPE).context("start mDNS browse")?;
        let our_instance = instance_fullname.clone();

        let browse_task = tokio::spawn(async move {
            loop {
                match browse_rx.recv_async().await {
                    Ok(event) => handle_event(event, &our_instance),
                    Err(e) => {
                        debug!("[mdns] browse channel closed: {e}");
                        break;
                    }
                }
            }
        });

        if let Ok(monitor_rx) = daemon.monitor() {
            tokio::spawn(async move {
                while let Ok(ev) = monitor_rx.recv_async().await {
                    log_daemon_event(ev);
                }
            });
        }

        Ok(Self {
            instance_fullname,
            _daemon: daemon,
            _browse_task: browse_task,
        })
    }
}

fn handle_event(event: ServiceEvent, our_instance: &str) {
    let info = match event {
        ServiceEvent::ServiceResolved(info) => info,
        ServiceEvent::SearchStarted(ty) => {
            info!("[mdns] search started for {ty}");
            return;
        }
        ServiceEvent::ServiceFound(_, fullname) => {
            debug!("[mdns] found (unresolved) {fullname}");
            return;
        }
        ServiceEvent::ServiceRemoved(_, fullname) => {
            info!("[mdns] peer removed: {fullname}");
            return;
        }
        ServiceEvent::SearchStopped(ty) => {
            warn!("[mdns] search stopped for {ty}");
            return;
        }
        _ => return,
    };
    if info.get_fullname() == our_instance {
        return; // don't self-discover
    }

    let props = info.get_properties();
    let pubkey_fp = match props.get_property_val_str("pubkey_fp") {
        Some(v) if !v.is_empty() => v.to_owned(),
        _ => {
            warn!(
                "[mdns] peer {} has no pubkey_fp, skipping",
                info.get_fullname()
            );
            return;
        }
    };
    let peer_id = props.get_property_val_str("peer_id").map(str::to_owned);
    let state = props
        .get_property_val_str("state")
        .unwrap_or("unclaimed")
        .to_owned();
    let can_invite = props.get_property_val_str("can_invite") == Some("1");
    let port = props
        .get_property_val_str("port")
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| info.get_port());

    let hostname = info
        .get_hostname()
        .trim_end_matches(".local.")
        .trim_end_matches('.')
        .to_owned();
    let addr = pick_best_addr(
        info.get_addresses()
            .iter()
            .map(mdns_sd::ScopedIp::to_ip_addr),
    )
    .map_or_else(|| hostname.clone(), |ip| ip.to_string());

    if let Err(e) = db::pool::with_pooled_or_open(|conn| {
        db::mesh::upsert_discovery(
            conn,
            db::mesh::DiscoveredPeer {
                pubkey_fp: &pubkey_fp,
                peer_id: peer_id.as_deref(),
                hostname: &hostname,
                addr: &addr,
                port,
                state: &state,
                can_invite,
            },
        )
    }) {
        warn!("[mdns] upsert_discovery failed for {hostname}: {e}");
    } else {
        info!("[mdns] discovered {hostname} ({addr}:{port}) state={state} can_invite={can_invite}");
    }
}

pub fn build_advertisement(pki_dir: &Path, port: u16) -> Result<Advertisement> {
    let signing = utils::pki::load_or_init_bootstrap_key(pki_dir)?;
    let pubkey_fp = utils::pki::bootstrap_pubkey_fingerprint(&signing.verifying_key());

    let hostname = system::host_identity::hostname().to_owned();
    let can_invite = utils::pki::has_mesh_ca_key(pki_dir);
    // mesh_id + secure from DB; failures non-fatal (we just advertise unclaimed).
    let (mesh_id, secure) = db::pool::with_pooled_or_open(|conn| {
        Ok((
            db::mesh::get_mesh_id(conn).unwrap_or(None),
            db::mesh::get_secure(conn).unwrap_or(false),
        ))
    })
    .unwrap_or((None, false));
    Ok(Advertisement {
        peer_id: system::host_identity::machine_id().to_owned(),
        state: mesh_id.map_or_else(|| "unclaimed".to_owned(), |id| format!("mesh:{id}")),
        can_invite: can_invite && secure,
        pubkey_fp,
        hostname,
        port,
    })
}

/// Rank addresses so an offer push dials a routable one.
/// Lower score = better. Prefer routable IPv4, then routable IPv6, then
/// link-local IPv4, then link-local IPv6 (last resort — won't route between
/// hosts without scope id).
const fn addr_score(ip: &std::net::IpAddr) -> u8 {
    match ip {
        std::net::IpAddr::V4(v4) => {
            if v4.is_link_local() || v4.is_loopback() {
                2
            } else {
                0
            }
        }
        std::net::IpAddr::V6(v6) => {
            let seg = v6.segments();
            let link_local = (seg[0] & 0xffc0) == 0xfe80;
            if link_local || v6.is_loopback() { 3 } else { 1 }
        }
    }
}

fn pick_best_addr<I: IntoIterator<Item = std::net::IpAddr>>(addrs: I) -> Option<std::net::IpAddr> {
    addrs.into_iter().min_by_key(addr_score)
}
