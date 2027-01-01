use anyhow::{Context, Result};
use mdns_sd::{DaemonEvent, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::path::Path;
use tracing::{debug, info, warn};

const SERVICE_TYPE: &str = "_orca._tcp.local.";
pub const MDNS_SETTING: &str = "mesh.mdns";

pub fn enabled(conn: &rusqlite::Connection) -> Result<bool> {
    Ok(::settings::get_in(db::table::Tx::on(conn), MDNS_SETTING)?.as_deref() == Some("true"))
}

pub fn set_enabled(conn: &rusqlite::Connection, on: bool) -> Result<()> {
    ::settings::set_in(
        db::table::Tx::on(conn),
        MDNS_SETTING,
        if on { "true" } else { "false" },
    )
}

static PUBLISHED: std::sync::OnceLock<(ServiceDaemon, u16)> = std::sync::OnceLock::new();

pub fn republish(facts: &crate::discovery::DiscoveryFacts) {
    let Some((daemon, port)) = PUBLISHED.get() else {
        return;
    };
    let ad = Advertisement {
        facts: facts.clone(),
        port: *port,
    };
    match ad.into_service_info() {
        Ok(info) => match daemon.register(info) {
            Ok(()) => info!("[mdns] advertisement updated"),
            Err(e) => warn!("[mdns] re-register failed: {e}"),
        },
        Err(e) => warn!("[mdns] rebuild advertisement failed: {e:#}"),
    }
}

#[derive(Debug, Clone)]
pub struct Advertisement {
    pub facts: crate::discovery::DiscoveryFacts,
    pub port: u16,
}

impl Advertisement {
    fn txt(&self) -> HashMap<String, String> {
        let mut props = HashMap::from([("pubkey_fp".to_owned(), self.facts.pubkey_fp.clone())]);
        if let Some(mesh) = &self.facts.mesh {
            props.insert("mesh_id".to_owned(), mesh.mesh_id.clone());
        }
        props
    }

    fn into_service_info(self) -> Result<ServiceInfo> {
        let props = self.txt();
        let fp = &self.facts.pubkey_fp;
        let instance = format!("orca-{}", fp.get(..8).unwrap_or(fp));
        let host_fqdn = format!("{instance}.local.");
        ServiceInfo::new(
            SERVICE_TYPE,
            &instance,
            &host_fqdn,
            "",
            self.port,
            Some(props),
        )
        .context("build mDNS ServiceInfo")
        .map(ServiceInfo::enable_addr_auto)
    }
}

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
        if let Err(e) = daemon.accept_unsolicited(true) {
            warn!("[mdns] accept_unsolicited(true) failed: {e}");
        }
        let port = ad.port;
        let info = ad.into_service_info()?;
        let instance_fullname = info.get_fullname().to_owned();
        daemon.register(info).context("register mDNS service")?;
        if PUBLISHED.set((daemon.clone(), port)).is_err() {
            warn!("[mdns] advertisement already published once");
        }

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
        return;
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
    let advert = crate::discovery::parse_advert(|key| props.get_property_val_str(key));
    let state = advert.state.clone();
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

    let verified = record_sighting(Sighting {
        pubkey_fp: &pubkey_fp,
        peer_id: peer_id.as_deref(),
        hostname: &hostname,
        addr: &addr,
        port,
        can_invite,
        advert: &advert,
    });
    match verified {
        Err(e) => warn!("[mdns] upsert_discovery failed for {hostname}: {e}"),
        Ok(verified) => {
            info!(
                "[mdns] discovered {hostname} ({addr}:{port}) state={state} can_invite={can_invite} verified={verified}"
            );
            if !verified {
                spawn_verification(&advert, &pubkey_fp, &addr);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Sighting<'a> {
    pubkey_fp: &'a str,
    peer_id: Option<&'a str>,
    hostname: &'a str,
    addr: &'a str,
    port: u16,
    can_invite: bool,
    advert: &'a crate::discovery::ParsedAdvert,
}

fn record_sighting(s: Sighting<'_>) -> Result<bool> {
    let own = crate::discovery::own_mesh();
    let foreign_allowed = !matches!(
        FOREIGN_WRITES.failure(s.addr),
        auth::throttle::CheckOutcome::Throttled { .. }
    );
    db::pool::with_pooled_or_open(|conn| {
        db::mesh::upsert_discovery(
            conn,
            db::mesh::DiscoveredPeer {
                pubkey_fp: s.pubkey_fp,
                peer_id: s.peer_id,
                hostname: s.hostname,
                addr: s.addr,
                port: s.port,
                state: &s.advert.state,
                can_invite: s.can_invite,
            },
        )?;
        db::mesh::set_discovery_advert(conn, s.pubkey_fp, s.advert.as_db())?;
        if foreign_allowed
            && let (Some(mesh_id), Some(mesh_fp)) =
                (s.advert.mesh_id.as_deref(), s.advert.mesh_fp.as_deref())
            && crate::discovery::is_foreign(own.as_ref(), mesh_id, mesh_fp)
        {
            db::mesh::upsert_foreign_mesh(
                conn,
                db::mesh::SeenForeignMesh {
                    mesh_id,
                    mesh_fp,
                    mesh_name: s.advert.mesh_name.as_deref(),
                    verified: false,
                },
            )?;
        }
        db::mesh::discovery_verified(conn, s.pubkey_fp)
    })
}

static FOREIGN_WRITES: std::sync::LazyLock<auth::throttle::InviteThrottle> =
    std::sync::LazyLock::new(|| auth::throttle::InviteThrottle::with_limits(20, 1_000_000));

static VERIFY_FETCHES: std::sync::LazyLock<auth::throttle::InviteThrottle> =
    std::sync::LazyLock::new(|| auth::throttle::InviteThrottle::with_limits(4, 1_000_000));

fn spawn_verification(advert: &crate::discovery::ParsedAdvert, pubkey_fp: &str, addr: &str) {
    let Some(url) = advert.fetch_url(addr) else {
        return;
    };
    if matches!(
        VERIFY_FETCHES.failure(pubkey_fp),
        auth::throttle::CheckOutcome::Throttled { .. }
    ) {
        return;
    }
    let claim = advert.claim(pubkey_fp);
    tokio::spawn(async move {
        match crate::discovery::verify_neighbour(url, claim).await {
            Ok(statement) => info!("[mdns] verified {}", statement.facts.hostname),
            Err(e) => debug!("[mdns] neighbour stays unverified: {e:#}"),
        }
    });
}

pub fn build_advertisement(
    pki_dir: &Path,
    port: u16,
    endpoints: crate::discovery::ListenConfig,
) -> Result<Advertisement> {
    Ok(Advertisement {
        facts: crate::discovery::refresh(pki_dir, endpoints)?,
        port,
    })
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mdns_is_off_by_default() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async {
            let conn = db::open_default().unwrap();
            assert!(!enabled(&conn).unwrap());
            set_enabled(&conn, true).unwrap();
            assert!(enabled(&conn).unwrap());
        })
        .await;
    }

    #[test]
    fn the_advertisement_carries_only_a_mesh_id_and_a_fingerprint() {
        let facts: crate::discovery::DiscoveryFacts = serde_json::from_value(serde_json::json!({
            "txtvers": 1, "peer_id": "p", "hostname": "secret-host", "pubkey_fp": "abcdef0123",
            "endpoints": [], "fqdn_configured": false, "signin": "/signin", "api_version": "9",
            "mesh": { "mesh_id": "m1", "mesh_fp": "ff" }
        }))
        .unwrap();
        let ad = Advertisement { facts, port: 12000 };
        let mut keys: Vec<String> = ad.txt().into_keys().collect();
        keys.sort();
        assert_eq!(keys, vec!["mesh_id".to_owned(), "pubkey_fp".to_owned()]);
        let info = ad.into_service_info().unwrap();
        assert!(!info.get_hostname().contains("secret-host"));
    }
}
