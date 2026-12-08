//! Which members carry the network: root declares `gateway` in
//! `/etc/orca/member-classes`, each member reports its classes in its facts,
//! and every member keeps what its peers last reported. No power action reaches
//! a gateway or a system hosting one, and a system whose classes are unknown is
//! treated as one.

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub const GATEWAY_CLASS: &str = "gateway";
const FACTS_PREFIX: &str = "mesh.power.facts.";
const MAX_CLASSES: usize = 16;
const MAX_MACS: usize = 64;

/// What the guard needs to know about a member.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerFacts {
    pub classes: Vec<String>,
    /// Its own interface MACs.
    pub macs: Vec<String>,
    /// MACs of the guests it hosts.
    pub claim_macs: Vec<String>,
}

impl PowerFacts {
    pub fn from_topology(t: &crate::system::TopologyFacts) -> Self {
        Self {
            classes: t.member_classes.clone(),
            macs: t.macs.clone(),
            claim_macs: t.claims.iter().flat_map(|c| c.macs.clone()).collect(),
        }
    }

    fn is_gateway(&self) -> bool {
        self.classes.iter().any(|c| c == GATEWAY_CLASS)
    }

    fn capped(mut self) -> Self {
        self.classes.truncate(MAX_CLASSES);
        self.macs.truncate(MAX_MACS);
        self.claim_macs.truncate(MAX_MACS);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Clear,
    Gateway,
    /// Hosts the gateway with this id.
    HostsGateway(String),
    Unknown,
}

fn same_mac(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// `known` is every member whose facts are on record, this one included.
pub fn verdict(target_id: &str, known: &[(String, PowerFacts)]) -> Verdict {
    let Some((_, target)) = known
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(target_id))
    else {
        return Verdict::Unknown;
    };
    if target.is_gateway() {
        return Verdict::Gateway;
    }
    for (id, gw) in known.iter().filter(|(_, f)| f.is_gateway()) {
        let hosted = gw
            .macs
            .iter()
            .any(|m| target.claim_macs.iter().any(|c| same_mac(m, c)));
        if hosted {
            return Verdict::HostsGateway(id.clone());
        }
    }
    Verdict::Clear
}

pub fn refusal(target_id: &str, verdict: &Verdict) -> Option<contract::OrcaError> {
    let why = match verdict {
        Verdict::Clear => return None,
        Verdict::Gateway => format!("system {target_id} is a network gateway"),
        Verdict::HostsGateway(gw) => format!("system {target_id} hosts the network gateway {gw}"),
        Verdict::Unknown => format!(
            "orca does not know whether system {target_id} is or hosts a network gateway; \
             it learns that from the system's facts while it is up"
        ),
    };
    Some(
        contract::OrcaError::conflict(format!("{why}; orca does not change its power state"))
            .with_code("power.gateway"),
    )
}

/// This member's root-declared classes. No file means root declared none; a
/// file orca cannot trust is an error, so the guard fails closed.
#[cfg(unix)]
pub fn own_classes() -> Result<Vec<String>> {
    let path = super::grants::MEMBER_CLASSES_PATH;
    if std::fs::symlink_metadata(path).is_err() {
        return Ok(Vec::new());
    }
    crate::cron::load_root_owned_list(path).map_err(|e| anyhow::anyhow!(e))
}

#[cfg(not(unix))]
pub fn own_classes() -> Result<Vec<String>> {
    Ok(Vec::new())
}

pub fn own_facts() -> Result<PowerFacts> {
    let mut topo = crate::system::TopologyFacts::from(&*crate::system_info::current_or_collect());
    topo.member_classes = own_classes()?;
    Ok(PowerFacts::from_topology(&topo))
}

pub fn record_peer(peer_id: &str, facts: PowerFacts) -> Result<()> {
    let json = serde_json::to_string(&facts.capped())?;
    let key = format!("{FACTS_PREFIX}{peer_id}");
    db::pool::with_pooled_or_open(|conn| {
        if db::settings::get(conn, &key)?.as_deref() != Some(json.as_str()) {
            db::settings::set(conn, &key, &json)?;
        }
        Ok(())
    })
}

pub fn peers() -> Result<Vec<(String, PowerFacts)>> {
    let rows = db::pool::with_pooled_or_open(|conn| db::settings::list_prefix(conn, FACTS_PREFIX))?;
    Ok(rows
        .into_iter()
        .filter_map(|(k, v)| {
            let id = k.strip_prefix(FACTS_PREFIX)?.to_string();
            Some((id, serde_json::from_str(&v).ok()?))
        })
        .collect())
}

/// Every member's facts on record plus this one's; an error reading this
/// member's own classes propagates so the guard refuses.
pub fn known(own_id: &str) -> Result<Vec<(String, PowerFacts)>> {
    let mut all: Vec<_> = peers()?
        .into_iter()
        .filter(|(id, _)| !id.eq_ignore_ascii_case(own_id))
        .collect();
    all.push((own_id.to_string(), own_facts()?));
    Ok(all)
}

pub fn check(target_id: &str, own_id: &str) -> Result<()> {
    let verdict = match known(own_id) {
        Ok(known) => verdict(target_id, &known),
        Err(e) => {
            tracing::warn!("[power] gateway guard cannot read member classes: {e:#}");
            Verdict::Unknown
        }
    };
    match refusal(target_id, &verdict) {
        Some(e) => Err(e.into()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(classes: &[&str], macs: &[&str], claims: &[&str]) -> PowerFacts {
        PowerFacts {
            classes: classes.iter().map(|s| s.to_string()).collect(),
            macs: macs.iter().map(|s| s.to_string()).collect(),
            claim_macs: claims.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn a_gateway_refuses_itself() {
        let known = vec![("gw".to_string(), facts(&["gateway"], &[], &[]))];
        assert_eq!(verdict("gw", &known), Verdict::Gateway);
        assert!(refusal("gw", &Verdict::Gateway).is_some());
    }

    #[test]
    fn the_hypervisor_of_the_gateway_is_refused() {
        let known = vec![
            (
                "router".to_string(),
                facts(&["gateway"], &["BC:24:11:00:00:01"], &[]),
            ),
            (
                "loki".to_string(),
                facts(&[], &["00:1b:21:00:00:09"], &["bc:24:11:00:00:01"]),
            ),
            ("other".to_string(), facts(&[], &[], &["bc:24:11:00:00:77"])),
        ];
        assert_eq!(
            verdict("loki", &known),
            Verdict::HostsGateway("router".into())
        );
        assert_eq!(verdict("other", &known), Verdict::Clear);
    }

    #[test]
    fn a_macos_origin_with_no_route_table_still_refuses_a_gateway_target() {
        let known = vec![
            ("mac".to_string(), facts(&[], &[], &[])),
            ("gw".to_string(), facts(&["gateway"], &[], &[])),
        ];
        assert_eq!(verdict("gw", &known), Verdict::Gateway);
        assert_eq!(verdict("mac", &known), Verdict::Clear);
    }

    #[test]
    fn a_system_with_no_facts_on_record_fails_closed() {
        assert_eq!(verdict("ghost", &[]), Verdict::Unknown);
        let err = refusal("ghost", &Verdict::Unknown).unwrap();
        assert_eq!(err.code.as_deref(), Some("power.gateway"));
    }

    #[test]
    fn recorded_facts_are_read_back() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("g.db"), || {
            record_peer("p1", facts(&["gateway"], &[], &[])).unwrap();
            let all = peers().unwrap();
            assert_eq!(verdict("p1", &all), Verdict::Gateway);
        });
    }
}
