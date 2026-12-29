use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use anyhow::Result;
use contract::lease_lookup::{self, LeaseAnswer, LeaseQuery};
use system::periodic::{self, PeriodicSpec};

use super::provider::{NicWol, PowerProvider};
use crate::power_state::{self, WakeTarget};

const REPORT_INTERVAL: Duration = Duration::from_mins(5);
pub const ARM_TOOL: &str = "system.power.arm";

static REPORTED: RwLock<Option<Vec<NicWol>>> = RwLock::new(None);

#[must_use]
pub fn reported_wired_nics() -> Vec<NicWol> {
    REPORTED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

pub(crate) fn set_reported(nics: Vec<NicWol>) {
    *REPORTED.write().unwrap_or_else(PoisonError::into_inner) = Some(nics);
}

pub(crate) fn spawn_report(provider: Arc<dyn PowerProvider>) {
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.power.wired_report",
            initial_delay: Duration::ZERO,
            interval: REPORT_INTERVAL,
        },
        periodic::boxed(move || {
            let provider = Arc::clone(&provider);
            async move {
                set_reported(provider.wol().await?);
                Ok(())
            }
        }),
    ));
}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
pub enum WakeMacSource {
    #[orca(description = "The MACs the system recorded as armed when it last went to sleep.")]
    SleepRecord,
    #[orca(description = "The wired interfaces the system reports in its heartbeat.")]
    ReportedInterfaces,
    #[orca(description = "A registered lease provider's leases and reservations.")]
    LeaseProvider,
}

#[derive::orca_struct(eq)]
pub struct WakeSourceTried {
    pub source: WakeMacSource,
    #[orca(skip_if_none, description = "The lease provider asked.")]
    pub provider: Option<String>,
    pub macs: Vec<String>,
    #[orca(skip_if_none)]
    pub error: Option<String>,
}

impl WakeSourceTried {
    const fn new(source: WakeMacSource, macs: Vec<String>) -> Self {
        Self {
            source,
            provider: None,
            macs,
            error: None,
        }
    }

    fn describe(&self) -> String {
        let what = match (self.source, &self.provider) {
            (WakeMacSource::SleepRecord, _) => "the sleep record".to_owned(),
            (WakeMacSource::ReportedInterfaces, _) => "the reported wired interfaces".to_owned(),
            (WakeMacSource::LeaseProvider, Some(p)) => format!("lease provider {p}"),
            (WakeMacSource::LeaseProvider, None) => "lease providers (none registered)".to_owned(),
        };
        match &self.error {
            Some(e) => format!("{what}: {e}"),
            None if self.macs.is_empty() => format!("{what}: no MAC"),
            None => format!("{what}: {}", self.macs.join(", ")),
        }
    }
}

#[derive(Debug)]
pub struct WakeSubject<'a> {
    pub id: &'a str,
    pub hostname: &'a str,
    pub lan_v4: Vec<String>,
}

pub(crate) async fn resolve(
    subject: &WakeSubject<'_>,
) -> Result<(WakeTarget, Vec<WakeSourceTried>)> {
    let slept = power_state::wake_target(subject.id)?.unwrap_or_default();
    let reported = power_state::wired_nics(subject.id)?
        .into_iter()
        .map(|n| n.mac)
        .collect();
    let mut tried = vec![
        WakeSourceTried::new(WakeMacSource::SleepRecord, slept.macs.clone()),
        WakeSourceTried::new(WakeMacSource::ReportedInterfaces, reported),
    ];
    let mut lan_v4 = subject.lan_v4.clone();
    lan_v4.extend(slept.lan_v4.iter().cloned());
    tried.extend(lease_sources(subject.hostname, &lan_v4).await);
    let asserted = WakeTarget {
        macs: tried.iter().flat_map(|t| t.macs.iter().cloned()).collect(),
        ..WakeTarget::default()
    };
    let target = power_state::sanitize_wake(&asserted, &lan_v4);
    if target.macs.is_empty() {
        let sources: Vec<String> = tried.iter().map(WakeSourceTried::describe).collect();
        anyhow::bail!(
            "no wake MAC is known for {}; tried {}. Arm wake-on-LAN on it ({ARM_TOOL}) while it is awake",
            subject.id,
            sources.join("; ")
        );
    }
    Ok((target, tried))
}

async fn lease_sources(hostname: &str, lan_v4: &[String]) -> Vec<WakeSourceTried> {
    let query = LeaseQuery {
        hostnames: (!hostname.is_empty())
            .then(|| hostname.to_owned())
            .into_iter()
            .collect(),
        ipv4: lan_v4.to_vec(),
    };
    let answers = lease_lookup::lookup(&query).await;
    if answers.is_empty() {
        return vec![WakeSourceTried::new(
            WakeMacSource::LeaseProvider,
            Vec::new(),
        )];
    }
    answers
        .into_iter()
        .map(|answer| lease_source(&query, answer))
        .collect()
}

fn lease_source(query: &LeaseQuery, answer: LeaseAnswer) -> WakeSourceTried {
    let matching: Vec<_> = answer
        .leases
        .into_iter()
        .filter(|l| match (&l.hostname, &l.ipv4) {
            (Some(h), _) => query.hostnames.iter().any(|q| q.eq_ignore_ascii_case(h)),
            (None, Some(ip)) => query.ipv4.contains(ip),
            (None, None) => false,
        })
        .collect();
    let any_reserved = matching.iter().any(|l| l.reserved);
    let macs = matching
        .into_iter()
        .filter(|l| l.reserved || !any_reserved)
        .map(|l| l.mac)
        .collect();
    WakeSourceTried {
        source: WakeMacSource::LeaseProvider,
        provider: Some(answer.provider),
        macs,
        error: answer.error,
    }
}

#[derive(Debug, Clone, Copy)]
enum WakeHost {
    NotAWorkstation,
    Virtualised,
    BareMetalWorkstation { helper_installed: bool },
}

impl WakeHost {
    fn this() -> Self {
        if !super::grants::this_is_a_workstation() {
            return Self::NotAWorkstation;
        }
        let virtualisation = system::system_info::current_or_collect()
            .virtualization
            .clone();
        if virtualisation.is_some_and(|v| v != "none") {
            return Self::Virtualised;
        }
        Self::BareMetalWorkstation {
            helper_installed: super::grants::wol_helper_ready(std::path::Path::new(
                super::grants::WOL_HELPER_PATH,
            ))
            .is_ok(),
        }
    }
}

#[must_use]
pub fn wake_remedies() -> Vec<contract::Remedy> {
    let host = WakeHost::this();
    if !matches!(host, WakeHost::BareMetalWorkstation { .. }) {
        return Vec::new();
    }
    let Some(nics) = REPORTED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    else {
        return Vec::new();
    };
    let armed = super::armed_macs().ok().flatten().unwrap_or_default();
    remedies_for(host, &nics, &armed)
}

fn remedies_for(host: WakeHost, nics: &[NicWol], armed: &[String]) -> Vec<contract::Remedy> {
    let WakeHost::BareMetalWorkstation { helper_installed } = host else {
        return Vec::new();
    };
    let has_mode = |n: &NicWol, field: Option<&String>| {
        field.is_some_and(|m| m.contains('g')) && !n.mac.is_empty()
    };
    if !nics.is_empty() && nics.iter().all(|n| n.mac.is_empty()) {
        return vec![no_wake_mac_remedy()];
    }
    if helper_installed
        && armed.is_empty()
        && nics.iter().any(|n| has_mode(n, n.supported.as_ref()))
        && !nics.iter().any(|n| has_mode(n, n.enabled.as_ref()))
    {
        return vec![
            contract::Remedy::new(
                "system.power.unarmed",
                "wake-on-LAN is supported but not armed",
            )
            .cause("a wired interface supports magic-packet wake, but none is armed for it")
            .action(contract::Remediation::Automatic {
                tool: ARM_TOOL.into(),
                args: serde_json::json!({}).into(),
            }),
        ];
    }
    Vec::new()
}

fn no_wake_mac_remedy() -> contract::Remedy {
    contract::Remedy::new(
        "system.power.no_wake_mac",
        "no member could wake this system",
    )
    .cause("its wired interfaces report no MAC")
    .action(
        contract::ManualSteps::new("orca cannot give a wired interface a MAC it does not report")
            .step(
                "Check the wired interface",
                "Confirm the wired interface is enabled and its driver exposes a hardware address.",
            )
            .command("ip -br link")
            .step(
                "Reserve its address",
                "Add a DHCP reservation for this system on the router so a lease provider knows its MAC.",
            )
            .verify("orca system health"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::BoxFuture;
    use contract::lease_lookup::{AddressLease, LeaseProvider};

    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("wake.db"), f)
    }

    fn nic(mac: &str, supported: &str, enabled: &str) -> NicWol {
        NicWol {
            iface: "enp5s0".into(),
            mac: mac.into(),
            supported: Some(supported.into()),
            enabled: Some(enabled.into()),
            ..NicWol::default()
        }
    }

    fn subject<'a>(id: &'a str, hostname: &'a str, lan_v4: &[&str]) -> WakeSubject<'a> {
        WakeSubject {
            id,
            hostname,
            lan_v4: lan_v4.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    struct Reservations(&'static str, Vec<AddressLease>);

    impl LeaseProvider for Reservations {
        fn name(&self) -> &str {
            self.0
        }

        fn lookup(&self, _query: LeaseQuery) -> BoxFuture<'_, Result<Vec<AddressLease>>> {
            let leases = self.1.clone();
            Box::pin(async move { Ok(leases) })
        }
    }

    struct Registered(&'static str);

    impl Registered {
        fn new(provider: Reservations) -> Self {
            let name = provider.0;
            lease_lookup::register_provider(Arc::new(provider));
            Self(name)
        }
    }

    impl Drop for Registered {
        fn drop(&mut self) {
            lease_lookup::deregister_provider(self.0);
        }
    }

    fn lease(
        mac: &str,
        hostname: Option<&str>,
        ipv4: Option<&str>,
        reserved: bool,
    ) -> AddressLease {
        AddressLease {
            mac: mac.into(),
            hostname: hostname.map(Into::into),
            ipv4: ipv4.map(Into::into),
            reserved,
        }
    }

    const WORKSTATION: WakeHost = WakeHost::BareMetalWorkstation {
        helper_installed: true,
    };

    #[test]
    fn wake_resolves_reported_macs_with_no_sleep_record() {
        with_db(|| {
            power_state::record_wired_nics(
                "host-a-reported",
                &[nic("02:00:00:00:00:01", "pumbg", "d")],
            )
            .unwrap();
            let (target, tried) = futures::executor::block_on(resolve(&subject(
                "host-a-reported",
                "",
                &["10.0.0.40"],
            )))
            .unwrap();
            assert_eq!(target.macs, vec!["02:00:00:00:00:01"]);
            assert_eq!(target.lan_v4, vec!["10.0.0.40"]);
            assert!(tried[0].macs.is_empty());
        });
    }

    #[test]
    fn wake_falls_back_to_a_lease_providers_reservation() {
        with_db(|| {
            let _registered = Registered::new(Reservations(
                "wake-lease-test",
                vec![
                    lease("02:00:00:00:00:01", Some("Host-A-Lease"), None, true),
                    lease(
                        "aa:bb:cc:dd:ee:ff",
                        Some("someone-else"),
                        Some("10.0.0.99"),
                        false,
                    ),
                ],
            ));
            let (target, tried) =
                futures::executor::block_on(resolve(&subject("host-a-lease", "host-a-lease", &[])))
                    .unwrap();
            assert_eq!(target.macs, vec!["02:00:00:00:00:01"]);
            assert!(
                tried
                    .iter()
                    .any(|t| t.provider.as_deref() == Some("wake-lease-test"))
            );
        });
    }

    #[test]
    fn no_known_mac_names_every_source_tried() {
        with_db(|| {
            let err = futures::executor::block_on(resolve(&subject(
                "host-a-unknown",
                "nowhere-host",
                &[],
            )))
            .unwrap_err()
            .to_string();
            assert!(err.contains("the sleep record: no MAC"), "{err}");
            assert!(
                err.contains("the reported wired interfaces: no MAC"),
                "{err}"
            );
            assert!(err.contains("lease provider"), "{err}");
            assert!(err.contains(ARM_TOOL), "{err}");
        });
    }

    #[test]
    fn a_capable_unarmed_nic_gets_the_arm_remedy() {
        let remedies = remedies_for(WORKSTATION, &[nic("02:00:00:00:00:01", "pumbg", "d")], &[]);
        assert_eq!(remedies[0].id, "system.power.unarmed");
        assert!(matches!(
            &remedies[0].actions[0],
            contract::Remediation::Automatic { tool, .. } if tool == ARM_TOOL
        ));
        assert!(
            remedies_for(WORKSTATION, &[nic("02:00:00:00:00:01", "pumbg", "g")], &[]).is_empty()
        );
        let without_helper = WakeHost::BareMetalWorkstation {
            helper_installed: false,
        };
        assert!(
            remedies_for(
                without_helper,
                &[nic("02:00:00:00:00:01", "pumbg", "d")],
                &[]
            )
            .is_empty()
        );
    }

    #[test]
    fn a_non_workstation_gets_no_wake_remedy() {
        let server = WakeHost::NotAWorkstation;
        assert!(remedies_for(server, &[nic("02:00:00:00:00:01", "pumbg", "d")], &[]).is_empty());
        assert!(remedies_for(server, &[nic("", "pumbg", "d")], &[]).is_empty());
    }

    #[test]
    fn no_wake_mac_is_manual_and_needs_a_wired_nic_on_bare_metal() {
        let remedies = remedies_for(WORKSTATION, &[nic("", "pumbg", "d")], &[]);
        assert_eq!(remedies[0].id, "system.power.no_wake_mac");
        assert!(matches!(
            &remedies[0].actions[0],
            contract::Remediation::Manual(_)
        ));
        assert!(remedies_for(WORKSTATION, &[], &[]).is_empty());
        let vm = WakeHost::Virtualised;
        assert!(remedies_for(vm, &[nic("", "pumbg", "d")], &[]).is_empty());
    }

    #[test]
    fn reserved_leases_win_and_ipv4_matches_only_without_a_hostname() {
        let query = LeaseQuery {
            hostnames: vec!["host-a".into()],
            ipv4: vec!["10.0.0.40".into()],
        };
        let answer = |leases| LeaseAnswer {
            provider: "p".into(),
            leases,
            error: None,
        };
        let tried = lease_source(
            &query,
            answer(vec![
                lease("02:00:00:00:00:01", Some("host-a"), None, false),
                lease("02:00:00:00:00:02", Some("host-a"), None, true),
                lease("02:00:00:00:00:03", Some("other"), Some("10.0.0.40"), true),
            ]),
        );
        assert_eq!(tried.macs, vec!["02:00:00:00:00:02"]);
        let tried = lease_source(
            &query,
            answer(vec![lease(
                "02:00:00:00:00:04",
                None,
                Some("10.0.0.40"),
                false,
            )]),
        );
        assert_eq!(tried.macs, vec!["02:00:00:00:00:04"]);
    }
}
