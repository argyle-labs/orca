use std::net::IpAddr;

use contract::network::{
    PeerKind, ResolvedTrafficRule, TrafficRule, TrafficRuleKind, TrafficRulePeer,
};
use db::ports::MeshSidePort;

use crate::admission::{AdmittedPeers, admitted_peers};

pub const MAX_ALLOWED_PEERS: usize = 4096;

#[orca::object(
    eq,
    description = "The firewall this system wants on its mesh and raft ports: only `allow` reaches `ports` on `listen`."
)]
pub struct MeshFirewallIntent {
    pub ports: Vec<u16>,
    pub listen: Vec<IpAddr>,
    pub allow: Vec<IpAddr>,
}

#[must_use]
pub fn intent_for(
    peers: &AdmittedPeers,
    mut listen: Vec<IpAddr>,
    mesh_port: u16,
) -> MeshFirewallIntent {
    listen.sort_unstable();
    listen.dedup();
    let mut allow: Vec<IpAddr> = peers.addrs().filter(|ip| !listen.contains(ip)).collect();
    allow.sort_unstable();
    allow.dedup();
    MeshFirewallIntent {
        ports: vec![mesh_port, MeshSidePort::Raft.beside(mesh_port)],
        listen,
        allow,
    }
}

#[must_use]
pub fn intent() -> MeshFirewallIntent {
    intent_for(
        &admitted_peers(),
        crate::mesh_listener::bound_addrs(),
        db::ports::mesh_port(),
    )
}

fn strings(addrs: &[IpAddr]) -> Vec<String> {
    addrs.iter().map(ToString::to_string).collect()
}

#[must_use]
pub fn router_rules(intent: &MeshFirewallIntent, system: &str) -> [ResolvedTrafficRule; 2] {
    let to = TrafficRulePeer {
        kind: PeerKind::Workload,
        name: Some(system.to_owned()),
        id: None,
    };
    let rule = |name: String, kind, from| TrafficRule {
        name,
        kind,
        from,
        to: to.clone(),
        ports: intent.ports.clone(),
    };
    [
        ResolvedTrafficRule {
            rule: rule(
                format!("orca-mesh-allow-{system}"),
                TrafficRuleKind::Allow,
                TrafficRulePeer {
                    kind: PeerKind::Network,
                    name: Some("orca-mesh-peers".to_owned()),
                    id: None,
                },
            ),
            from_addresses: strings(&intent.allow),
            to_addresses: strings(&intent.listen),
        },
        ResolvedTrafficRule {
            rule: rule(
                format!("orca-mesh-deny-{system}"),
                TrafficRuleKind::Deny,
                TrafficRulePeer {
                    kind: PeerKind::Internet,
                    name: None,
                    id: None,
                },
            ),
            from_addresses: Vec::new(),
            to_addresses: strings(&intent.listen),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_intent_is_generated_from_the_roster() {
        let peers = AdmittedPeers::from_roster([
            "10.0.0.7".parse().unwrap(),
            "10.0.0.5".parse().unwrap(),
            "10.0.0.2".parse().unwrap(),
        ]);
        let intent = intent_for(&peers, vec!["10.0.0.2".parse().unwrap()], 12000);
        assert_eq!(intent.ports, [12000, 12003]);
        assert_eq!(intent.listen, vec!["10.0.0.2".parse::<IpAddr>().unwrap()]);
        assert_eq!(
            intent.allow,
            vec![
                "10.0.0.5".parse::<IpAddr>().unwrap(),
                "10.0.0.7".parse::<IpAddr>().unwrap()
            ]
        );
        let [allow, deny] = router_rules(&intent, "nas");
        assert_eq!(allow.rule.kind, TrafficRuleKind::Allow);
        assert_eq!(allow.rule.ports, intent.ports);
        assert_eq!(deny.rule.ports, intent.ports);
        assert_eq!(allow.from_addresses, vec!["10.0.0.5", "10.0.0.7"]);
        assert_eq!(deny.rule.kind, TrafficRuleKind::Deny);
        assert!(deny.from_addresses.is_empty());
        assert_eq!(deny.to_addresses, vec!["10.0.0.2"]);
    }
}
