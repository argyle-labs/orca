//! `system.power.inspect`: why a host will or will not sleep, read-only.
//!
//! Reads the kernel's sleep states and wake sources from sysfs/procfs, each
//! wired NIC's Wake-on mode, logind's inhibitors and idle settings, and the
//! recent suspend/resume kernel messages. Each part that cannot be read is
//! named in `errors` and the rest still returns.

use std::path::Path;
use std::time::Duration;

use derive::orca_tool;
use plugin_toolkit::process::Command;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::journal_tools::{self, JournalEntry, JournalReadArgs};

const RECENT_SLEEP_EVENTS: usize = 20;
const SLEEP_EVENT_PATTERN: &str = "PM: suspend (entry|exit)";
const WAKEUP_BUSES: [&str; 2] = ["usb", "pci"];
const ARPHRD_ETHER: &str = "1";
const IFNAMSIZ_MAX: usize = 15;
const ETHTOOL_BUDGET: Duration = Duration::from_secs(3);
const LOGIND_BUDGET: Duration = Duration::from_secs(3);

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MemSleep {
    /// The bracketed mode `mem` suspends into, e.g. `s2idle` or `deep`.
    pub current: Option<String>,
    pub options: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AcpiWakeup {
    pub device: String,
    pub s_state: String,
    pub enabled: bool,
    pub sysfs: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceWakeup {
    pub bus: String,
    pub device: String,
    pub driver: Option<String>,
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NicWake {
    pub iface: String,
    /// ethtool Wake-on letters in effect: `g` magic packet, `d` disabled.
    pub wake_on: Option<String>,
    pub supports_wake_on: Option<String>,
    /// The NIC's own `power/wakeup` flag.
    pub device_wakeup: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LogindInhibitor {
    pub what: String,
    pub who: String,
    pub why: String,
    /// `block` or `delay`.
    pub mode: String,
    pub uid: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LogindState {
    pub inhibitors: Vec<LogindInhibitor>,
    pub block_inhibited: String,
    pub delay_inhibited: String,
    pub idle_hint: bool,
    /// Microseconds since the Unix epoch; 0 when never idle.
    pub idle_since_hint_usec: u64,
    pub idle_action: String,
    pub idle_action_usec: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PowerInspectOutput {
    pub mem_sleep: Option<MemSleep>,
    /// `/sys/power/state`: the sleep states the kernel offers.
    pub sleep_states: Vec<String>,
    pub acpi_wakeup: Vec<AcpiWakeup>,
    pub device_wakeup: Vec<DeviceWakeup>,
    pub nics: Vec<NicWake>,
    pub logind: Option<LogindState>,
    /// Newest last.
    pub sleep_events: Vec<JournalEntry>,
    pub errors: Vec<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerInspectArgs {}

pub fn parse_mem_sleep(text: &str) -> MemSleep {
    let mut out = MemSleep::default();
    for word in text.split_whitespace() {
        let bare = word.trim_start_matches('[').trim_end_matches(']');
        if bare.len() != word.len() {
            out.current = Some(bare.to_string());
        }
        out.options.push(bare.to_string());
    }
    out
}

pub fn parse_acpi_wakeup(text: &str) -> Vec<AcpiWakeup> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let device = cols.next()?.to_string();
            let s_state = cols.next()?.to_string();
            let status = cols.next()?.trim_start_matches('*');
            Some(AcpiWakeup {
                device,
                s_state,
                enabled: status == "enabled",
                sysfs: cols.next().map(str::to_string),
            })
        })
        .collect()
}

pub fn parse_ethtool(text: &str) -> (Option<String>, Option<String>) {
    let mut wake_on = None;
    let mut supports = None;
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("Supports Wake-on:") {
            supports = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("Wake-on:") {
            wake_on = Some(v.trim().to_string());
        }
    }
    (wake_on, supports)
}

fn read_trimmed(path: &Path) -> std::io::Result<String> {
    Ok(std::fs::read_to_string(path)?.trim().to_string())
}

fn wakeup_flag(dev: &Path) -> Option<bool> {
    read_trimmed(&dev.join("power/wakeup"))
        .ok()
        .map(|s| s == "enabled")
}

fn link_name(path: &Path) -> Option<String> {
    std::fs::read_link(path)
        .ok()?
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

fn sorted_entries(dir: &Path) -> std::io::Result<Vec<std::fs::DirEntry>> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}

pub fn device_wakeups(root: &Path) -> Vec<DeviceWakeup> {
    WAKEUP_BUSES
        .iter()
        .flat_map(|bus| {
            let dir = root.join("sys/bus").join(bus).join("devices");
            sorted_entries(&dir)
                .unwrap_or_default()
                .into_iter()
                .filter_map(move |entry| {
                    let dev = entry.path();
                    Some(DeviceWakeup {
                        bus: bus.to_string(),
                        device: entry.file_name().to_string_lossy().into_owned(),
                        enabled: wakeup_flag(&dev)?,
                        driver: link_name(&dev.join("driver")),
                    })
                })
        })
        .collect()
}

pub fn wired_interfaces(root: &Path) -> Vec<(String, Option<bool>)> {
    sorted_entries(&root.join("sys/class/net"))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            let link = entry.path();
            let wired = link.join("device").exists()
                && !link.join("wireless").exists()
                && read_trimmed(&link.join("type")).is_ok_and(|t| t == ARPHRD_ETHER);
            wired.then(|| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, wakeup_flag(&link.join("device")))
            })
        })
        .collect()
}

pub fn read_sysfs(root: &Path, out: &mut PowerInspectOutput) {
    match read_trimmed(&root.join("sys/power/mem_sleep")) {
        Ok(text) => out.mem_sleep = Some(parse_mem_sleep(&text)),
        Err(e) => out.errors.push(format!("/sys/power/mem_sleep: {e}")),
    }
    match read_trimmed(&root.join("sys/power/state")) {
        Ok(text) => out.sleep_states = text.split_whitespace().map(str::to_string).collect(),
        Err(e) => out.errors.push(format!("/sys/power/state: {e}")),
    }
    match std::fs::read_to_string(root.join("proc/acpi/wakeup")) {
        Ok(text) => out.acpi_wakeup = parse_acpi_wakeup(&text),
        Err(e) => out.errors.push(format!("/proc/acpi/wakeup: {e}")),
    }
    out.device_wakeup = device_wakeups(root);
}

pub fn valid_iface(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= IFNAMSIZ_MAX
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.@-".contains(c))
}

async fn nic_wake(iface: String, device_wakeup: Option<bool>) -> NicWake {
    let mut nic = NicWake {
        iface,
        device_wakeup,
        ..Default::default()
    };
    if !valid_iface(&nic.iface) {
        nic.error = Some("interface name is not safe to pass to ethtool".to_string());
        return nic;
    }
    match Command::new("ethtool")
        .arg(&nic.iface)
        .run_checked_within(ETHTOOL_BUDGET)
        .await
    {
        Ok(stdout) => {
            (nic.wake_on, nic.supports_wake_on) = parse_ethtool(&String::from_utf8_lossy(&stdout))
        }
        Err(e) => nic.error = Some(e.to_string()),
    }
    nic
}

#[cfg(target_os = "linux")]
mod logind {
    use super::LogindState;
    use anyhow::Context;

    use std::collections::HashMap;
    use zbus::zvariant::OwnedValue;

    type InhibitorRow = (String, String, String, String, u32, u32);

    const MANAGER: &str = "org.freedesktop.login1.Manager";

    #[zbus::proxy(
        interface = "org.freedesktop.login1.Manager",
        default_service = "org.freedesktop.login1",
        default_path = "/org/freedesktop/login1"
    )]
    trait Login1Manager {
        fn list_inhibitors(&self) -> zbus::Result<Vec<InhibitorRow>>;
    }

    fn prop<T>(props: &HashMap<String, OwnedValue>, name: &str) -> anyhow::Result<T>
    where
        T: TryFrom<OwnedValue>,
        T::Error: std::error::Error + Send + Sync + 'static,
    {
        let value = props
            .get(name)
            .with_context(|| format!("logind has no {name}"))?
            .try_clone()?;
        Ok(T::try_from(value)?)
    }

    pub async fn read() -> anyhow::Result<LogindState> {
        let bus = zbus::Connection::system()
            .await
            .context("connect to the system bus")?;
        let manager = Login1ManagerProxy::new(&bus).await?;
        let props = zbus::fdo::PropertiesProxy::builder(&bus)
            .destination("org.freedesktop.login1")?
            .path("/org/freedesktop/login1")?
            .build()
            .await?
            .get_all(zbus::names::InterfaceName::try_from(MANAGER)?)
            .await?;
        Ok(LogindState {
            inhibitors: manager
                .list_inhibitors()
                .await?
                .into_iter()
                .map(super::inhibitor)
                .collect(),
            block_inhibited: prop(&props, "BlockInhibited")?,
            delay_inhibited: prop(&props, "DelayInhibited")?,
            idle_hint: prop(&props, "IdleHint")?,
            idle_since_hint_usec: prop(&props, "IdleSinceHint")?,
            idle_action: prop(&props, "IdleAction")?,
            idle_action_usec: prop(&props, "IdleActionUSec")?,
        })
    }
}

#[cfg(not(target_os = "linux"))]
mod logind {
    pub async fn read() -> anyhow::Result<super::LogindState> {
        anyhow::bail!("logind exists only on Linux")
    }
}

pub fn inhibitor(
    (what, who, why, mode, uid, _pid): (String, String, String, String, u32, u32),
) -> LogindInhibitor {
    LogindInhibitor {
        what,
        who,
        why: utils::scrub::redact_text(&why),
        mode,
        uid,
    }
}

async fn inspect(root: &Path) -> PowerInspectOutput {
    let mut out = PowerInspectOutput::default();
    read_sysfs(root, &mut out);
    out.nics = futures::future::join_all(
        wired_interfaces(root)
            .into_iter()
            .map(|(iface, device_wakeup)| nic_wake(iface, device_wakeup)),
    )
    .await;
    match tokio::time::timeout(LOGIND_BUDGET, logind::read()).await {
        Ok(Ok(state)) => out.logind = Some(state),
        Ok(Err(e)) => out.errors.push(format!("logind: {e:#}")),
        Err(_) => out
            .errors
            .push(format!("logind: no answer within {LOGIND_BUDGET:?}")),
    }
    let events = JournalReadArgs {
        grep: Some(SLEEP_EVENT_PATTERN.to_string()),
        kernel: true,
        lines: Some(RECENT_SLEEP_EVENTS),
        ..Default::default()
    };
    match journal_tools::read(&events).await {
        Ok(read) => out.sleep_events = read.entries,
        Err(e) => out.errors.push(format!("journal: {e:#}")),
    }
    out
}

/// Why this host (or a peer via `--peer`) will or will not sleep: kernel sleep
/// modes, ACPI and per-device wake sources, wired NIC Wake-on, logind
/// inhibitors and idle settings, and recent suspend/resume events.
#[orca_tool(domain = "system.power", verb = "inspect", role = "read")]
async fn system_power_inspect(
    _args: PowerInspectArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<PowerInspectOutput> {
    Ok(inspect(Path::new("/")).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[cfg(unix)]
    fn link(root: &Path, rel: &str, target: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
    }

    #[test]
    fn power_inspect_requires_the_read_role() {
        assert_eq!(
            dispatch::required_role("system.power.inspect"),
            Some("read")
        );
    }

    #[test]
    fn mem_sleep_names_the_bracketed_mode() {
        let parsed = parse_mem_sleep("s2idle [deep]\n");
        assert_eq!(parsed.current.as_deref(), Some("deep"));
        assert_eq!(parsed.options, ["s2idle", "deep"]);
        assert_eq!(
            parse_mem_sleep("[s2idle]").current.as_deref(),
            Some("s2idle")
        );
    }

    #[test]
    fn acpi_wakeup_table_parses() {
        let text = "Device\tS-state\t  Status   Sysfs node\n\
                    GP12\t  S4\t*enabled   pci:0000:00:07.1\n\
                    XHC0\t  S4\t*disabled  pci:0000:05:00.3\n\
                    PWRB\t  S5\t*enabled\n";
        let rows = parse_acpi_wakeup(text);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].device, "GP12");
        assert!(rows[0].enabled);
        assert_eq!(rows[0].sysfs.as_deref(), Some("pci:0000:00:07.1"));
        assert!(!rows[1].enabled);
        assert_eq!(rows[2].s_state, "S5");
        assert!(rows[2].sysfs.is_none());
    }

    #[test]
    fn ethtool_wake_on_lines_parse() {
        let text =
            "Settings for enp5s0:\n\tSupports Wake-on: pumbg\n\tWake-on: g\n\tLink detected: yes\n";
        assert_eq!(
            parse_ethtool(text),
            (Some("g".into()), Some("pumbg".into()))
        );
        assert_eq!(parse_ethtool("Settings for lo:\n"), (None, None));
    }

    #[test]
    fn inhibitor_rows_map_by_position() {
        let row = inhibitor((
            "sleep".into(),
            "Steam".into(),
            "Game running".into(),
            "block".into(),
            1000,
            4242,
        ));
        assert_eq!(row.who, "Steam");
        assert_eq!(row.mode, "block");
        assert_eq!(row.uid, 1000);
    }

    #[test]
    fn inhibitor_reasons_are_redacted() {
        let row = inhibitor((
            "sleep".into(),
            "x".into(),
            "token=abc123secret".into(),
            "block".into(),
            0,
            1,
        ));
        assert!(!row.why.contains("abc123secret"), "{}", row.why);
    }

    #[test]
    fn interface_names_are_checked_before_ethtool() {
        for ok in ["enp5s0", "eth0.100", "br-lan", "veth@if3", "a_b"] {
            assert!(valid_iface(ok), "{ok}");
        }
        for bad in [
            "",
            "-s",
            "--change",
            "eth0 wol g",
            "eth0;x",
            "averyveryverylong0",
            "ëth0",
        ] {
            assert!(!valid_iface(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn an_unsafe_interface_name_is_reported_not_run() {
        let nic = nic_wake("-s".into(), Some(true)).await;
        assert!(nic.error.is_some());
        assert!(nic.wake_on.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn sysfs_reads_from_a_fake_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "sys/power/mem_sleep", "[s2idle] deep\n");
        write(root, "sys/power/state", "freeze mem disk\n");
        write(
            root,
            "proc/acpi/wakeup",
            "Device\tS-state\tStatus\tSysfs node\nXHC0\tS4\t*enabled\tpci:0000:05:00.3\n",
        );
        write(root, "sys/bus/usb/devices/1-1/power/wakeup", "enabled\n");
        link(
            root,
            "sys/bus/usb/devices/1-1/driver",
            "../../../bus/usb/drivers/usbhid",
        );
        write(root, "sys/bus/usb/devices/usb1/product", "no wakeup file\n");
        write(
            root,
            "sys/bus/pci/devices/0000:05:00.3/power/wakeup",
            "disabled\n",
        );

        let mut out = PowerInspectOutput::default();
        read_sysfs(root, &mut out);

        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(out.mem_sleep.unwrap().current.as_deref(), Some("s2idle"));
        assert_eq!(out.sleep_states, ["freeze", "mem", "disk"]);
        assert_eq!(out.acpi_wakeup.len(), 1);
        assert_eq!(
            out.device_wakeup,
            [
                DeviceWakeup {
                    bus: "usb".into(),
                    device: "1-1".into(),
                    driver: Some("usbhid".into()),
                    enabled: true,
                },
                DeviceWakeup {
                    bus: "pci".into(),
                    device: "0000:05:00.3".into(),
                    driver: None,
                    enabled: false,
                },
            ]
        );
    }

    #[test]
    fn missing_sysfs_files_are_named_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let mut out = PowerInspectOutput::default();
        read_sysfs(dir.path(), &mut out);
        assert_eq!(out.errors.len(), 3);
        assert!(out.device_wakeup.is_empty());
    }

    #[test]
    fn only_wired_ethernet_links_are_inspected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "sys/class/net/enp5s0/type", "1\n");
        write(
            root,
            "sys/class/net/enp5s0/device/power/wakeup",
            "enabled\n",
        );
        write(root, "sys/class/net/wlan0/type", "1\n");
        write(
            root,
            "sys/class/net/wlan0/device/power/wakeup",
            "disabled\n",
        );
        fs::create_dir_all(root.join("sys/class/net/wlan0/wireless")).unwrap();
        write(root, "sys/class/net/lo/type", "772\n");
        write(root, "sys/class/net/br0/type", "1\n");

        assert_eq!(wired_interfaces(root), [("enp5s0".to_string(), Some(true))]);
    }
}
