use contract::api::HealthState;

use crate::graph::contains;
use crate::{
    DeviceFact, EndpointFact, GraphFacts, NetworkFact, RouteFact, ShareFact, TopologyEdgeKind,
    TopologyNode, TopologyNodeKind, TopologyResource, WorkloadFact, graph, on_network, on_system,
};

fn fleet() -> GraphFacts {
    GraphFacts {
        workloads: vec![
            WorkloadFact {
                id: "thor".into(),
                name: "thor".into(),
                member: true,
                status: HealthState::Ok,
                addresses: vec!["10.0.20.5".into()],
                ..WorkloadFact::default()
            },
            WorkloadFact {
                id: "freyr".into(),
                name: "freyr".into(),
                parent: Some("thor".into()),
                status: HealthState::Degraded,
                findings: 2,
                ..WorkloadFact::default()
            },
            WorkloadFact {
                id: "plex".into(),
                name: "plex".into(),
                parent: Some("freyr".into()),
                ..WorkloadFact::default()
            },
        ],
        routes: vec![RouteFact {
            workload: "plex".into(),
            name: "plex.home.example".into(),
            lan: Some("10.0.30.9".into()),
            status: HealthState::Ok,
            findings: 1,
        }],
        networks: vec![
            NetworkFact {
                id: "servers".into(),
                name: "servers".into(),
                vlan: Some(20),
                subnet: Some("10.0.20.0/24".into()),
                ..NetworkFact::default()
            },
            NetworkFact {
                id: "media".into(),
                name: "media".into(),
                vlan: Some(30),
                subnet: Some("10.0.30.0/24".into()),
                ..NetworkFact::default()
            },
        ],
        devices: vec![DeviceFact {
            id: "switch".into(),
            name: "core switch".into(),
            ip: Some("10.0.20.2".into()),
        }],
        shares: vec![ShareFact {
            id: "media-share".into(),
            name: "media".into(),
            hosts: vec!["thor".into()],
            ..ShareFact::default()
        }],
        endpoints: vec![EndpointFact {
            id: "ollama".into(),
            name: "ollama".into(),
            host: Some("thor".into()),
        }],
    }
}

fn node<'a>(nodes: &'a [TopologyNode], id: &str) -> &'a TopologyNode {
    nodes.iter().find(|n| n.id == id).expect("node present")
}

fn has_edge(node: &TopologyNode, kind: TopologyEdgeKind, to: &str) -> bool {
    node.edges.iter().any(|e| e.kind == kind && e.to == to)
}

#[test]
fn every_source_becomes_a_node() {
    let nodes = graph(&fleet());
    assert_eq!(nodes.len(), 9);
    assert_eq!(node(&nodes, "workload:thor").kind, TopologyNodeKind::System);
    assert_eq!(
        node(&nodes, "workload:plex").kind,
        TopologyNodeKind::Workload
    );
    assert_eq!(node(&nodes, "network:media").vlan, Some(30));
}

#[test]
fn workloads_run_on_their_parent_and_belong_to_the_nearest_system() {
    let nodes = graph(&fleet());
    let plex = node(&nodes, "workload:plex");
    assert!(has_edge(plex, TopologyEdgeKind::RunsOn, "workload:freyr"));
    assert_eq!(plex.system.as_deref(), Some("thor"));
    assert_eq!(
        node(&nodes, "workload:thor").system.as_deref(),
        Some("thor")
    );
}

#[test]
fn addresses_place_nodes_on_networks() {
    let nodes = graph(&fleet());
    assert_eq!(node(&nodes, "workload:thor").networks, vec!["servers"]);
    assert_eq!(node(&nodes, "workload:plex").networks, vec!["media"]);
    assert!(has_edge(
        node(&nodes, "device:switch"),
        TopologyEdgeKind::OnNetwork,
        "network:servers"
    ));
}

#[test]
fn routes_shares_and_endpoints_link_to_their_owners() {
    let nodes = graph(&fleet());
    let route = node(&nodes, "route:plex");
    assert!(has_edge(
        route,
        TopologyEdgeKind::Publishes,
        "workload:plex"
    ));
    assert_eq!(route.findings, 1);
    assert_eq!(
        route.link.as_ref().map(|l| (l.resource, l.id.as_str())),
        Some((TopologyResource::Routes, "plex"))
    );
    assert!(has_edge(
        node(&nodes, "workload:thor"),
        TopologyEdgeKind::Mounts,
        "share:media-share"
    ));
    assert!(has_edge(
        node(&nodes, "endpoint:ollama"),
        TopologyEdgeKind::Serves,
        "workload:thor"
    ));
}

#[test]
fn status_and_findings_come_from_the_source() {
    let nodes = graph(&fleet());
    let freyr = node(&nodes, "workload:freyr");
    assert_eq!(freyr.status, HealthState::Degraded);
    assert_eq!(freyr.findings, 2);
}

#[test]
fn filters_select_by_system_and_network() {
    let nodes = graph(&fleet());
    let on_thor: Vec<&str> = nodes
        .iter()
        .filter(|n| on_system(n, "thor"))
        .map(|n| n.id.as_str())
        .collect();
    assert!(on_thor.contains(&"workload:plex"));
    assert!(on_thor.contains(&"endpoint:ollama"));
    assert!(!on_thor.contains(&"device:switch"));
    let on_media: Vec<&str> = nodes
        .iter()
        .filter(|n| on_network(n, "media"))
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(
        on_media,
        vec!["workload:plex", "route:plex", "network:media"]
    );
}

#[test]
fn a_parent_cycle_does_not_hang() {
    let sources = GraphFacts {
        workloads: vec![
            WorkloadFact {
                id: "a".into(),
                parent: Some("b".into()),
                ..WorkloadFact::default()
            },
            WorkloadFact {
                id: "b".into(),
                parent: Some("a".into()),
                ..WorkloadFact::default()
            },
        ],
        ..GraphFacts::default()
    };
    assert!(graph(&sources).iter().all(|n| n.system.is_none()));
}

#[test]
fn subnets_match_v4_and_v6() {
    assert!(contains("10.0.20.0/24", "10.0.20.200"));
    assert!(!contains("10.0.20.0/24", "10.0.21.1"));
    assert!(contains("0.0.0.0/0", "10.0.1.1"));
    assert!(contains("fd00::/8", "fd00::1"));
    assert!(!contains("10.0.20.0/24", "plex.local"));
}
