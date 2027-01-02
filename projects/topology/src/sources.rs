use std::collections::HashMap;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::Health;
use contract::resource::ResourceStore;
use orca_inventory::device::OrcaDevice;
use orca_inventory::workload::Workload;
use system_services::networks::NetworkItem;
use system_services::routes::WorkloadRoute;
use system_services::service_endpoint;
use system_storage::shares::ShareItem;

use crate::graph::{
    DeviceFact, EndpointFact, GraphFacts, NetworkFact, RouteFact, ShareFact, WorkloadFact,
};

pub(crate) const TABLES: &[&str] = &[
    "mesh_peers",
    "endpoints",
    "service_endpoints",
    "shares",
    system_storage::mounts::TABLE,
];

fn findings(health: &Health) -> u32 {
    u32::try_from(health.findings.len()).unwrap_or(u32::MAX)
}

async fn items<T: ResourceStore<T>>(ctx: &ToolCtx) -> Result<Vec<T>> {
    Ok(T::all(ctx).await?.0)
}

fn workload(w: Workload) -> WorkloadFact {
    WorkloadFact {
        id: w.id.0.as_str().to_owned(),
        parent: w.parent.map(|p| p.0.as_str().to_owned()),
        member: w.member,
        status: w.health.state,
        findings: findings(&w.health),
        addresses: w.routes.enabled().map(|r| r.value.clone()).collect(),
        name: w.name,
    }
}

fn route(r: WorkloadRoute) -> RouteFact {
    RouteFact {
        workload: r.target.as_str().to_owned(),
        name: r
            .fqdn
            .or(r.public)
            .or(r.tailnet)
            .unwrap_or_else(|| r.target.as_str().to_owned()),
        lan: r.lan,
        status: r.health.state,
        findings: findings(&r.health),
    }
}

fn network(n: NetworkItem) -> NetworkFact {
    NetworkFact {
        id: n.id.as_str().to_owned(),
        status: n.health.state,
        findings: findings(&n.health),
        vlan: n.network.vlan,
        subnet: n.network.subnet,
        name: n.network.name,
    }
}

fn device(d: OrcaDevice) -> DeviceFact {
    DeviceFact {
        id: d.id.as_str().to_owned(),
        name: d.name,
        ip: d.ip,
    }
}

fn share(s: ShareItem) -> ShareFact {
    ShareFact {
        id: s.id.as_str().to_owned(),
        hosts: s
            .mounts
            .iter()
            .filter(|m| m.enabled)
            .map(|m| m.host.clone())
            .collect(),
        addresses: s.routes.enabled().map(|r| r.value.clone()).collect(),
        status: s.health.state,
        findings: findings(&s.health),
        name: s.name,
    }
}

fn endpoints() -> Result<Vec<EndpointFact>> {
    let hosts: HashMap<String, String> = service_endpoint::instances()?
        .into_iter()
        .map(|i| (i.id, i.host))
        .collect();
    Ok(service_endpoint::list(None)?
        .into_iter()
        .map(|e| EndpointFact {
            host: hosts.get(&e.instance_id).cloned(),
            name: e.label.unwrap_or(e.url),
            id: e.id,
        })
        .collect())
}

pub(crate) async fn load(ctx: &ToolCtx) -> Result<GraphFacts> {
    Ok(GraphFacts {
        workloads: items::<Workload>(ctx)
            .await?
            .into_iter()
            .map(workload)
            .collect(),
        routes: items::<WorkloadRoute>(ctx)
            .await?
            .into_iter()
            .map(route)
            .collect(),
        networks: items::<NetworkItem>(ctx)
            .await?
            .into_iter()
            .map(network)
            .collect(),
        devices: items::<OrcaDevice>(ctx)
            .await?
            .into_iter()
            .map(device)
            .collect(),
        shares: items::<ShareItem>(ctx)
            .await?
            .into_iter()
            .map(share)
            .collect(),
        endpoints: endpoints()?,
    })
}
