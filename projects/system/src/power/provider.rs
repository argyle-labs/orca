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

/// NetworkManager's magic-packet wake-on-LAN flag.
pub const NM_WOL_MAGIC: u32 = 0x40;

/// The NetworkManager connection active on a link.
#[async_trait::async_trait]
pub trait NmConnection: Send + Sync {
    async fn wake_on_lan(&self) -> Result<Option<u32>>;
    /// Changes `802-3-ethernet.wake-on-lan` and nothing else.
    async fn set_wake_on_lan(&self, mode: u32) -> Result<()>;
}

/// NetworkManager can only persist wake-on-LAN on a connection, so a link it
/// manages with none active falls back to the `.link` file.
pub fn networkmanager_persists(managed: bool, active_connection_path: &str) -> bool {
    managed && active_connection_path != "/"
}

/// Persist magic-packet wake through NetworkManager when it manages the link,
/// otherwise through the `.link` file. Returns which one was used.
pub async fn persist_wake_on_lan(
    nm: Option<&dyn NmConnection>,
    write_link_file: impl FnOnce() -> Result<()>,
) -> Result<&'static str> {
    let Some(nm) = nm else {
        write_link_file()?;
        return Ok("systemd-link");
    };
    if nm.wake_on_lan().await? != Some(NM_WOL_MAGIC) {
        nm.set_wake_on_lan(NM_WOL_MAGIC).await?;
    }
    Ok("networkmanager")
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

/// A `.link` file replaces the default one for the interfaces it matches, so it
/// repeats systemd's default naming and MAC policies alongside the wake mode.
pub fn systemd_link_file(nics: &[Ethernet]) -> String {
    let macs: Vec<&str> = nics.iter().map(|e| e.mac.as_str()).collect();
    format!(
        "# Managed by orca — do not edit.\n[Match]\nMACAddress={}\n\n[Link]\nNamePolicy=keep kernel database onboard slot path\nAlternativeNamesPolicy=database onboard slot path\nMACAddressPolicy=persistent\nWakeOnLan=magic\n",
        macs.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeNm {
        mode: Mutex<Option<u32>>,
        writes: Mutex<Vec<u32>>,
    }

    #[async_trait::async_trait]
    impl NmConnection for FakeNm {
        async fn wake_on_lan(&self) -> Result<Option<u32>> {
            Ok(*self.mode.lock().unwrap())
        }
        async fn set_wake_on_lan(&self, mode: u32) -> Result<()> {
            self.writes.lock().unwrap().push(mode);
            *self.mode.lock().unwrap() = Some(mode);
            Ok(())
        }
    }

    #[tokio::test]
    async fn networkmanager_gets_only_the_wake_on_lan_change() {
        let nm = FakeNm::default();
        let by = persist_wake_on_lan(Some(&nm), || panic!("no link file under NM"))
            .await
            .unwrap();
        assert_eq!(by, "networkmanager");
        assert_eq!(*nm.writes.lock().unwrap(), [NM_WOL_MAGIC]);
    }

    #[tokio::test]
    async fn an_already_armed_connection_is_left_alone() {
        let nm = FakeNm {
            mode: Mutex::new(Some(NM_WOL_MAGIC)),
            ..FakeNm::default()
        };
        persist_wake_on_lan(Some(&nm), || panic!("no link file under NM"))
            .await
            .unwrap();
        assert!(nm.writes.lock().unwrap().is_empty());
    }

    #[test]
    fn a_managed_link_with_no_active_connection_uses_the_link_file() {
        assert!(networkmanager_persists(
            true,
            "/org/freedesktop/NetworkManager/ActiveConnection/3"
        ));
        assert!(!networkmanager_persists(true, "/"));
        assert!(!networkmanager_persists(
            false,
            "/org/freedesktop/NetworkManager/ActiveConnection/3"
        ));
    }

    #[tokio::test]
    async fn without_networkmanager_the_link_file_is_written() {
        let mut wrote = false;
        let by = persist_wake_on_lan(None, || {
            wrote = true;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(by, "systemd-link");
        assert!(wrote);
    }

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
        let link = systemd_link_file(&[
            Ethernet {
                iface: "enp5s0".into(),
                mac: "aa:bb:cc:dd:ee:01".into(),
            },
            Ethernet {
                iface: "enp6s0".into(),
                mac: "aa:bb:cc:dd:ee:02".into(),
            },
        ]);
        assert!(link.contains("MACAddress=aa:bb:cc:dd:ee:01 aa:bb:cc:dd:ee:02\n"));
        assert!(link.contains("NamePolicy="));
        assert!(link.contains("WakeOnLan=magic"));
    }
}
