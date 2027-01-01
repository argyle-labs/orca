use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures::StreamExt;
use futures::stream::BoxStream;

use super::provider::{
    ArmReport, Ethernet, InhibitMode, Inhibitor, InhibitorDenied, NicWol, PowerProvider,
};
use crate::power_inspect_tools::LogindState;
use wol::ethtool;

const HELPER_TIMEOUT: Duration = Duration::from_secs(10);
const NIC_READ_BUDGET: Duration = Duration::from_secs(12);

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

fn is_access_denied(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(name, ..) => {
            *name == "org.freedesktop.DBus.Error.AccessDenied"
                || *name == "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
        }
        zbus::Error::FDO(e) => matches!(
            **e,
            zbus::fdo::Error::AccessDenied(_)
                | zbus::fdo::Error::InteractiveAuthorizationRequired(_)
        ),
        _ => false,
    }
}

async fn logind() -> Result<Login1ManagerProxy<'static>> {
    let bus = zbus::Connection::system()
        .await
        .context("connect to the system bus")?;
    Ok(Login1ManagerProxy::new(&bus).await?)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await?
}

fn nic_wol(e: &Ethernet, modes: Result<(String, String)>) -> NicWol {
    let mut nic = NicWol {
        iface: e.iface.clone(),
        mac: e.mac.clone(),
        ..NicWol::default()
    };
    match modes {
        Ok((enabled, supported)) => {
            nic.magic_only = enabled == "g";
            nic.enabled = Some(enabled);
            nic.supported = Some(supported);
        }
        Err(err) => nic.read_error = Some(format!("{err:#}")),
    }
    nic
}

async fn read_modes(iface: &str) -> Result<(String, String)> {
    let name = iface.to_owned();
    let direct = blocking(move || ethtool::read_wol(&name))
        .await
        .map(|m| (ethtool::letters(m.enabled), ethtool::letters(m.supported)));
    fall_back_on_eperm(direct, || read_through_helper(iface)).await
}

async fn fall_back_on_eperm<F>(
    direct: Result<(String, String)>,
    helper: impl FnOnce() -> F,
) -> Result<(String, String)>
where
    F: Future<Output = Result<(String, String)>>,
{
    match direct {
        Err(e) if ethtool::is_eperm(&e) => helper()
            .await
            .map_err(|helper| anyhow::anyhow!("{e:#}; through orca-wol: {helper:#}")),
        other => other,
    }
}

async fn read_through_helper(iface: &str) -> Result<(String, String)> {
    super::grants::wol_helper_ready(Path::new(super::grants::WOL_HELPER_PATH))?;
    let stdout = plugin_toolkit::process::Command::host(super::grants::WOL_HELPER_PATH)?
        .args(["read", iface])
        .run_checked_within(HELPER_TIMEOUT)
        .await?;
    parse_helper_read(&String::from_utf8_lossy(&stdout))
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

fn parse_helper_read(stdout: &str) -> Result<(String, String)> {
    let mut words = stdout.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some(enabled), Some(supported), None) => Ok((enabled.to_owned(), supported.to_owned())),
        _ => anyhow::bail!("orca-wol read printed `{}`", stdout.trim()),
    }
}

#[async_trait::async_trait]
impl PowerProvider for LinuxPower {
    async fn wol(&self) -> Result<Vec<NicWol>> {
        let wired = blocking(|| Ok(wol::wired_interfaces(Path::new(wol::SYS_CLASS_NET)))).await?;
        Ok(futures::future::join_all(wired.iter().map(|e| async move {
            let modes = tokio::time::timeout(NIC_READ_BUDGET, read_modes(&e.iface))
                .await
                .unwrap_or_else(|_| anyhow::bail!("no answer within {NIC_READ_BUDGET:?}"));
            nic_wol(e, modes)
        }))
        .await)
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
            match read_modes(&e.iface).await {
                Ok((enabled, _)) => report.enabled = Some(enabled),
                Err(err) => report.read_error = Some(format!("{err:#}")),
            }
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
        let fd = match logind().await?.inhibit("sleep", "orca", why, mode).await {
            Ok(fd) => fd,
            Err(e) if is_access_denied(&e) => {
                return Err(InhibitorDenied(format!(
                    "logind denied a {mode} sleep inhibitor: {e}"
                ))
                .into());
            }
            Err(e) => {
                return Err(e).with_context(|| format!("logind refused a {mode} sleep inhibitor"));
            }
        };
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
        assert!(nic.read_error.unwrap().contains("not permitted"));
    }

    fn eperm() -> anyhow::Error {
        anyhow::Error::from(std::io::Error::from_raw_os_error(libc::EPERM)).context("read")
    }

    fn modes(enabled: &str) -> (String, String) {
        (enabled.to_owned(), "pumbg".to_owned())
    }

    #[tokio::test]
    async fn a_refused_direct_read_falls_back_to_the_helper() {
        let read = fall_back_on_eperm(Err(eperm()), || async { Ok(modes("g")) }).await;
        assert_eq!(read.unwrap().0, "g");
    }

    #[tokio::test]
    async fn only_a_refusal_reaches_the_helper() {
        let direct = fall_back_on_eperm(Ok(modes("d")), || async { panic!("helper ran") }).await;
        assert_eq!(direct.unwrap().0, "d");
        let other = Err(anyhow::Error::from(std::io::Error::from_raw_os_error(
            libc::ENODEV,
        )));
        let failed = fall_back_on_eperm(other, || async { panic!("helper ran") }).await;
        assert!(failed.is_err());
    }

    #[tokio::test]
    async fn both_reasons_are_kept_when_the_helper_fails_too() {
        let err = fall_back_on_eperm(Err(eperm()), || async {
            Err(anyhow::anyhow!("orca-wol is not installed"))
        })
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("not permitted"), "{err}");
        assert!(err.contains("orca-wol is not installed"), "{err}");
    }

    #[test]
    fn a_read_reports_the_modes() {
        let nic = nic_wol(&enp13s0(), Ok(("g".to_owned(), "pg".to_owned())));
        assert_eq!(nic.enabled.as_deref(), Some("g"));
        assert_eq!(nic.supported.as_deref(), Some("pg"));
        assert!(nic.magic_only);
        assert!(nic.read_error.is_none());
    }

    #[test]
    fn read_output_round_trips() {
        assert_eq!(
            parse_helper_read("g pumbg\n").unwrap(),
            ("g".to_owned(), "pumbg".to_owned())
        );
        for bad in ["", "g", "g pumbg extra"] {
            assert!(parse_helper_read(bad).is_err(), "{bad:?}");
        }
    }
}
