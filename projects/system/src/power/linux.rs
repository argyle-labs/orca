use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures::StreamExt;
use futures::stream::BoxStream;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::provider::{
    ArmReport, Ethernet, InhibitMode, Inhibitor, NicWol, NmConnection, PowerProvider,
    networkmanager_persists, persist_wake_on_lan,
};
use wol::ethtool;

const NM_WIRED: &str = "802-3-ethernet";
const NM_WAKE_ON_LAN: &str = "wake-on-lan";
const HELPER_TIMEOUT: Duration = Duration::from_secs(10);
/// `NM_SETTINGS_UPDATE2_FLAG_TO_DISK`.
const NM_UPDATE2_TO_DISK: u32 = 0x1;

type NmSettings = HashMap<String, HashMap<String, OwnedValue>>;

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login1Manager {
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    fn inhibit(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> zbus::Result<zbus::zvariant::OwnedFd>;
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn idle_hint(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn idle_since_hint(&self) -> zbus::Result<u64>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NetworkManager {
    fn get_device_by_ip_iface(&self, iface: &str) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device",
    default_service = "org.freedesktop.NetworkManager"
)]
trait NmDevice {
    #[zbus(property)]
    fn managed(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn active_connection(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Connection.Active",
    default_service = "org.freedesktop.NetworkManager"
)]
trait NmActiveConnection {
    #[zbus(property)]
    fn connection(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings.Connection",
    default_service = "org.freedesktop.NetworkManager"
)]
trait NmSettingsConnection {
    fn get_settings(&self) -> zbus::Result<NmSettings>;
    fn update2(
        &self,
        settings: NmSettings,
        flags: u32,
        args: HashMap<String, OwnedValue>,
    ) -> zbus::Result<HashMap<String, OwnedValue>>;
}

pub struct LinuxPower;

async fn logind() -> Result<Login1ManagerProxy<'static>> {
    let bus = zbus::Connection::system()
        .await
        .context("connect to the system bus")?;
    Ok(Login1ManagerProxy::new(&bus).await?)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await?
}

fn nic_wol(e: &Ethernet, modes: ethtool::WolModes) -> NicWol {
    NicWol {
        iface: e.iface.clone(),
        mac: e.mac.clone(),
        enabled: ethtool::letters(modes.enabled),
        supported: ethtool::letters(modes.supported),
        magic_only: modes.enabled == ethtool::WAKE_MAGIC,
    }
}

/// `None` when NetworkManager is absent, does not manage the link, or has no
/// connection active on it.
async fn nm_connection(iface: &str) -> Result<Option<NmSettingsConnectionProxy<'static>>> {
    let bus = zbus::Connection::system().await?;
    let Ok(nm) = NetworkManagerProxy::new(&bus).await else {
        return Ok(None);
    };
    let Ok(device_path) = nm.get_device_by_ip_iface(iface).await else {
        return Ok(None);
    };
    let device = NmDeviceProxy::builder(&bus)
        .path(device_path)?
        .build()
        .await?;
    let active_path = device.active_connection().await?;
    if !networkmanager_persists(device.managed().await?, active_path.as_str()) {
        return Ok(None);
    }
    let active = NmActiveConnectionProxy::builder(&bus)
        .path(active_path)?
        .build()
        .await?;
    let settings = NmSettingsConnectionProxy::builder(&bus)
        .path(active.connection().await?)?
        .build()
        .await?;
    Ok(Some(settings))
}

#[async_trait::async_trait]
impl NmConnection for NmSettingsConnectionProxy<'static> {
    async fn wake_on_lan(&self) -> Result<Option<u32>> {
        let settings = self.get_settings().await?;
        Ok(settings
            .get(NM_WIRED)
            .and_then(|w| w.get(NM_WAKE_ON_LAN))
            .and_then(|v| u32::try_from(v).ok()))
    }

    /// Update2 writes back the settings NetworkManager just returned with the
    /// one key changed. Secrets are not part of GetSettings and are not sent,
    /// so NetworkManager keeps the stored ones.
    async fn set_wake_on_lan(&self, mode: u32) -> Result<()> {
        let mut settings = self.get_settings().await?;
        settings
            .entry(NM_WIRED.to_string())
            .or_default()
            .insert(NM_WAKE_ON_LAN.to_string(), OwnedValue::from(mode));
        self.update2(settings, NM_UPDATE2_TO_DISK, HashMap::new())
            .await
            .context("NetworkManager refused the wake-on-lan update")?;
        Ok(())
    }
}

/// The daemon holds no capability; `orca-wol` holds CAP_NET_ADMIN as a file
/// capability and does nothing but set magic-packet wake on a listed NIC.
async fn arm_through_helper(iface: &str) -> Result<()> {
    let helper = Path::new(super::grants::WOL_HELPER_PATH);
    utils::privileged::check_trusted(helper).map_err(|e| {
        anyhow::anyhow!("{e}; run `sudo orca identity privilege repair` on this workstation")
    })?;
    plugin_toolkit::process::Command::host(super::grants::WOL_HELPER_PATH)?
        .args(["arm", iface])
        .run_checked_within(HELPER_TIMEOUT)
        .await?;
    Ok(())
}

/// `orca-wol persist` runs as root through sudo and renders the root-owned
/// `.link` file; the daemon only supplies the MACs.
async fn persist_with_systemd_link(nics: &[Ethernet]) -> Result<()> {
    let macs: Vec<&str> = nics
        .iter()
        .take(wol::MAX_MACS)
        .map(|e| e.mac.as_str())
        .collect();
    let out = utils::privileged::run(utils::privileged::PrivilegedCall::new(
        [super::grants::WOL_HELPER_PATH, "persist"],
        macs.join("\n"),
        HELPER_TIMEOUT,
    ))
    .await?;
    anyhow::ensure!(
        out.success,
        "orca-wol persist failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

#[async_trait::async_trait]
impl PowerProvider for LinuxPower {
    async fn wol(&self) -> Result<Vec<NicWol>> {
        blocking(|| {
            wol::wired_interfaces(Path::new(wol::SYS_CLASS_NET))
                .iter()
                .map(|e| Ok(nic_wol(e, ethtool::read_wol(&e.iface)?)))
                .collect()
        })
        .await
    }

    async fn arm_wol(&self, iface: Option<&str>) -> Result<Vec<ArmReport>> {
        let mut targets = wol::wired_interfaces(Path::new(wol::SYS_CLASS_NET));
        if let Some(only) = iface {
            targets.retain(|e| e.iface == only);
            anyhow::ensure!(
                !targets.is_empty(),
                "{only} is not a wired interface on this system"
            );
        }
        anyhow::ensure!(
            !targets.is_empty(),
            "this system has no wired interface to arm"
        );
        let mut out = Vec::new();
        for e in &targets {
            let mut report = ArmReport {
                iface: e.iface.clone(),
                mac: e.mac.clone(),
                ..ArmReport::default()
            };
            if let Err(err) = arm_through_helper(&e.iface).await {
                report.live_error = Some(format!("{err:#}"));
            }
            let persisted = match nm_connection(&e.iface).await {
                Ok(Some(nm)) => {
                    persist_wake_on_lan(Some(&nm as &dyn NmConnection), || Ok(())).await
                }
                Ok(None) => persist_with_systemd_link(&targets)
                    .await
                    .map(|()| "systemd-link"),
                Err(err) => Err(err),
            };
            match persisted {
                Ok(by) => report.persisted_by = Some(by.to_string()),
                Err(err) => report.persist_error = Some(format!("{err:#}")),
            }
            let name = e.iface.clone();
            report.enabled = blocking(move || ethtool::read_wol(&name))
                .await
                .map(|m| ethtool::letters(m.enabled))
                .unwrap_or_else(|err| format!("unknown ({err:#})"));
            out.push(report);
        }
        Ok(out)
    }

    async fn suspend(&self) -> Result<()> {
        logind()
            .await?
            .suspend(false)
            .await
            .context("logind refused to suspend")
    }

    async fn inhibit(&self, why: &str, mode: InhibitMode) -> Result<Inhibitor> {
        let mode = match mode {
            InhibitMode::Block => "block",
            InhibitMode::Delay => "delay",
        };
        let fd = logind()
            .await?
            .inhibit("sleep", "orca", why, mode)
            .await
            .with_context(|| format!("logind refused a {mode} sleep inhibitor"))?;
        Ok(Inhibitor::new(std::os::fd::OwnedFd::from(fd)))
    }

    async fn idle_since(&self) -> Result<Option<SystemTime>> {
        let manager = logind().await?;
        if !manager.idle_hint().await? {
            return Ok(None);
        }
        let usec = manager.idle_since_hint().await?;
        Ok(Some(UNIX_EPOCH + Duration::from_micros(usec)))
    }

    async fn sleep_events(&self) -> Result<BoxStream<'static, bool>> {
        let signals = logind().await?.receive_prepare_for_sleep().await?;
        Ok(signals
            .filter_map(|s| async move { s.args().ok().map(|a| a.start) })
            .boxed())
    }
}
