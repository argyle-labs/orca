use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use utils::sync::LockExt;

pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HANDSHAKES_PER_SOURCE: usize = 4;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdmittedPeers {
    roster: BTreeSet<IpAddr>,
    federated: BTreeSet<IpAddr>,
}

impl AdmittedPeers {
    pub fn from_roster<I: IntoIterator<Item = IpAddr>>(addrs: I) -> Self {
        Self {
            roster: addrs.into_iter().map(|ip| ip.to_canonical()).collect(),
            federated: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.roster.contains(&ip) || self.federated.contains(&ip)
    }

    #[must_use]
    pub fn with_federated<I: IntoIterator<Item = IpAddr>>(mut self, addrs: I) -> Self {
        self.federated = addrs.into_iter().map(|ip| ip.to_canonical()).collect();
        self
    }

    #[must_use]
    pub fn is_roster(&self, ip: IpAddr) -> bool {
        self.roster.contains(&ip.to_canonical())
    }

    pub fn addrs(&self) -> impl Iterator<Item = IpAddr> + '_ {
        self.roster.union(&self.federated).copied()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.addrs().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.roster.is_empty() && self.federated.is_empty()
    }
}

pub fn admitted_peers() -> AdmittedPeers {
    let roster = db::pool::with_read_pooled_or_open(db::mesh::roster_addresses)
        .inspect_err(|e| tracing::warn!("[mesh] roster addresses unreadable: {e:#}"))
        .unwrap_or_default();
    let federated = crate::federation::admitted_peers();
    admitted_from(
        &roster,
        federated
            .iter()
            .flat_map(|p| p.routes.iter().map(String::as_str)),
    )
}

fn admitted_from<'a>(roster: &[String], federated: impl Iterator<Item = &'a str>) -> AdmittedPeers {
    AdmittedPeers::from_roster(roster.iter().filter_map(|addr| roster_ip(addr)))
        .with_federated(federated.filter_map(roster_ip))
}

fn roster_ip(addr: &str) -> Option<IpAddr> {
    let parsed = pki::parse_peer_addr(addr, db::ports::mesh_port())
        .ok()
        .and_then(|(host, _)| {
            host.split_once('%')
                .map_or(host.as_str(), |(ip, _zone)| ip)
                .parse::<IpAddr>()
                .ok()
        });
    if parsed.is_none() {
        tracing::warn!("[mesh] roster address {addr:?} is not an IP address; not admitted");
    }
    parsed
}

#[derive(Debug)]
pub(crate) struct HandshakeGate {
    in_flight: Mutex<BTreeMap<IpAddr, usize>>,
    max: usize,
}

#[derive(Debug)]
pub(crate) struct HandshakePermit {
    gate: &'static HandshakeGate,
    source: IpAddr,
}

impl HandshakeGate {
    pub(crate) const fn new(max: usize) -> Self {
        Self {
            in_flight: Mutex::new(BTreeMap::new()),
            max,
        }
    }

    pub(crate) fn try_acquire(&'static self, source: IpAddr) -> Option<HandshakePermit> {
        let admitted = take_slot(&mut self.in_flight.locked(), source, self.max);
        admitted.then_some(HandshakePermit { gate: self, source })
    }
}

fn take_slot(in_flight: &mut BTreeMap<IpAddr, usize>, source: IpAddr, max: usize) -> bool {
    let count = in_flight.entry(source).or_default();
    let admitted = *count < max;
    *count += usize::from(admitted);
    admitted
}

impl Drop for HandshakePermit {
    fn drop(&mut self) {
        let mut in_flight = self.gate.in_flight.locked();
        if let Some(count) = in_flight.get_mut(&self.source) {
            *count -= 1;
            if *count == 0 {
                in_flight.remove(&self.source);
            }
        }
    }
}

pub(crate) static HANDSHAKES: HandshakeGate = HandshakeGate::new(MAX_HANDSHAKES_PER_SOURCE);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_membership_ignores_v4_mapping() {
        let peers = AdmittedPeers::from_roster(["10.0.0.5".parse().unwrap()]);
        assert!(peers.contains("::ffff:10.0.0.5".parse().unwrap()));
        assert!(peers.is_roster("10.0.0.5".parse().unwrap()));
        assert!(!peers.contains("10.0.0.6".parse().unwrap()));
        assert_eq!(peers.len(), 1);
    }

    #[test]
    fn roster_addresses_parse_with_ports_and_zones() {
        assert_eq!(roster_ip("10.0.0.5"), "10.0.0.5".parse().ok());
        assert_eq!(roster_ip("10.0.0.5:12002"), "10.0.0.5".parse().ok());
        assert_eq!(roster_ip("[fe80::1%eth0]:12002"), "fe80::1".parse().ok());
        assert_eq!(roster_ip("fe80::1%eth0"), "fe80::1".parse().ok());
        assert_eq!(roster_ip("node-1.lan:12002"), None);
    }

    #[test]
    fn a_zoned_ipv6_federated_route_is_admitted() {
        let peers = admitted_from(&[], ["[fe80::7%en0]:12002"].into_iter());
        assert!(peers.contains("fe80::7".parse().unwrap()));
        assert!(!peers.is_roster("fe80::7".parse().unwrap()));
    }

    #[test]
    fn concurrent_handshakes_are_bounded_per_source() {
        static GATE: HandshakeGate = HandshakeGate::new(2);
        let a: IpAddr = "10.0.0.5".parse().unwrap();
        let b: IpAddr = "10.0.0.6".parse().unwrap();
        let first = GATE.try_acquire(a).unwrap();
        let _second = GATE.try_acquire(a).unwrap();
        assert!(GATE.try_acquire(a).is_none());
        assert!(GATE.try_acquire(b).is_some());
        drop(first);
        assert!(GATE.try_acquire(a).is_some());
    }
}
