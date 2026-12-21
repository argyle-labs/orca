pub mod ethtool;
pub mod helper;

use std::path::Path;

use anyhow::{Context, Result};

pub type Mac = [u8; 6];

pub const SYS_CLASS_NET: &str = "/sys/class/net";
pub const LINK_PATH: &str = "/etc/systemd/network/50-orca-wol.link";
pub const MAX_MACS: usize = 8;

pub fn parse_mac(raw: &str) -> Result<Mac> {
    let octets: Vec<&str> = raw.trim().split([':', '-']).collect();
    anyhow::ensure!(octets.len() == 6, "`{raw}` is not a MAC address");
    let mut bytes = [0u8; 6];
    for (slot, octet) in bytes.iter_mut().zip(octets) {
        anyhow::ensure!(octet.len() == 2, "`{raw}` is not a MAC address");
        *slot = u8::from_str_radix(octet, 16)
            .with_context(|| format!("`{raw}` is not a MAC address"))?;
    }
    anyhow::ensure!(
        bytes != [0; 6] && bytes != [0xFF; 6],
        "`{raw}` cannot be woken"
    );
    Ok(bytes)
}

#[must_use]
pub fn format_mac(mac: &Mac) -> String {
    mac.iter()
        .map(|o| format!("{o:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ethernet {
    pub iface: String,
    pub mac: String,
}

/// Physical, wired interfaces: virtual links and Wi-Fi cannot take a magic
/// packet while the machine sleeps.
#[must_use]
pub fn wired_interfaces(sys_class_net: &Path) -> Vec<Ethernet> {
    let Ok(entries) = std::fs::read_dir(sys_class_net) else {
        return Vec::new();
    };
    let read = |dir: &Path, f: &str| {
        std::fs::read_to_string(dir.join(f))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()
    };
    let mut out: Vec<Ethernet> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|dir| {
            read(dir, "type") == "1"
                && dir.join("device").exists()
                && !dir.join("wireless").exists()
        })
        .filter_map(|dir| {
            let mac = parse_mac(&read(&dir, "address")).ok()?;
            Some(Ethernet {
                iface: dir.file_name()?.to_str()?.to_owned(),
                mac: format_mac(&mac),
            })
        })
        .collect();
    out.sort_by(|a, b| a.iface.cmp(&b.iface));
    out
}

/// A `.link` file replaces the default one for the interfaces it matches, so it
/// repeats systemd's default naming and MAC policies. The MAC list is the only
/// thing that varies.
pub fn link_file(macs: &[Mac]) -> String {
    let macs: Vec<String> = macs.iter().map(format_mac).collect();
    format!(
        "# Managed by orca — do not edit.\n\
         [Match]\n\
         MACAddress={}\n\n\
         [Link]\n\
         NamePolicy=keep kernel database onboard slot path\n\
         AlternativeNamesPolicy=database onboard slot path\n\
         MACAddressPolicy=persistent\n\
         WakeOnLan=magic\n",
        macs.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    enum Link {
        Wired,
        Wireless,
        Virtual,
    }

    fn nic(root: &Path, name: &str, kind: &str, mac: &str, link: &Link) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
        std::fs::write(dir.join("address"), format!("{mac}\n")).unwrap();
        if matches!(link, Link::Wired | Link::Wireless) {
            std::fs::create_dir(dir.join("device")).unwrap();
        }
        if matches!(link, Link::Wireless) {
            std::fs::create_dir(dir.join("wireless")).unwrap();
        }
    }

    #[test]
    fn only_physical_wired_interfaces_can_wake() {
        let root = tempfile::tempdir().unwrap();
        nic(
            root.path(),
            "enp5s0",
            "1",
            "AA:BB:CC:DD:EE:01",
            &Link::Wired,
        );
        nic(
            root.path(),
            "wlp4s0",
            "1",
            "aa:bb:cc:dd:ee:02",
            &Link::Wireless,
        );
        nic(
            root.path(),
            "docker0",
            "1",
            "aa:bb:cc:dd:ee:03",
            &Link::Virtual,
        );
        nic(
            root.path(),
            "lo",
            "772",
            "00:00:00:00:00:00",
            &Link::Virtual,
        );
        assert_eq!(
            wired_interfaces(root.path()),
            [Ethernet {
                iface: "enp5s0".into(),
                mac: "aa:bb:cc:dd:ee:01".into()
            }]
        );
    }

    #[test]
    fn unwakeable_and_malformed_macs_are_refused() {
        for bad in [
            "",
            "aa:bb",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "zz:bb:cc:dd:ee:ff",
            "aaa:bb:cc:dd:ee:f",
            "aa:bb:cc:dd:ee:ff\nWakeOnLan=phy",
        ] {
            assert!(parse_mac(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            format_mac(&parse_mac("AA-bb-cc-dd-ee-01").unwrap()),
            "aa:bb:cc:dd:ee:01"
        );
    }

    #[test]
    fn the_link_file_varies_only_in_its_mac_list() {
        let a = parse_mac("aa:bb:cc:dd:ee:01").unwrap();
        let b = parse_mac("aa:bb:cc:dd:ee:02").unwrap();
        let link = link_file(&[a, b]);
        assert!(link.contains("\nMACAddress=aa:bb:cc:dd:ee:01 aa:bb:cc:dd:ee:02\n"));
        assert!(link.contains("\nWakeOnLan=magic\n"));
        assert!(link.contains("\nNamePolicy="));
        assert_eq!(link.lines().filter(|l| l.contains("aa:bb")).count(), 1);
    }
}
