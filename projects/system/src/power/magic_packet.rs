use std::net::{Ipv4Addr, SocketAddrV4};

use anyhow::{Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::mesh::power_state::WakeTarget;

const WOL_PORT: u16 = 9;
const SYNC_STREAM: [u8; 6] = [0xFF; 6];
const MAC_REPEATS: usize = 16;

pub type Mac = [u8; 6];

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

pub fn parse_mac(raw: &str) -> Result<Mac> {
    let octets: Vec<&str> = raw.trim().split([':', '-']).collect();
    anyhow::ensure!(octets.len() == 6, "`{raw}` is not a MAC address");
    let mut mac = [0u8; 6];
    for (slot, octet) in mac.iter_mut().zip(octets) {
        *slot = u8::from_str_radix(octet, 16)
            .with_context(|| format!("`{raw}` is not a MAC address"))?;
    }
    anyhow::ensure!(mac != [0; 6] && mac != [0xFF; 6], "`{raw}` cannot be woken");
    Ok(mac)
}

pub fn packet(mac: &Mac) -> Vec<u8> {
    let mut out = SYNC_STREAM.to_vec();
    for _ in 0..MAC_REPEATS {
        out.extend_from_slice(mac);
    }
    out
}

pub fn destinations(lan_v4: &[String]) -> Vec<SocketAddrV4> {
    let mut out = vec![SocketAddrV4::new(Ipv4Addr::BROADCAST, WOL_PORT)];
    for addr in lan_v4.iter().filter_map(|a| a.parse::<Ipv4Addr>().ok()) {
        let [a, b, c, _] = addr.octets();
        let directed = SocketAddrV4::new(Ipv4Addr::new(a, b, c, 255), WOL_PORT);
        if !out.contains(&directed) {
            out.push(directed);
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

pub fn send_wake(target: &WakeTarget, sender: &dyn PacketSender) -> Result<WakeSent> {
    let macs = target
        .macs
        .iter()
        .map(|m| parse_mac(m).map(|mac| (m.to_ascii_lowercase(), mac)))
        .collect::<Result<Vec<_>>>()?;
    anyhow::ensure!(!macs.is_empty(), "no wake MAC is recorded for this system");
    let destinations = destinations(&target.lan_v4);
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

    #[test]
    fn it_broadcasts_on_port_nine_and_on_each_lan_slash_24() {
        let to = destinations(&["10.0.0.9".into(), "10.0.0.20".into(), "nope".into()]);
        let to: Vec<String> = to.iter().map(ToString::to_string).collect();
        assert_eq!(to, ["255.255.255.255:9", "10.0.0.255:9"]);
    }

    #[test]
    fn every_mac_goes_to_every_destination() {
        let sender = Recorded::default();
        let target = WakeTarget {
            macs: vec!["aa:bb:cc:dd:ee:01".into(), "aa:bb:cc:dd:ee:02".into()],
            lan_v4: vec!["10.0.0.9".into()],
        };
        let sent = send_wake(&target, &sender).unwrap();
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
        assert!(send_wake(&WakeTarget::default(), &sender).is_err());
        assert!(sender.0.lock().unwrap().is_empty());
    }
}
