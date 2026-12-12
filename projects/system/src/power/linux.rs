use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures::StreamExt;
use futures::stream::BoxStream;

use super::provider::{ArmReport, Ethernet, InhibitMode, Inhibitor, NicWol, PowerProvider};
use crate::power_inspect_tools::LogindState;
use wol::ethtool;

const HELPER_TIMEOUT: Duration = Duration::from_secs(10);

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
    fn list_inhibitors(&self) -> zbus::Result<Vec<(String, String, String, String, u32, u32)>>;
    #[zbus(property)]
    fn block_inhibited(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn delay_inhibited(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn idle_action(&self) -> zbus::Result<String>;
    #[zbus(property, name = "IdleActionUSec")]
    fn idle_action_usec(&self) -> zbus::Result<u64>;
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

fn nic_wol(e: &Ethernet, modes: Result<ethtool::WolModes>) -> NicWol {
    let mut nic = NicWol {
        iface: e.iface.clone(),
        mac: e.mac.clone(),
        ..NicWol::default()
    };
    match modes {
        Ok(modes) => {
            nic.enabled = Some(ethtool::letters(modes.enabled));
            nic.supported = Some(ethtool::letters(modes.supported));
            nic.magic_only = modes.enabled == ethtool::WAKE_MAGIC;
        }
        Err(err) => nic.error = Some(format!("{err:#}")),
    }
    nic
}

/// The daemon holds no capability; `orca-wol` holds CAP_NET_ADMIN as a file
/// capability and does nothing but set magic-packet wake on a listed NIC.
async fn arm_through_helper(iface: &str) -> Result<()> {
    super::grants::wol_helper_ready(Path::new(super::grants::WOL_HELPER_PATH))?;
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
            Ok(wol::wired_interfaces(Path::new(wol::SYS_CLASS_NET))
                .iter()
                .map(|e| nic_wol(e, ethtool::read_wol(&e.iface)))
                .collect())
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
        let persisted = persist_with_systemd_link(&targets).await;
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
            match &persisted {
                Ok(()) => report.persisted_by = Some("systemd-link".to_string()),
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

    async fn logind_state(&self) -> Result<LogindState> {
        let manager = logind().await?;
        Ok(LogindState {
            inhibitors: manager
                .list_inhibitors()
                .await?
                .into_iter()
                .map(crate::power_inspect_tools::inhibitor)
                .collect(),
            block_inhibited: manager.block_inhibited().await?,
            delay_inhibited: manager.delay_inhibited().await?,
            idle_hint: manager.idle_hint().await?,
            idle_since_hint_usec: manager.idle_since_hint().await?,
            idle_action: manager.idle_action().await?,
            idle_action_usec: manager.idle_action_usec().await?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enp13s0() -> Ethernet {
        Ethernet {
            iface: "enp13s0".into(),
            mac: "aa:bb:cc:dd:ee:01".into(),
        }
    }

    #[test]
    fn a_refused_read_reports_the_reason_and_null_modes() {
        let nic = nic_wol(
            &enp13s0(),
            Err(std::io::Error::from_raw_os_error(libc::EPERM).into()),
        );
        assert!(nic.enabled.is_none());
        assert!(nic.supported.is_none());
        assert!(!nic.magic_only);
        assert!(nic.error.unwrap().contains("not permitted"));
    }

    #[test]
    fn a_read_reports_the_modes() {
        let nic = nic_wol(
            &enp13s0(),
            Ok(ethtool::WolModes {
                enabled: ethtool::WAKE_MAGIC,
                supported: ethtool::WAKE_MAGIC | 1,
            }),
        );
        assert_eq!(nic.enabled.as_deref(), Some("g"));
        assert_eq!(nic.supported.as_deref(), Some("pg"));
        assert!(nic.magic_only);
        assert!(nic.error.is_none());
    }
}
