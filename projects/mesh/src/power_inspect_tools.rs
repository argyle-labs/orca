//! `system.power.inspect`: why a host will or will not sleep, read-only.
//!
//! Reads the kernel's sleep states and wake sources from sysfs/procfs, each
//! wired NIC's Wake-on mode, logind's inhibitors and idle settings, and the
//! recent suspend/resume kernel messages. Each part that cannot be read is
//! named in `errors` and the rest still returns.

use std::path::Path;
use std::time::Duration;

use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::power::provider::{NicWol, PowerProvider};
use system::journal_tools::{self, JournalEntry, JournalReadArgs};

const RECENT_SLEEP_EVENTS: usize = 20;
const SLEEP_EVENT_PATTERN: &str = "PM: suspend (entry|exit)";
const WAKEUP_BUSES: [&str; 2] = ["usb", "pci"];
const ARPHRD_ETHER: &str = "1";
const LOGIND_BUDGET: Duration = Duration::from_secs(3);
const WOL_BUDGET: Duration = Duration::from_secs(15);

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MemSleep {
    #[schemars(description = "The bracketed mode `mem` suspends into, e.g. `s2idle` or `deep`.")]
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
    #[schemars(description = "Wake-on letters in effect: `g` magic packet, `d` disabled.")]
    pub wake_on: Option<String>,
    pub supports_wake_on: Option<String>,
    #[schemars(description = "The NIC's own `power/wakeup` flag.")]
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
    #[schemars(description = "`block` or `delay`.")]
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
    #[schemars(description = "Microseconds since the Unix epoch; 0 when never idle.")]
    pub idle_since_hint_usec: u64,
    pub idle_action: String,
    pub idle_action_usec: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PowerInspectOutput {
    pub mem_sleep: Option<MemSleep>,
    #[schemars(description = "`/sys/power/state`: the sleep states the kernel offers.")]
    pub sleep_states: Vec<String>,
    pub acpi_wakeup: Vec<AcpiWakeup>,
    pub device_wakeup: Vec<DeviceWakeup>,
    pub nics: Vec<NicWake>,
    pub logind: Option<LogindState>,
    #[schemars(description = "Newest last.")]
    pub sleep_events: Vec<JournalEntry>,
    pub errors: Vec<String>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone, Copy)]
pub struct PowerInspectArgs {}

#[must_use]
pub fn parse_mem_sleep(text: &str) -> MemSleep {
    let mut out = MemSleep::default();
    for word in text.split_whitespace() {
        let bare = word.trim_start_matches('[').trim_end_matches(']');
        if bare.len() != word.len() {
            out.current = Some(bare.to_owned());
        }
        out.options.push(bare.to_owned());
    }
    out
}

#[must_use]
pub fn parse_acpi_wakeup(text: &str) -> Vec<AcpiWakeup> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let device = cols.next()?.to_owned();
            let s_state = cols.next()?.to_owned();
            let status = cols.next()?.trim_start_matches('*');
            Some(AcpiWakeup {
                device,
                s_state,
                enabled: status == "enabled",
                sysfs: cols.next().map(str::to_owned),
            })
        })
        .collect()
}

fn read_trimmed(path: &Path) -> std::io::Result<String> {
    Ok(std::fs::read_to_string(path)?.trim().to_owned())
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
    entries.sort_by_key(std::fs::DirEntry::file_name);
    Ok(entries)
}

#[must_use]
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

#[must_use]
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
        Ok(text) => out.sleep_states = text.split_whitespace().map(str::to_owned).collect(),
        Err(e) => out.errors.push(format!("/sys/power/state: {e}")),
    }
    match std::fs::read_to_string(root.join("proc/acpi/wakeup")) {
        Ok(text) => out.acpi_wakeup = parse_acpi_wakeup(&text),
        Err(e) => out.errors.push(format!("/proc/acpi/wakeup: {e}")),
    }
    out.device_wakeup = device_wakeups(root);
}

fn nic_wake(iface: String, device_wakeup: Option<bool>, wol: Option<&[NicWol]>) -> NicWake {
    let mut nic = NicWake {
        iface,
        device_wakeup,
        ..Default::default()
    };
    let Some(wol) = wol else {
        nic.error = Some("wake-on modes are read only on Linux".to_owned());
        return nic;
    };
    match wol.iter().find(|w| w.iface == nic.iface) {
        Some(w) => {
            nic.wake_on = w.enabled.clone();
            nic.supports_wake_on = w.supported.clone();
            nic.error = w.read_error.clone();
        }
        None => {
            nic.error =
                Some("no usable MAC address, so its wake-on modes were not read".to_owned());
        }
    }
    nic
}

#[must_use]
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

async fn read_logind(power: Option<&dyn PowerProvider>, out: &mut PowerInspectOutput) {
    let Some(power) = power else {
        out.errors.push("logind: exists only on Linux".to_owned());
        return;
    };
    match tokio::time::timeout(LOGIND_BUDGET, power.logind_state()).await {
        Ok(Ok(state)) => out.logind = Some(state),
        Ok(Err(e)) => out.errors.push(format!("logind: {e:#}")),
        Err(_) => out
            .errors
            .push(format!("logind: no answer within {LOGIND_BUDGET:?}")),
    }
}

async fn read_wol(
    power: Option<&dyn PowerProvider>,
    out: &mut PowerInspectOutput,
) -> Option<Vec<NicWol>> {
    let power = power?;
    match tokio::time::timeout(WOL_BUDGET, power.wol()).await {
        Ok(Ok(wol)) => Some(wol),
        Ok(Err(e)) => {
            out.errors.push(format!("wake-on-lan: {e:#}"));
            Some(Vec::new())
        }
        Err(_) => {
            out.errors
                .push(format!("wake-on-lan: no answer within {WOL_BUDGET:?}"));
            Some(Vec::new())
        }
    }
}

async fn inspect() -> PowerInspectOutput {
    let root = Path::new("/");
    let mut out = PowerInspectOutput::default();
    read_sysfs(root, &mut out);
    let power = crate::power::provider::provider();
    let wol = read_wol(power.as_deref(), &mut out).await;
    out.nics = wired_interfaces(root)
        .into_iter()
        .map(|(iface, device_wakeup)| nic_wake(iface, device_wakeup, wol.as_deref()))
        .collect();
    read_logind(power.as_deref(), &mut out).await;
    let events = JournalReadArgs {
        grep: Some(SLEEP_EVENT_PATTERN.to_owned()),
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

#[orca_tool(
    id = "7e7d1596-ee3f-7d45-a3b0-d9cd0458d13e",
    domain = "system.power",
    verb = "inspect",
    role = "read",
    description = "Why this host (or a peer via `--peer`) will or will not sleep: kernel sleep modes, ACPI and per-device wake sources, wired NIC Wake-on, logind inhibitors and idle settings, and recent suspend/resume events."
)]
async fn system_power_inspect(
    _args: PowerInspectArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<PowerInspectOutput> {
    Ok(inspect().await)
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
    fn an_unreadable_nic_carries_its_reason_and_null_modes() {
        let wol = [
            NicWol {
                iface: "enp5s0".into(),
                enabled: Some("g".into()),
                supported: Some("pumbg".into()),
                ..NicWol::default()
            },
            NicWol {
                iface: "enp13s0".into(),
                read_error: Some("Operation not permitted".into()),
                ..NicWol::default()
            },
        ];
        let ok = nic_wake("enp5s0".into(), Some(true), Some(&wol));
        assert_eq!(ok.wake_on.as_deref(), Some("g"));
        assert_eq!(ok.supports_wake_on.as_deref(), Some("pumbg"));
        assert!(ok.error.is_none());

        let denied = nic_wake("enp13s0".into(), Some(true), Some(&wol));
        assert!(denied.wake_on.is_none());
        assert_eq!(denied.error.as_deref(), Some("Operation not permitted"));

        let unseen = nic_wake("eth9".into(), None, Some(&wol));
        assert!(unseen.error.unwrap().contains("no usable MAC"));

        let elsewhere = nic_wake("enp5s0".into(), None, None);
        assert!(elsewhere.error.unwrap().contains("only on Linux"));
    }

    #[tokio::test]
    async fn logind_is_read_through_the_power_provider() {
        let power = crate::power::fake::FakePower::default();
        power
            .inhibitors
            .lock()
            .unwrap()
            .push("orca is working".into());
        let mut out = PowerInspectOutput::default();
        read_logind(Some(&power), &mut out).await;
        let logind = out.logind.unwrap();
        assert_eq!(logind.inhibitors.len(), 1);
        assert_eq!(logind.inhibitors[0].who, "orca");

        let mut out = PowerInspectOutput::default();
        read_logind(None, &mut out).await;
        assert!(out.logind.is_none());
        assert_eq!(out.errors, ["logind: exists only on Linux"]);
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

        assert_eq!(wired_interfaces(root), [("enp5s0".to_owned(), Some(true))]);
    }
}
