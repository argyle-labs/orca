use std::net::{Ipv4Addr, SocketAddrV4};

use anyhow::{Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::mesh::power_state::WakeTarget;

const WOL_PORT: u16 = 9;
const SYNC_STREAM: [u8; 6] = [0xFF; 6];
const MAC_REPEATS: usize = 16;

pub use wol::{Mac, parse_mac};

pub trait PacketSender {
    fn send(&self, packet: &[u8], to: SocketAddrV4) -> std::io::Result<()>;
}

pub struct UdpBroadcast;

impl PacketSender for UdpBroadcast {
    fn send(&self, packet: &[u8], to: SocketAddrV4) -> std::io::Result<()> {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.set_broadcast(true)?;
        socket.send_to(packet, to)?;
        Ok(())
    }
}

pub fn packet(mac: &Mac) -> Vec<u8> {
    let mut out = SYNC_STREAM.to_vec();
    for _ in 0..MAC_REPEATS {
        out.extend_from_slice(mac);
    }
    out
}

/// One of this host's own IPv4 networks, with its real netmask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalNet {
    pub ip: Ipv4Addr,
    pub netmask: Ipv4Addr,
}

impl LocalNet {
    fn contains(self, addr: Ipv4Addr) -> bool {
        let mask = u32::from(self.netmask);
        u32::from(self.ip) & mask == u32::from(addr) & mask
    }

    /// `None` for /31 and /32 links, which have no broadcast address.
    fn broadcast(self) -> Option<Ipv4Addr> {
        let mask = u32::from(self.netmask);
        (mask.count_ones() <= 30).then(|| Ipv4Addr::from(u32::from(self.ip) | !mask))
    }
}

pub fn local_nets() -> Vec<LocalNet> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some(LocalNet {
                ip: v4.ip,
                netmask: v4.netmask,
            }),
            if_addrs::IfAddr::V6(_) => None,
        })
        .collect()
}

/// The limited broadcast, plus the directed broadcast of each of this host's
/// networks that holds one of the target's addresses. A target on no local
/// network gets no directed broadcast rather than a guessed one.
pub fn destinations(lan_v4: &[String], local: &[LocalNet]) -> Vec<SocketAddrV4> {
    let mut out = vec![SocketAddrV4::new(Ipv4Addr::BROADCAST, WOL_PORT)];
    for addr in lan_v4.iter().filter_map(|a| a.parse::<Ipv4Addr>().ok()) {
        for net in local.iter().filter(|n| n.contains(addr)) {
            let Some(broadcast) = net.broadcast() else {
                continue;
            };
            let directed = SocketAddrV4::new(broadcast, WOL_PORT);
            if !out.contains(&directed) {
                out.push(directed);
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WakeSent {
    pub macs: Vec<String>,
    pub sent_to: Vec<String>,
}

pub fn send_wake(
    target: &WakeTarget,
    local: &[LocalNet],
    sender: &dyn PacketSender,
) -> Result<WakeSent> {
    let macs = target
        .macs
        .iter()
        .map(|m| parse_mac(m).map(|mac| (m.to_ascii_lowercase(), mac)))
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(!macs.is_empty(), "no wake MAC is recorded for this system");
    let destinations = destinations(&target.lan_v4, local);
    let mut sent = WakeSent::default();
    for (label, mac) in &macs {
        let packet = packet(mac);
        for to in &destinations {
            sender
                .send(&packet, *to)
                .with_context(|| format!("send magic packet for {label} to {to}"))?;
        }
        sent.macs.push(label.clone());
    }
    sent.sent_to = destinations.iter().map(ToString::to_string).collect();
    Ok(sent)
}

#[cfg(test)]
#[expect(
    clippy::significant_drop_tightening,
    reason = "test guards and spy locks are held to the end of the test on purpose"
)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorded(Mutex<Vec<(Vec<u8>, SocketAddrV4)>>);

    impl PacketSender for Recorded {
        fn send(&self, packet: &[u8], to: SocketAddrV4) -> std::io::Result<()> {
            self.0.lock().unwrap().push((packet.to_vec(), to));
            Ok(())
        }
    }

    #[test]
    fn the_packet_is_six_ff_then_the_mac_sixteen_times() {
        let mac = parse_mac("AA-bb-cc-dd-ee-01").unwrap();
        let p = packet(&mac);
        assert_eq!(p.len(), 102);
        assert_eq!(&p[..6], &[0xFF; 6]);
        assert!(p[6..].chunks(6).all(|c| c == mac));
    }

    #[test]
    fn unwakeable_and_malformed_macs_are_refused() {
        for bad in [
            "",
            "aa:bb",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "zz:bb:cc:dd:ee:ff",
        ] {
            assert!(parse_mac(bad).is_err(), "{bad}");
        }
    }

    fn net(ip: &str, mask: &str) -> LocalNet {
        LocalNet {
            ip: ip.parse().unwrap(),
            netmask: mask.parse().unwrap(),
        }
    }

    fn sent_to(lan_v4: &[&str], local: &[LocalNet]) -> Vec<String> {
        let lan_v4: Vec<String> = lan_v4.iter().map(|a| (*a).to_owned()).collect();
        destinations(&lan_v4, local)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn the_directed_broadcast_follows_the_real_prefix() {
        let slash_23 = [net("10.0.0.4", "255.255.254.0")];
        assert_eq!(
            sent_to(&["10.0.1.9", "10.0.0.20", "nope"], &slash_23),
            ["255.255.255.255:9", "10.0.1.255:9"]
        );
        let slash_16 = [net("10.0.7.4", "255.255.0.0")];
        assert_eq!(
            sent_to(&["10.0.200.9"], &slash_16),
            ["255.255.255.255:9", "10.0.255.255:9"]
        );
    }

    #[test]
    fn a_target_on_no_local_network_gets_only_the_limited_broadcast() {
        let here = [net("10.0.0.4", "255.255.255.0")];
        assert_eq!(sent_to(&["10.0.9.9"], &here), ["255.255.255.255:9"]);
        let point_to_point = [net("10.0.0.4", "255.255.255.254")];
        assert_eq!(
            sent_to(&["10.0.0.5"], &point_to_point),
            ["255.255.255.255:9"]
        );
    }

    #[test]
    fn every_mac_goes_to_every_destination() {
        let sender = Recorded::default();
        let target = WakeTarget {
            macs: vec!["aa:bb:cc:dd:ee:01".into(), "aa:bb:cc:dd:ee:02".into()],
            lan_v4: vec!["10.0.0.9".into()],
            ..WakeTarget::default()
        };
        let sent = send_wake(&target, &[net("10.0.0.4", "255.255.255.0")], &sender).unwrap();
        assert_eq!(sent.macs.len(), 2);
        let recorded = sender.0.lock().unwrap();
        assert_eq!(recorded.len(), 4);
        assert!(
            recorded
                .iter()
                .all(|(p, to)| p.len() == 102 && to.port() == 9)
        );
    }

    #[test]
    fn no_recorded_mac_sends_nothing() {
        let sender = Recorded::default();
        assert!(send_wake(&WakeTarget::default(), &[], &sender).is_err());
        assert!(sender.0.lock().unwrap().is_empty());
    }
}
