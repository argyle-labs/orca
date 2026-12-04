use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::Result;
use futures::stream::BoxStream;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NicWol {
    pub iface: String,
    pub mac: String,
    /// ethtool letters: `g` magic packet, `d` disabled.
    pub enabled: String,
    pub supported: String,
    /// Only magic packets wake it; stray traffic cannot.
    pub magic_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArmReport {
    pub iface: String,
    pub mac: String,
    /// The mode now in effect, read back from the kernel.
    pub enabled: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_error: Option<String>,
    /// `networkmanager` or `systemd-link`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persisted_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persist_error: Option<String>,
}

/// Held for as long as orca must keep the machine awake; dropping it releases
/// the OS inhibitor.
pub struct Inhibitor(#[allow(dead_code)] Box<dyn Send + Sync>);

impl Inhibitor {
    pub fn new(token: impl Send + Sync + 'static) -> Self {
        Self(Box::new(token))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InhibitMode {
    /// Sleep waits until this is released.
    Block,
    /// Sleep waits a few seconds for this, so orca can announce it is going.
    Delay,
}

/// The `host.power` seam: one provider per OS.
#[async_trait::async_trait]
pub trait PowerProvider: Send + Sync {
    async fn wol(&self) -> Result<Vec<NicWol>>;
    async fn arm_wol(&self, iface: Option<&str>) -> Result<Vec<ArmReport>>;
    async fn suspend(&self) -> Result<()>;
    async fn inhibit(&self, why: &str, mode: InhibitMode) -> Result<Inhibitor>;
    /// When the person at the machine last used it; `None` while they are.
    async fn idle_since(&self) -> Result<Option<SystemTime>>;
    /// `true` just before the machine suspends, `false` once it resumes.
    async fn sleep_events(&self) -> Result<BoxStream<'static, bool>>;
}

pub fn provider() -> Option<Arc<dyn PowerProvider>> {
    #[cfg(target_os = "linux")]
    {
        Some(Arc::new(super::linux::LinuxPower))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ethernet {
    pub iface: String,
    pub mac: String,
}

/// Physical, wired interfaces: virtual links and Wi-Fi cannot take a magic
/// packet while the machine sleeps.
pub fn ethernet_interfaces(sys_class_net: &Path) -> Vec<Ethernet> {
    let Ok(entries) = std::fs::read_dir(sys_class_net) else {
        return Vec::new();
    };
    let read = |dir: &Path, f: &str| {
        std::fs::read_to_string(dir.join(f))
            .map(|s| s.trim().to_string())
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
            Some(Ethernet {
                iface: dir.file_name()?.to_str()?.to_string(),
                mac: read(&dir, "address").to_ascii_lowercase(),
            })
        })
        .filter(|e| super::magic_packet::parse_mac(&e.mac).is_ok())
        .collect();
    out.sort_by(|a, b| a.iface.cmp(&b.iface));
    out
}

/// A `.link` file replaces the default one for the interface it matches, so it
/// repeats systemd's default naming and MAC policies alongside the wake mode.
pub fn systemd_link_file(e: &Ethernet) -> String {
    format!(
        "[Match]\nMACAddress={}\n\n[Link]\nNamePolicy=keep kernel database onboard slot path\nAlternativeNamesPolicy=database onboard slot path\nMACAddressPolicy=persistent\nWakeOnLan=magic\n",
        e.mac
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nic(root: &Path, name: &str, kind: &str, mac: &str, physical: bool, wireless: bool) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
        std::fs::write(dir.join("address"), format!("{mac}\n")).unwrap();
        if physical {
            std::fs::create_dir(dir.join("device")).unwrap();
        }
        if wireless {
            std::fs::create_dir(dir.join("wireless")).unwrap();
        }
    }

    #[test]
    fn only_physical_wired_interfaces_can_wake() {
        let root = tempfile::tempdir().unwrap();
        nic(root.path(), "enp5s0", "1", "AA:BB:CC:DD:EE:01", true, false);
        nic(root.path(), "wlp4s0", "1", "aa:bb:cc:dd:ee:02", true, true);
        nic(
            root.path(),
            "docker0",
            "1",
            "aa:bb:cc:dd:ee:03",
            false,
            false,
        );
        nic(root.path(), "lo", "772", "00:00:00:00:00:00", false, false);
        assert_eq!(
            ethernet_interfaces(root.path()),
            [Ethernet {
                iface: "enp5s0".into(),
                mac: "aa:bb:cc:dd:ee:01".into()
            }]
        );
    }

    #[test]
    fn the_link_file_keeps_default_naming_and_sets_magic() {
        let link = systemd_link_file(&Ethernet {
            iface: "enp5s0".into(),
            mac: "aa:bb:cc:dd:ee:01".into(),
        });
        assert!(link.contains("MACAddress=aa:bb:cc:dd:ee:01"));
        assert!(link.contains("NamePolicy="));
        assert!(link.contains("WakeOnLan=magic"));
    }
}
