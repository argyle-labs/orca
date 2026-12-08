//! Which members carry the network: root declares `gateway` in
//! `/etc/orca/member-classes` on a gateway and `gateway-host` on the machine
//! that hosts one, each member reports its classes in its facts, and every
//! member keeps what its peers last reported. No power action reaches a
//! gateway or a system hosting one, and a system whose classes are unknown is
//! treated as one.

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub const GATEWAY_CLASS: &str = "gateway";
pub const GATEWAY_HOST_CLASS: &str = "gateway-host";
const FACTS_PREFIX: &str = "mesh.power.facts.";
const MAX_CLASSES: usize = 16;
const MAX_MACS: usize = 64;

/// What the guard needs to know about a member.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerFacts {
    /// `None` when the member could not say: no class file, or one orca does
    /// not trust.
    pub classes: Option<Vec<String>>,
    /// Its own interface MACs.
    pub macs: Vec<String>,
    /// MACs of the guests it hosts.
    pub claim_macs: Vec<String>,
    /// A MAC list was cut to the cap, so a match may have been dropped.
    pub truncated: bool,
}

impl PowerFacts {
    pub fn from_topology(t: &crate::system::TopologyFacts) -> Self {
        Self {
            classes: t.member_classes.clone(),
            macs: t.macs.clone(),
            claim_macs: t.claims.iter().flat_map(|c| c.macs.clone()).collect(),
            truncated: false,
        }
    }

    fn has(&self, class: &str) -> bool {
        self.classes.iter().flatten().any(|c| c == class)
    }

    fn capped(mut self) -> Self {
        if self.classes.as_ref().is_some_and(|c| c.len() > MAX_CLASSES) {
            self.classes = None;
        }
        if self.macs.len() > MAX_MACS || self.claim_macs.len() > MAX_MACS {
            self.truncated = true;
        }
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
    if target.classes.is_none() {
        return Verdict::Unknown;
    }
    if target.has(GATEWAY_CLASS) {
        return Verdict::Gateway;
    }
    if target.has(GATEWAY_HOST_CLASS) {
        return Verdict::HostsGateway(GATEWAY_HOST_CLASS.to_string());
    }
    let hosts = |member: &PowerFacts| {
        member
            .macs
            .iter()
            .any(|m| target.claim_macs.iter().any(|c| same_mac(m, c)))
    };
    let hosts_unknown = known
        .iter()
        .filter(|(id, f)| f.classes.is_none() && !id.eq_ignore_ascii_case(target_id))
        .any(|(_, f)| hosts(f));
    if hosts_unknown {
        return Verdict::Unknown;
    }
    for (id, gw) in known.iter().filter(|(_, f)| f.has(GATEWAY_CLASS)) {
        let hosted = gw
            .macs
            .iter()
            .any(|m| target.claim_macs.iter().any(|c| same_mac(m, c)));
        if hosted {
            return Verdict::HostsGateway(id.clone());
        }
        if target.truncated || gw.truncated {
            return Verdict::Unknown;
        }
    }
    Verdict::Clear
}

fn detail(target_id: &str, verdict: &Verdict) -> Option<String> {
    Some(match verdict {
        Verdict::Clear => return None,
        Verdict::Gateway => format!("system {target_id} is a network gateway"),
        Verdict::HostsGateway(gw) => format!("system {target_id} hosts a network gateway ({gw})"),
        Verdict::Unknown => {
            format!("orca does not know whether system {target_id} is or hosts a network gateway")
        }
    })
}

/// The caller learns only that the system is off limits; why goes to the log.
pub fn refusal(target_id: &str, verdict: &Verdict) -> Option<contract::OrcaError> {
    let why = detail(target_id, verdict)?;
    tracing::warn!(target: "audit", system = %target_id, detail = %why, "power refused: gateway guard");
    Some(
        contract::OrcaError::conflict(
            "orca does not change the power state of this system (power.gateway)",
        )
        .with_code("power.gateway"),
    )
}

/// Classes declared in `path`. An empty file declares none; a missing file is
/// unknown when the platform requires one, and an untrusted file is always
/// unknown.
#[cfg(unix)]
pub fn classes_at(path: &str, required: bool) -> Option<Vec<String>> {
    if std::fs::symlink_metadata(path).is_err() {
        if required {
            tracing::warn!("[power] {path} is missing; this member's classes are unknown");
            return None;
        }
        return Some(Vec::new());
    }
    let classes = crate::cron::load_root_owned_list(path)
        .inspect_err(|e| tracing::warn!("[power] member classes unknown: {e}"))
        .ok()?;
    if classes.len() > MAX_CLASSES {
        tracing::warn!(
            "[power] {path} declares more than {MAX_CLASSES} classes; treated as unknown"
        );
        return None;
    }
    Some(classes)
}

/// macOS's `/etc` is a symlink into `/private/etc`, which the root-owned
/// check refuses to follow, so the real path is read there.
pub fn classes_path() -> &'static str {
    if cfg!(target_os = "macos") {
        "/private/etc/orca/member-classes"
    } else {
        super::grants::MEMBER_CLASSES_PATH
    }
}

/// This member's root-declared classes; `None` when they cannot be known.
#[cfg(unix)]
pub fn own_classes() -> Option<Vec<String>> {
    classes_at(
        super::grants::MEMBER_CLASSES_PATH,
        cfg!(target_os = "linux"),
    )
}

#[cfg(not(unix))]
pub fn own_classes() -> Option<Vec<String>> {
    Some(Vec::new())
}

pub fn own_facts() -> PowerFacts {
    let mut topo = crate::system::TopologyFacts::from(&*crate::system_info::current_or_collect());
    topo.member_classes = own_classes();
    PowerFacts::from_topology(&topo).capped()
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

/// Marks a peer's classes unknown, keeping the MACs on record so it still
/// counts for hosting matches.
pub fn mark_unknown(peer_id: &str) -> Result<()> {
    let mut facts = peers()?
        .into_iter()
        .find(|(id, _)| id == peer_id)
        .map(|(_, f)| f)
        .unwrap_or_default();
    facts.classes = None;
    record_peer(peer_id, facts)
}

/// A record that does not parse is logged and read as a member whose classes
/// are unknown.
pub fn peers() -> Result<Vec<(String, PowerFacts)>> {
    let rows = db::pool::with_pooled_or_open(|conn| db::settings::list_prefix(conn, FACTS_PREFIX))?;
    Ok(rows
        .into_iter()
        .filter_map(|(k, v)| {
            let id = k.strip_prefix(FACTS_PREFIX)?.to_string();
            let facts = serde_json::from_str(&v).unwrap_or_else(|e| {
                tracing::warn!("[power] gateway facts for {id} do not parse: {e}");
                PowerFacts::default()
            });
            Some((id, facts))
        })
        .collect())
}

/// Every member's facts on record plus this one's.
pub fn known(own_id: &str) -> Result<Vec<(String, PowerFacts)>> {
    let mut all: Vec<_> = peers()?
        .into_iter()
        .filter(|(id, _)| !id.eq_ignore_ascii_case(own_id))
        .collect();
    all.push((own_id.to_string(), own_facts()));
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
            classes: Some(classes.iter().map(|s| s.to_string()).collect()),
            macs: macs.iter().map(|s| s.to_string()).collect(),
            claim_macs: claims.iter().map(|s| s.to_string()).collect(),
            truncated: false,
        }
    }

    #[test]
    fn a_host_declaring_gateway_host_refuses_without_the_gateway_on_record() {
        let known = vec![("loki".to_string(), facts(&["gateway-host"], &[], &[]))];
        assert!(matches!(verdict("loki", &known), Verdict::HostsGateway(_)));
    }

    #[test]
    fn unknown_classes_are_recorded_and_refused_as_unknown() {
        let facts = PowerFacts {
            classes: None,
            ..PowerFacts::default()
        };
        let wire = serde_json::to_string(&facts).unwrap();
        let back: PowerFacts = serde_json::from_str(&wire).unwrap();
        assert_eq!(back.classes, None);
        assert_eq!(verdict("p", &[("p".into(), back)]), Verdict::Unknown);
        let legacy: PowerFacts = serde_json::from_str("{}").unwrap();
        assert_eq!(verdict("p", &[("p".into(), legacy)]), Verdict::Unknown);
    }

    #[cfg(unix)]
    #[test]
    fn missing_untrusted_and_empty_class_files() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("member-classes");
        let missing = missing.to_str().unwrap();
        assert_eq!(classes_at(missing, true), None);
        assert_eq!(classes_at(missing, false), Some(Vec::new()));
        std::fs::write(missing, "gateway\n").unwrap();
        assert_eq!(classes_at(missing, true), None, "not root-owned");
        let topo = crate::system::TopologyFacts {
            member_classes: classes_at(missing, true),
            ..Default::default()
        };
        let reported = serde_json::to_value(&topo).unwrap();
        assert!(reported.get("memberClasses").is_none());
        let peer_view = PowerFacts::from_topology(&serde_json::from_value(reported).unwrap());
        assert_eq!(verdict("p", &[("p".into(), peer_view)]), Verdict::Unknown);
    }

    #[test]
    fn too_many_classes_read_as_unknown_never_truncated() {
        let many: Vec<String> = (0..=MAX_CLASSES).map(|i| format!("c{i}")).collect();
        let f = PowerFacts {
            classes: Some(many),
            ..PowerFacts::default()
        }
        .capped();
        assert_eq!(f.classes, None);
        assert_eq!(verdict("p", &[("p".into(), f)]), Verdict::Unknown);
    }

    #[test]
    fn hosting_a_member_whose_classes_are_unknown_is_unknown() {
        let known = vec![
            (
                "guest".to_string(),
                PowerFacts {
                    classes: None,
                    macs: vec!["bc:24:11:00:00:05".into()],
                    ..PowerFacts::default()
                },
            ),
            ("host".to_string(), facts(&[], &[], &["BC:24:11:00:00:05"])),
            ("other".to_string(), facts(&[], &[], &["bc:24:11:00:00:06"])),
        ];
        assert_eq!(verdict("host", &known), Verdict::Unknown);
        assert_eq!(verdict("other", &known), Verdict::Clear);
    }

    #[test]
    fn an_unparseable_record_is_kept_as_unknown_and_marking_keeps_macs() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("g.db"), || {
            db::pool::with_pooled_or_open(|c| {
                db::settings::set(c, &format!("{FACTS_PREFIX}bad"), "{not json")
            })
            .unwrap();
            let all = peers().unwrap();
            assert_eq!(verdict("bad", &all), Verdict::Unknown);
            record_peer("p", facts(&[], &["00:1b:21:00:00:01"], &[])).unwrap();
            mark_unknown("p").unwrap();
            let (_, p) = peers()
                .unwrap()
                .into_iter()
                .find(|(id, _)| id == "p")
                .unwrap();
            assert_eq!(p.classes, None);
            assert_eq!(p.macs, ["00:1b:21:00:00:01"]);
        });
    }

    #[test]
    fn macos_reads_the_real_path_behind_the_etc_symlink() {
        if cfg!(target_os = "macos") {
            assert!(classes_path().starts_with("/private/etc/"));
        } else {
            assert_eq!(classes_path(), crate::power::grants::MEMBER_CLASSES_PATH);
        }
    }

    #[test]
    fn an_empty_class_list_is_explicitly_none() {
        let known = vec![("p".to_string(), facts(&[], &[], &[]))];
        assert_eq!(verdict("p", &known), Verdict::Clear);
    }

    #[test]
    fn a_truncated_mac_list_refuses_rather_than_risk_a_dropped_match() {
        let claims: Vec<String> = (0..MAX_MACS + 1)
            .map(|i| format!("00:1b:21:00:{:02x}:{:02x}", i / 256, i % 256))
            .collect();
        let host = PowerFacts {
            claim_macs: claims,
            ..facts(&[], &[], &[])
        }
        .capped();
        assert!(host.truncated);
        let known = vec![
            (
                "gw".to_string(),
                facts(&["gateway"], &["00:1b:21:99:99:99"], &[]),
            ),
            ("host".to_string(), host),
        ];
        assert_eq!(verdict("host", &known), Verdict::Unknown);
        let clear = vec![("host".to_string(), facts(&[], &[], &[]))];
        assert_eq!(verdict("host", &clear), Verdict::Clear);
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
        assert!(!err.message.contains("ghost"));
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
