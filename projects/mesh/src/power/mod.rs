//! The `host.power` seam: wake-on-LAN, suspend, and the sleep inhibitors that
//! keep a member awake only while orca has work on it.

pub mod grants;
pub mod idle;
pub mod keep_awake;
#[cfg(target_os = "linux")]
mod linux;
pub mod magic_packet;
pub mod policy;
pub mod provider;
pub mod wake_on_demand;

use std::sync::Arc;

use anyhow::Result;
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::power_state::{self, AnnounceResult, PowerState, WakeTarget};
use provider::{ArmReport, NicWol, PowerProvider};

fn required_provider() -> Result<Arc<dyn PowerProvider>> {
    provider::provider().ok_or_else(|| anyhow::anyhow!("power control is not available on this OS"))
}

/// What another member needs to wake this one: the MACs armed for magic packet
/// and this member's LAN addresses.
pub(crate) async fn own_wake_target(provider: &dyn PowerProvider) -> Result<OwnWakeTarget> {
    let mut unreadable_nics = None;
    let mut no_wake_path = None;
    let macs: Vec<String> = match armed_macs()? {
        Some(macs) if !macs.is_empty() => macs,
        _ => {
            let nics = provider.wol().await?;
            unreadable_nics = unreadable_reason(&nics);
            if nics.is_empty() {
                no_wake_path = Some("this system has no wired interface".to_owned());
            } else if nics.iter().all(|n| n.read_error.is_some()) {
                no_wake_path = Some(format!(
                    "no wired interface's wake-on-lan mode is readable: {}",
                    unreadable_nics.as_deref().unwrap_or_default()
                ));
            }
            nics.into_iter()
                .filter(|n| n.enabled.as_deref().is_some_and(|e| e.contains('g')))
                .map(|n| n.mac)
                .collect()
        }
    };
    if no_wake_path.is_none() && macs.is_empty() {
        no_wake_path = Some("no wired interface is armed for magic packet".to_owned());
    }
    let lan_v4 = db::pool::with_pooled_or_open(|conn| {
        Ok(db::host_addressing::list_host_addressing(conn)?
            .into_iter()
            .filter(|r| r.kind == crate::dialer::LAN_V4)
            .map(|r| r.value)
            .collect())
    })?;
    Ok(OwnWakeTarget {
        target: WakeTarget {
            macs,
            lan_v4,
            ..WakeTarget::default()
        },
        unreadable_nics,
        no_wake_path,
    })
}

#[derive(Debug)]
pub(crate) struct OwnWakeTarget {
    pub target: WakeTarget,
    pub unreadable_nics: Option<String>,
    pub no_wake_path: Option<String>,
}

fn unreadable_reason(nics: &[NicWol]) -> Option<String> {
    let reasons: Vec<String> = nics
        .iter()
        .filter_map(|n| n.read_error.as_ref().map(|e| format!("{}: {e}", n.iface)))
        .collect();
    (!reasons.is_empty()).then(|| reasons.join("; "))
}

const ARMED_MACS_KEY: &str = "power.wol.armed_macs";

/// MACs this member armed with `system.power.arm`. They are what it announces,
/// so a renamed or hot-plugged NIC cannot change the wake target unnoticed.
pub(crate) fn armed_macs() -> Result<Option<Vec<String>>> {
    let raw = db::pool::with_pooled_or_open(|conn| db::settings::get(conn, ARMED_MACS_KEY))?;
    raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
        .transpose()
}

fn record_armed_macs(reports: &[ArmReport]) -> Result<()> {
    let macs: Vec<&str> = reports
        .iter()
        .filter(|r| r.live_error.is_none() && r.enabled.as_deref().is_none_or(|e| e.contains('g')))
        .map(|r| r.mac.as_str())
        .collect();
    let json = serde_json::to_string(&macs)?;
    db::pool::with_pooled_or_open(|conn| db::settings::set(conn, ARMED_MACS_KEY, &json))
}

pub async fn announce_asleep(provider: &dyn PowerProvider) -> Vec<AnnounceResult> {
    let wake = match own_wake_target(provider).await {
        Ok(wake) => {
            warn_unreadable(wake.unreadable_nics.as_deref());
            wake.target
        }
        Err(e) => {
            tracing::warn!("[power] announcing asleep with no wake target: {e:#}");
            WakeTarget::default()
        }
    };
    announce(PowerState::Asleep, wake).await
}

fn warn_unreadable(unreadable_nics: Option<&str>) {
    if let Some(nics) = unreadable_nics {
        tracing::warn!("[power] wake target leaves out unreadable NICs: {nics}");
    }
}

/// Every announcement carries this member's `wakeFor` and model ports, so
/// peers know what work may wake it and which ports that work may reach.
pub async fn announce(state: PowerState, mut wake: WakeTarget) -> Vec<AnnounceResult> {
    match policy::resolve() {
        Ok(p) => {
            wake.wake_for = p.config.wake_for().to_vec();
            wake.model_ports = Some(p.config.model_ports().to_vec());
        }
        Err(e) => tracing::warn!("[power] announcing no wakeFor or model ports: {e:#}"),
    }
    match power_state::announce(state, wake).await {
        Ok(results) => {
            for r in results.iter().filter(|r| r.error.is_some()) {
                tracing::warn!("[power] announce {state:?} to {}: {:?}", r.id, r.error);
            }
            results
        }
        Err(e) => {
            tracing::warn!("[power] announce {state:?}: {e:#}");
            Vec::new()
        }
    }
}

/// Tell the mesh this member is going, then suspend. A refused suspend takes
/// the announcement back.
pub(crate) async fn go_to_sleep(
    provider: &dyn PowerProvider,
    force: bool,
) -> Result<PowerSleepOutput> {
    let wake = own_wake_target(provider).await?;
    sleep_with_wake_target(provider, wake, force).await
}

pub(crate) async fn sleep_with_wake_target(
    provider: &dyn PowerProvider,
    wake: OwnWakeTarget,
    force: bool,
) -> Result<PowerSleepOutput> {
    warn_unreadable(wake.unreadable_nics.as_deref());
    if let Some(reason) = &wake.no_wake_path {
        anyhow::ensure!(
            force,
            "not sleeping: no member could wake this one: {reason}; `force` sleeps anyway"
        );
        tracing::warn!("[power] sleeping with no wake path: {reason}");
    }
    let announced_to = announce(PowerState::Asleep, wake.target).await;
    if let Err(e) = provider.suspend().await {
        announce(PowerState::Awake, WakeTarget::default()).await;
        return Err(e);
    }
    Ok(PowerSleepOutput {
        announced_to,
        unreadable_nics: wake.unreadable_nics,
        no_wake_path: wake.no_wake_path,
    })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PowerWakeArgs {
    #[arg(long)]
    #[schemars(description = "The system to wake.")]
    #[arg(help = "The system to wake")]
    pub id: system::system_id::SystemId,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PowerWakeOutput {
    pub id: String,
    #[serde(flatten)]
    pub sent: magic_packet::WakeSent,
}

#[orca_tool(
    domain = "system.power",
    verb = "wake",
    role = "admin",
    execute_gated = true,
    description = "[MUTATES STATE] Wake a sleeping system with a magic packet broadcast on this member's LAN, to the MACs that system recorded as armed when it last went to sleep. Run it on a member on the same LAN; `--peer` picks one."
)]
async fn system_power_wake(
    args: PowerWakeArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PowerWakeOutput> {
    let id = args.id.to_string();
    let known = db::pool::with_pooled_or_open(db::mesh::list_peers)?
        .into_iter()
        .any(|p| p.peer_id == id && p.departed_at.is_none());
    anyhow::ensure!(known, "no system with id {id} in this mesh");
    anyhow::ensure!(
        id != system::host_identity::machine_id(),
        "{id} is this system; it is already awake"
    );
    let target = power_state::wake_target(&id)?.ok_or_else(|| {
        anyhow::anyhow!(
            "no wake MAC is recorded for {id}; it records one when it goes to sleep with wake-on-LAN armed (system.power.arm)"
        )
    })?;
    let sent = tokio::task::spawn_blocking(move || {
        magic_packet::send_wake(
            &target,
            &magic_packet::local_nets(),
            &magic_packet::UdpBroadcast,
        )
    })
    .await??;
    Ok(PowerWakeOutput { id, sent })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PowerForgetAsleepArgs {
    #[arg(long)]
    #[schemars(description = "The system to stop treating as asleep.")]
    #[arg(help = "The system to stop treating as asleep")]
    pub id: system::system_id::SystemId,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PowerForgetAsleepOutput {
    pub id: String,
    pub was_asleep: bool,
}

#[orca_tool(
    domain = "system.power",
    verb = "forget_asleep",
    role = "admin",
    execute_gated = true,
    description = "[MUTATES STATE] Stop treating a system as asleep on this member, so it is contacted again. For a member that went away without announcing it woke."
)]
async fn system_power_forget_asleep(
    args: PowerForgetAsleepArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PowerForgetAsleepOutput> {
    let id = args.id.to_string();
    let was_asleep = utils::reachability::is_asleep(&id);
    power_state::forget(&id)?;
    Ok(PowerForgetAsleepOutput { id, was_asleep })
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerArmArgs {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(description = "Only this interface. Default: every wired interface.")]
    pub iface: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PowerArmOutput {
    pub interfaces: Vec<ArmReport>,
}

#[orca_tool(
    domain = "system.power",
    verb = "arm",
    role = "admin",
    execute_gated = true,
    description = "[MUTATES STATE] Arm wake-on-LAN for magic packets only on this system's wired interfaces, so no other traffic can wake it, and persist the mode through NetworkManager when it manages the link or a systemd `.link` file when it does not."
)]
async fn system_power_arm(args: PowerArmArgs, _ctx: &contract::ToolCtx) -> Result<PowerArmOutput> {
    let interfaces = required_provider()?.arm_wol(args.iface.as_deref()).await?;
    record_armed_macs(&interfaces)?;
    Ok(PowerArmOutput { interfaces })
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerSleepArgs {
    #[arg(long)]
    #[orca(description = "Sleep even when no member could wake this system.")]
    pub force: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PowerSleepOutput {
    pub announced_to: Vec<AnnounceResult>,
    #[schemars(description = "NICs left out of the wake target because their mode is unreadable.")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable_nics: Option<String>,
    #[schemars(
        description = "Why no member can wake this system; set only when `force` slept anyway."
    )]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_wake_path: Option<String>,
}

#[orca_tool(
    domain = "system.power",
    verb = "sleep",
    role = "admin",
    execute_gated = true,
    description = "[MUTATES STATE] Tell every member this system is going to sleep, then suspend it. Members send it nothing until it wakes."
)]
async fn system_power_sleep(
    args: PowerSleepArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PowerSleepOutput> {
    let provider = required_provider()?;
    go_to_sleep(provider.as_ref(), args.force).await
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerStatusArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AsleepSystem {
    pub id: String,
    pub hostname: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_unix: Option<i64>,
    pub wake_macs: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PowerStatusOutput {
    pub id: String,
    pub supported: bool,
    #[schemars(description = "Wake-on-LAN mode of each wired interface.")]
    pub wol: Vec<NicWol>,
    #[schemars(
        description = "Interfaces whose mode is unknown, which is not the same as unarmed; null when every mode was read."
    )]
    pub wol_unreadable_reason: Option<String>,
    #[schemars(description = "Members this one knows are asleep and sends nothing to.")]
    pub asleep_systems: Vec<AsleepSystem>,
    pub policy: policy::ResolvedPolicy,
}

#[orca_tool(
    domain = "system.power",
    verb = "status",
    role = "read",
    description = "This system's wake-on-LAN modes and the members it sees asleep."
)]
async fn system_power_status(
    _args: PowerStatusArgs,
    _ctx: &contract::ToolCtx,
) -> Result<PowerStatusOutput> {
    let provider = provider::provider();
    let wol = match &provider {
        Some(p) => p.wol().await?,
        None => Vec::new(),
    };
    let peers = db::pool::with_pooled_or_open(db::mesh::list_peers)?;
    let mut asleep_systems = Vec::new();
    for p in peers
        .into_iter()
        .filter(|p| utils::reachability::is_asleep(&p.peer_id))
    {
        asleep_systems.push(AsleepSystem {
            since_unix: power_state::asleep_since(&p.peer_id)?,
            wake_macs: power_state::wake_target(&p.peer_id)?
                .map(|t| t.macs)
                .unwrap_or_default(),
            id: p.peer_id,
            hostname: p.peer_hostname,
        });
    }
    let wol_unreadable_reason = unreadable_reason(&wol);
    Ok(PowerStatusOutput {
        id: system::host_identity::machine_id().to_owned(),
        supported: provider.is_some(),
        wol_unreadable_reason,
        wol,
        asleep_systems,
        policy: policy::resolve()?,
    })
}

#[cfg(test)]
pub(crate) mod fake {
    use std::sync::Mutex;
    use std::time::SystemTime;

    use futures::stream::BoxStream;

    use super::provider::{ArmReport, InhibitMode, Inhibitor, NicWol, PowerProvider};

    #[derive(Clone, Copy, Debug, Default)]
    pub(crate) enum InhibitAnswer {
        #[default]
        Grant,
        Refuse,
        Deny,
    }

    #[derive(Default)]
    pub(crate) struct FakePower {
        pub nics: Vec<NicWol>,
        pub refuse_suspend: bool,
        pub idle_since: Option<SystemTime>,
        pub suspended: Mutex<u32>,
        pub inhibitors: std::sync::Arc<Mutex<Vec<String>>>,
        pub inhibit: InhibitAnswer,
        pub sleep_events: Vec<bool>,
        pub sleep_event_calls: Mutex<u32>,
        pub wol_calls: Mutex<u32>,
    }

    struct Release(String, std::sync::Arc<Mutex<Vec<String>>>);

    impl Drop for Release {
        fn drop(&mut self) {
            self.1.lock().unwrap().retain(|w| w != &self.0);
        }
    }

    #[async_trait::async_trait]
    impl PowerProvider for FakePower {
        async fn wol(&self) -> anyhow::Result<Vec<NicWol>> {
            *self.wol_calls.lock().unwrap() += 1;
            Ok(self.nics.clone())
        }
        async fn arm_wol(&self, _iface: Option<&str>) -> anyhow::Result<Vec<ArmReport>> {
            Ok(Vec::new())
        }
        async fn suspend(&self) -> anyhow::Result<()> {
            anyhow::ensure!(!self.refuse_suspend, "logind refused to suspend");
            *self.suspended.lock().unwrap() += 1;
            Ok(())
        }
        async fn inhibit(&self, why: &str, _mode: InhibitMode) -> anyhow::Result<Inhibitor> {
            match self.inhibit {
                InhibitAnswer::Grant => {}
                InhibitAnswer::Refuse => anyhow::bail!("logind refused the inhibitor"),
                InhibitAnswer::Deny => {
                    return Err(super::provider::InhibitorDenied(
                        "logind denied the inhibitor".into(),
                    )
                    .into());
                }
            }
            self.inhibitors.lock().unwrap().push(why.to_owned());
            Ok(Inhibitor::new(Release(
                why.to_owned(),
                self.inhibitors.clone(),
            )))
        }
        async fn idle_since(&self) -> anyhow::Result<Option<SystemTime>> {
            Ok(self.idle_since)
        }
        async fn sleep_events(&self) -> anyhow::Result<BoxStream<'static, bool>> {
            *self.sleep_event_calls.lock().unwrap() += 1;
            Ok(Box::pin(futures::stream::iter(self.sleep_events.clone())))
        }
        async fn logind_state(&self) -> anyhow::Result<crate::power_inspect_tools::LogindState> {
            Ok(crate::power_inspect_tools::LogindState {
                inhibitors: self
                    .inhibitors
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|why| {
                        crate::power_inspect_tools::inhibitor((
                            "sleep".into(),
                            "orca".into(),
                            why.clone(),
                            "block".into(),
                            0,
                            0,
                        ))
                    })
                    .collect(),
                idle_hint: self.idle_since.is_some(),
                ..Default::default()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakePower;
    use super::*;

    fn nic(mac: &str, enabled: &str) -> NicWol {
        NicWol {
            iface: "enp5s0".into(),
            mac: mac.into(),
            enabled: Some(enabled.into()),
            ..NicWol::default()
        }
    }

    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("power.db"), f)
    }

    #[tokio::test]
    async fn only_armed_macs_are_announced_as_wake_targets() {
        let power = FakePower {
            nics: vec![nic("aa:bb:cc:dd:ee:01", "g"), nic("aa:bb:cc:dd:ee:02", "d")],
            ..FakePower::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let target = db::with_thread_db_path(&dir.path().join("power.db"), || {
            futures::executor::block_on(own_wake_target(&power))
        })
        .unwrap();
        assert_eq!(target.target.macs, ["aa:bb:cc:dd:ee:01"]);
    }

    #[tokio::test]
    async fn every_nic_unreadable_is_no_wake_path() {
        let unreadable = |iface: &str, mac: &str| NicWol {
            iface: iface.into(),
            mac: mac.into(),
            read_error: Some("Operation not permitted".into()),
            ..NicWol::default()
        };
        let power = FakePower {
            nics: vec![unreadable("enp13s0", "aa:bb:cc:dd:ee:03")],
            ..FakePower::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let wake = db::with_thread_db_path(&dir.path().join("power.db"), || {
            futures::executor::block_on(own_wake_target(&power))
        })
        .unwrap();
        assert!(
            wake.no_wake_path
                .unwrap()
                .contains("enp13s0: Operation not permitted")
        );

        let mixed = FakePower {
            nics: vec![
                unreadable("enp13s0", "aa:bb:cc:dd:ee:03"),
                nic("aa:bb:cc:dd:ee:04", "g"),
            ],
            ..FakePower::default()
        };
        let wake = db::with_thread_db_path(&dir.path().join("power2.db"), || {
            futures::executor::block_on(own_wake_target(&mixed))
        })
        .unwrap();
        assert_eq!(wake.target.macs, ["aa:bb:cc:dd:ee:04"]);
        assert!(wake.no_wake_path.is_none());
        assert_eq!(
            wake.unreadable_nics.as_deref(),
            Some("enp13s0: Operation not permitted")
        );
    }

    #[test]
    fn unreadable_nics_are_named_in_the_reason() {
        let nics = [
            nic("aa:bb:cc:dd:ee:01", "g"),
            NicWol {
                iface: "enp13s0".into(),
                read_error: Some("denied".into()),
                ..NicWol::default()
            },
        ];
        assert_eq!(unreadable_reason(&nics).as_deref(), Some("enp13s0: denied"));
        assert!(unreadable_reason(&nics[..1]).is_none());
    }

    #[test]
    fn macs_recorded_at_arm_time_win_over_a_live_read() {
        with_db(|| {
            let armed = ArmReport {
                mac: "aa:bb:cc:dd:ee:09".into(),
                read_error: Some("Operation not permitted".into()),
                ..ArmReport::default()
            };
            let unarmed = ArmReport {
                mac: "aa:bb:cc:dd:ee:0a".into(),
                enabled: Some("d".into()),
                live_error: Some("orca-wol is not installed".into()),
                ..ArmReport::default()
            };
            let reads_back_disabled = ArmReport {
                mac: "aa:bb:cc:dd:ee:0b".into(),
                enabled: Some("d".into()),
                ..ArmReport::default()
            };
            record_armed_macs(&[armed, unarmed, reads_back_disabled]).unwrap();
            let power = FakePower {
                nics: vec![nic("aa:bb:cc:dd:ee:01", "g")],
                ..FakePower::default()
            };
            let target = futures::executor::block_on(own_wake_target(&power)).unwrap();
            assert_eq!(target.target.macs, ["aa:bb:cc:dd:ee:09"]);
            assert!(target.unreadable_nics.is_none());
        });
    }

    #[test]
    fn a_nic_that_armed_but_reads_back_disabled_is_not_recorded() {
        with_db(|| {
            let report = ArmReport {
                mac: "aa:bb:cc:dd:ee:0c".into(),
                enabled: Some("d".into()),
                ..ArmReport::default()
            };
            record_armed_macs(&[report]).unwrap();
            assert_eq!(armed_macs().unwrap(), Some(Vec::new()));
        });
    }

    #[test]
    fn force_sleeps_with_no_armed_macs_recorded() {
        with_db(|| {
            record_armed_macs(&[]).unwrap();
            let power = sleeper(vec![nic("aa:bb:cc:dd:ee:01", "d")], false);
            let out = sleep(&power, true).unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 1);
            assert!(out.no_wake_path.unwrap().contains("armed for magic packet"));
        });
    }

    #[test]
    fn sleep_is_an_execute_gated_admin_verb() {
        assert_eq!(dispatch::required_role("system.power.sleep"), Some("admin"));
        assert!(dispatch::execute_gated_names().contains(&"system.power.sleep"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_read_caller_cannot_force_sleep() {
        let power = Arc::new(FakePower::default());
        let _fake = provider::TestProvider::install(Arc::clone(&power));
        let installed = provider::provider().unwrap();
        assert!(std::ptr::addr_eq(
            Arc::as_ptr(&installed),
            Arc::as_ptr(&power)
        ));
        let dir = tempfile::tempdir().unwrap();
        let ctx = system::test_caller::ctx_as(dir.path(), "read");
        let err = dispatch::dispatch(
            "system.power.sleep",
            serde_json::json!({ "force": true }),
            &ctx,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("permission denied"), "{err}");
        assert_eq!(*power.suspended.lock().unwrap(), 0);
    }

    fn sleeper(nics: Vec<NicWol>, refuse_suspend: bool) -> FakePower {
        FakePower {
            nics,
            refuse_suspend,
            ..FakePower::default()
        }
    }

    fn sleep(power: &FakePower, force: bool) -> Result<PowerSleepOutput> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(go_to_sleep(power, force))
    }

    fn unreadable() -> NicWol {
        NicWol {
            iface: "enp13s0".into(),
            read_error: Some("Operation not permitted".into()),
            ..NicWol::default()
        }
    }

    #[test]
    fn a_refused_suspend_is_reported_and_nothing_sleeps() {
        with_db(|| {
            let power = sleeper(vec![nic("aa:bb:cc:dd:ee:01", "g")], true);
            let err = sleep(&power, false).unwrap_err();
            assert!(err.to_string().contains("refused"));
            assert_eq!(*power.suspended.lock().unwrap(), 0);
        });
    }

    #[test]
    fn every_kind_of_missing_wake_path_refuses_without_force() {
        let cases = [
            (vec![unreadable()], "enp13s0: Operation not permitted"),
            (vec![], "no wired interface"),
            (
                vec![nic("aa:bb:cc:dd:ee:01", "d")],
                "armed for magic packet",
            ),
        ];
        for (nics, reason) in cases {
            with_db(|| {
                let power = sleeper(nics, false);
                let err = format!("{:#}", sleep(&power, false).unwrap_err());
                assert!(err.contains(reason), "{err}");
                assert!(err.contains("`force`"), "{err}");
                assert_eq!(*power.suspended.lock().unwrap(), 0);
                assert!(!power_state::self_fenced());
            });
        }
    }

    #[test]
    fn force_sleeps_with_no_wake_path_and_reports_why() {
        with_db(|| {
            let power = sleeper(vec![unreadable()], false);
            let out = sleep(&power, true).unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 1);
            assert!(
                out.no_wake_path
                    .unwrap()
                    .contains("enp13s0: Operation not permitted")
            );
            assert_eq!(
                out.unreadable_nics.as_deref(),
                Some("enp13s0: Operation not permitted")
            );
        });
    }

    #[test]
    fn sleep_suspends_through_the_provider() {
        with_db(|| {
            let power = sleeper(vec![nic("aa:bb:cc:dd:ee:01", "g")], false);
            let out = sleep(&power, false).unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 1);
            assert!(out.no_wake_path.is_none());
        });
    }
}
