use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use utils::sync::RwLockExt;

#[derive(Debug, Default)]
pub struct RosterFacts {
    pub last_roll: Option<system::fleet::RollStatus>,
    pub remediation: Option<system::remediation::RemediationPolicy>,
    pub asleep_since: HashMap<String, i64>,
    pub wake_macs: HashMap<String, Vec<String>>,
    pub leaf: Option<pki::leaf::LeafCertState>,
}

static CURRENT: RwLock<Option<Arc<RosterFacts>>> = RwLock::new(None);

#[must_use]
pub fn current() -> Arc<RosterFacts> {
    CURRENT.read_now().clone().unwrap_or_default()
}

pub fn refresh() {
    let facts = RosterFacts {
        last_roll: system::fleet::last_roll(),
        remediation: ::db::pool::with_read_pooled_or_open(system::remediation::policy).ok(),
        asleep_since: crate::power_state::all_asleep_since().unwrap_or_default(),
        wake_macs: crate::power_state::all_wake_macs().unwrap_or_default(),
        leaf: crate::cert_rotation::leaf_state(),
    };
    *CURRENT.write_now() = Some(Arc::new(facts));
}

pub fn spawn_refresh() {
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "mesh.roster.facts",
            initial_delay: std::time::Duration::ZERO,
            interval: REFRESH_INTERVAL,
            record: system::periodic::Record::Every,
        },
        system::periodic::boxed(|| async {
            tokio::task::spawn_blocking(refresh).await?;
            Ok(())
        }),
    ));
}

const REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
