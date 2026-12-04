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

pub use wol::Ethernet;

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
}
