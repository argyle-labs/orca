use std::collections::HashMap;
use std::net::IpAddr;

use contract::api::HealthState;

use crate::{
    TopologyEdge, TopologyEdgeKind, TopologyLink, TopologyNode, TopologyNodeKind, TopologyResource,
};

#[derive(Debug, Clone, Default)]
pub struct WorkloadFact {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub member: bool,
    pub status: HealthState,
    pub findings: u32,
    pub addresses: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RouteFact {
    pub workload: String,
    pub name: String,
    pub lan: Option<String>,
    pub status: HealthState,
    pub findings: u32,
}

#[derive(Debug, Clone, Default)]
pub struct NetworkFact {
    pub id: String,
    pub name: String,
    pub vlan: Option<u16>,
    pub subnet: Option<String>,
    pub status: HealthState,
    pub findings: u32,
}

#[derive(Debug, Clone, Default)]
pub struct DeviceFact {
    pub id: String,
    pub name: String,
    pub ip: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ShareFact {
    pub id: String,
    pub name: String,
    pub hosts: Vec<String>,
    pub addresses: Vec<String>,
    pub status: HealthState,
    pub findings: u32,
}

#[derive(Debug, Clone, Default)]
pub struct EndpointFact {
    pub id: String,
    pub name: String,
    pub host: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GraphFacts {
    pub workloads: Vec<WorkloadFact>,
    pub routes: Vec<RouteFact>,
    pub networks: Vec<NetworkFact>,
    pub devices: Vec<DeviceFact>,
    pub shares: Vec<ShareFact>,
    pub endpoints: Vec<EndpointFact>,
}

fn node_id(kind: TopologyNodeKind, id: &str) -> String {
    let prefix = match kind {
        TopologyNodeKind::System | TopologyNodeKind::Workload => "workload",
        TopologyNodeKind::Route => "route",
        TopologyNodeKind::Network => "network",
        TopologyNodeKind::Device => "device",
        TopologyNodeKind::Share => "share",
        TopologyNodeKind::Endpoint => "endpoint",
        TopologyNodeKind::Unknown => "unknown",
    };
    format!("{prefix}:{id}")
}

const fn edge(kind: TopologyEdgeKind, to: String) -> TopologyEdge {
    TopologyEdge { kind, to }
}

fn link(resource: TopologyResource, id: &str) -> TopologyLink {
    TopologyLink {
        resource,
        id: id.to_owned(),
    }
}

fn within(subnet: &str, address: &str) -> bool {
    let Some((base, bits)) = subnet.split_once('/') else {
        return false;
    };
    let (Ok(base), Ok(bits), Ok(address)) = (
        base.parse::<IpAddr>(),
        bits.parse::<u32>(),
        address.parse::<IpAddr>(),
    ) else {
        return false;
    };
    match (base, address) {
        (IpAddr::V4(base), IpAddr::V4(address)) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            u32::from(base) & mask == u32::from(address) & mask
        }
        (IpAddr::V6(base), IpAddr::V6(address)) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            u128::from(base) & mask == u128::from(address) & mask
        }
        _ => false,
    }
}

fn networks_of<'a>(
    networks: &[NetworkFact],
    addresses: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let addresses: Vec<&str> = addresses.collect();
    networks
        .iter()
        .filter(|n| {
            n.subnet
                .as_deref()
                .is_some_and(|subnet| addresses.iter().any(|a| within(subnet, a)))
        })
        .map(|n| n.id.clone())
        .collect()
}

fn network_edges(networks: &[String]) -> impl Iterator<Item = TopologyEdge> + '_ {
    networks.iter().map(|n| {
        edge(
            TopologyEdgeKind::OnNetwork,
            node_id(TopologyNodeKind::Network, n),
        )
    })
}

fn system_of(workloads: &HashMap<&str, &WorkloadFact>, id: &str) -> Option<String> {
    let mut current = workloads.get(id).copied();
    let mut hops = 0;
    while let Some(workload) = current {
        if workload.member {
            return Some(workload.id.clone());
        }
        hops += 1;
        if hops > workloads.len() {
            return None;
        }
        current = workload
            .parent
            .as_deref()
            .and_then(|p| workloads.get(p).copied());
    }
    None
}

fn workload_nodes(
    sources: &GraphFacts,
    by_id: &HashMap<&str, &WorkloadFact>,
    lan_of: &HashMap<&str, &str>,
) -> Vec<TopologyNode> {
    sources
        .workloads
        .iter()
        .map(|workload| {
            let kind = if workload.member {
                TopologyNodeKind::System
            } else {
                TopologyNodeKind::Workload
            };
            let networks = networks_of(
                &sources.networks,
                workload
                    .addresses
                    .iter()
                    .map(String::as_str)
                    .chain(lan_of.get(workload.id.as_str()).copied()),
            );
            let mut edges: Vec<TopologyEdge> = workload
                .parent
                .iter()
                .filter(|p| by_id.contains_key(p.as_str()))
                .map(|p| {
                    edge(
                        TopologyEdgeKind::RunsOn,
                        node_id(TopologyNodeKind::Workload, p),
                    )
                })
                .collect();
            edges.extend(network_edges(&networks));
            if workload.member {
                edges.extend(
                    sources
                        .shares
                        .iter()
                        .filter(|s| s.hosts.contains(&workload.name))
                        .map(|s| {
                            edge(
                                TopologyEdgeKind::Mounts,
                                node_id(TopologyNodeKind::Share, &s.id),
                            )
                        }),
                );
            }
            TopologyNode {
                id: node_id(kind, &workload.id),
                kind,
                name: workload.name.clone(),
                status: workload.status,
                findings: workload.findings,
                system: system_of(by_id, &workload.id),
                networks,
                vlan: None,
                link: Some(link(TopologyResource::Workloads, &workload.id)),
                edges,
            }
        })
        .collect()
}

fn route_nodes(sources: &GraphFacts, by_id: &HashMap<&str, &WorkloadFact>) -> Vec<TopologyNode> {
    sources
        .routes
        .iter()
        .map(|route| {
            let networks = networks_of(&sources.networks, route.lan.as_deref().into_iter());
            let mut edges = vec![edge(
                TopologyEdgeKind::Publishes,
                node_id(TopologyNodeKind::Workload, &route.workload),
            )];
            edges.extend(network_edges(&networks));
            TopologyNode {
                id: node_id(TopologyNodeKind::Route, &route.workload),
                kind: TopologyNodeKind::Route,
                name: route.name.clone(),
                status: route.status,
                findings: route.findings,
                system: system_of(by_id, &route.workload),
                networks,
                vlan: None,
                link: Some(link(TopologyResource::Routes, &route.workload)),
                edges,
            }
        })
        .collect()
}

fn network_nodes(sources: &GraphFacts) -> Vec<TopologyNode> {
    sources
        .networks
        .iter()
        .map(|network| TopologyNode {
            id: node_id(TopologyNodeKind::Network, &network.id),
            kind: TopologyNodeKind::Network,
            name: network.name.clone(),
            status: network.status,
            findings: network.findings,
            system: None,
            networks: vec![network.id.clone()],
            vlan: network.vlan,
            link: Some(link(TopologyResource::Networks, &network.id)),
            edges: Vec::new(),
        })
        .collect()
}

fn device_nodes(sources: &GraphFacts) -> Vec<TopologyNode> {
    sources
        .devices
        .iter()
        .map(|device| {
            let networks = networks_of(&sources.networks, device.ip.as_deref().into_iter());
            TopologyNode {
                id: node_id(TopologyNodeKind::Device, &device.id),
                kind: TopologyNodeKind::Device,
                name: device.name.clone(),
                status: HealthState::Unknown,
                findings: 0,
                system: None,
                edges: network_edges(&networks).collect(),
                networks,
                vlan: None,
                link: Some(link(TopologyResource::Devices, &device.id)),
            }
        })
        .collect()
}

fn share_nodes(sources: &GraphFacts) -> Vec<TopologyNode> {
    sources
        .shares
        .iter()
        .map(|share| {
            let networks = networks_of(
                &sources.networks,
                share.addresses.iter().map(String::as_str),
            );
            TopologyNode {
                id: node_id(TopologyNodeKind::Share, &share.id),
                kind: TopologyNodeKind::Share,
                name: share.name.clone(),
                status: share.status,
                findings: share.findings,
                system: None,
                edges: network_edges(&networks).collect(),
                networks,
                vlan: None,
                link: Some(link(TopologyResource::Shares, &share.id)),
            }
        })
        .collect()
}

fn endpoint_nodes(
    sources: &GraphFacts,
    by_id: &HashMap<&str, &WorkloadFact>,
    by_name: &HashMap<&str, &WorkloadFact>,
) -> Vec<TopologyNode> {
    sources
        .endpoints
        .iter()
        .map(|endpoint| {
            let host = endpoint
                .host
                .as_deref()
                .and_then(|h| by_name.get(h).or_else(|| by_id.get(h).filter(|w| w.member)));
            TopologyNode {
                id: node_id(TopologyNodeKind::Endpoint, &endpoint.id),
                kind: TopologyNodeKind::Endpoint,
                name: endpoint.name.clone(),
                status: HealthState::Unknown,
                findings: 0,
                system: host.map(|w| w.id.clone()),
                networks: Vec::new(),
                vlan: None,
                link: None,
                edges: host
                    .map(|w| {
                        edge(
                            TopologyEdgeKind::Serves,
                            node_id(TopologyNodeKind::Workload, &w.id),
                        )
                    })
                    .into_iter()
                    .collect(),
            }
        })
        .collect()
}

#[must_use]
pub fn graph(sources: &GraphFacts) -> Vec<TopologyNode> {
    let by_id: HashMap<&str, &WorkloadFact> = sources
        .workloads
        .iter()
        .map(|w| (w.id.as_str(), w))
        .collect();
    let by_name: HashMap<&str, &WorkloadFact> = sources
        .workloads
        .iter()
        .filter(|w| w.member)
        .map(|w| (w.name.as_str(), w))
        .collect();
    let lan_of: HashMap<&str, &str> = sources
        .routes
        .iter()
        .filter_map(|r| r.lan.as_deref().map(|lan| (r.workload.as_str(), lan)))
        .collect();
    workload_nodes(sources, &by_id, &lan_of)
        .into_iter()
        .chain(route_nodes(sources, &by_id))
        .chain(network_nodes(sources))
        .chain(device_nodes(sources))
        .chain(share_nodes(sources))
        .chain(endpoint_nodes(sources, &by_id, &by_name))
        .collect()
}

#[cfg(test)]
pub(crate) fn contains(subnet: &str, address: &str) -> bool {
    within(subnet, address)
}
