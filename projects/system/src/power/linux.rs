use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures::StreamExt;
use futures::stream::BoxStream;

use super::control::PowerAction;
use super::provider::{
    ArmReport, Ethernet, InhibitMode, Inhibitor, NicWol, PowerEvent, PowerProvider, ShutdownView,
};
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
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn inhibit(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> zbus::Result<zbus::zvariant::OwnedFd>;
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
    #[zbus(signal)]
    fn prepare_for_shutdown(&self, start: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn preparing_for_shutdown(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn preparing_for_sleep(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn scheduled_shutdown(&self) -> zbus::Result<(String, u64)>;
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

/// A polkit refusal names the rule the host is missing; anything else is
/// logind's own error.
fn logind_refusal(e: zbus::Error, action: PowerAction) -> anyhow::Error {
    if let zbus::Error::MethodError(name, _, _) = &e
        && super::control::polkit_denied(name.as_str())
    {
        return super::control::polkit_refusal(action).into();
    }
    anyhow::Error::new(e).context(format!("logind refused to {}", action.as_str()))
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
            .map_err(|e| logind_refusal(e, PowerAction::Sleep))
    }

    async fn power_off(&self) -> Result<()> {
        logind()
            .await?
            .power_off(false)
            .await
            .map_err(|e| logind_refusal(e, PowerAction::Shutdown))
    }

    async fn reboot(&self) -> Result<()> {
        logind()
            .await?
            .reboot(false)
            .await
            .map_err(|e| logind_refusal(e, PowerAction::Reboot))
    }

    async fn inhibit(&self, why: &str, mode: InhibitMode) -> Result<Inhibitor> {
        let (what, mode) = match mode {
            InhibitMode::Block => ("sleep", "block"),
            InhibitMode::Delay => ("shutdown:sleep", "delay"),
        };
        let fd = logind()
            .await?
            .inhibit(what, "orca", why, mode)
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

    async fn power_events(&self) -> Result<BoxStream<'static, PowerEvent>> {
        let manager = logind().await?;
        let sleep = manager
            .receive_prepare_for_sleep()
            .await?
            .filter_map(|s| async move { s.args().ok().map(|a| PowerEvent::Sleep(a.start)) });
        let shutdown = manager
            .receive_prepare_for_shutdown()
            .await?
            .filter_map(|s| async move { s.args().ok().map(|a| PowerEvent::Shutdown(a.start)) });
        Ok(futures::stream::select(sleep, shutdown).boxed())
    }

    async fn shutdown_view(&self) -> Result<ShutdownView> {
        let manager = logind().await?;
        let (_, usec) = manager.scheduled_shutdown().await?;
        let blockers = manager
            .list_inhibitors()
            .await?
            .into_iter()
            .filter(|(what, _, _, mode, _, _)| {
                mode == "block" && what.split(':').any(|w| w == "shutdown" || w == "sleep")
            })
            .map(|(_, who, why, _, _, _)| (who, why))
            .collect();
        Ok(ShutdownView {
            preparing_for_shutdown: manager.preparing_for_shutdown().await?,
            preparing_for_sleep: manager.preparing_for_sleep().await?,
            scheduled_at: (usec > 0).then_some((usec / 1_000_000) as i64),
            blockers,
        })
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
