mod graph;
mod sources;
#[cfg(test)]
mod tests;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{HealthState, Singleton};
use contract::resource::{ChangeFeed, Listed, Resource, ResourceStore, Watchable};
use utils::BoxFuture;

pub use graph::{
    DeviceFact, EndpointFact, GraphFacts, NetworkFact, RouteFact, ShareFact, WorkloadFact, graph,
};

#[orca::object(
    args,
    copy,
    eq,
    ord,
    default,
    rename_all = "snake_case",
    description = "What a topology node stands for."
)]
pub enum TopologyNodeKind {
    System,
    Workload,
    Route,
    Network,
    Device,
    Share,
    Endpoint,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca::object(
    copy,
    eq,
    rename_all = "snake_case",
    description = "How one topology node relates to another."
)]
pub enum TopologyEdgeKind {
    RunsOn,
    Publishes,
    OnNetwork,
    Mounts,
    Serves,
}

#[orca::object(
    copy,
    eq,
    rename_all = "snake_case",
    description = "The v1 resource a topology node opens."
)]
pub enum TopologyResource {
    Workloads,
    Routes,
    Networks,
    Devices,
    Shares,
}

#[orca::object(eq, description = "The resource item a node opens in the UI.")]
pub struct TopologyLink {
    pub resource: TopologyResource,
    pub id: String,
}

#[orca::object(
    eq,
    description = "An edge from this node to another node of the graph."
)]
pub struct TopologyEdge {
    pub kind: TopologyEdgeKind,
    pub to: String,
}

#[orca::object(
    description = "One node of the fleet graph: systems, workloads of every kind, routes, networks, devices, shares and service endpoints, joined from the mesh cache with their edges, status and finding counts.",
    filter(name = TopologyFilter, description = "Which topology nodes a list returns."),
    sort(name = TopologySortKey, description = "What a topology list is ordered by."),
    resource = "topology",
    view(group = Overview, order = 1, plural = "Topology"),
    verbs(list, get, watch),
)]
pub struct TopologyNode {
    #[orca(search)]
    pub id: String,
    #[orca(filter, sort)]
    pub kind: TopologyNodeKind,
    #[orca(sort(default, ci), search)]
    pub name: String,
    #[orca(filter, sort)]
    pub status: HealthState,
    #[orca(sort)]
    pub findings: u32,
    #[orca(
        optional,
        description = "The id of the system workload this node lives on.",
        filter(
            ty = String,
            with = on_system,
            description = "Only nodes on this system workload id, and the system itself."
        )
    )]
    #[schemars(extend("x-orca-ref" = "system"))]
    pub system: Option<String>,
    #[orca(
        default,
        description = "The ids of the networks this node sits on.",
        filter(
            name = network,
            ty = String,
            with = on_network,
            description = "Only nodes on this network id, and the network itself."
        )
    )]
    pub networks: Vec<String>,
    #[orca(optional, description = "The 802.1Q VLAN tag of a network node.")]
    pub vlan: Option<u16>,
    #[orca(optional)]
    pub link: Option<TopologyLink>,
    #[orca(default)]
    pub edges: Vec<TopologyEdge>,
}

fn on_system(node: &TopologyNode, system: &str) -> bool {
    node.system.as_deref() == Some(system)
}

fn on_network(node: &TopologyNode, network: &str) -> bool {
    node.networks.iter().any(|n| n == network)
}

#[orca::object(args, no_default, description = "Address a topology node by id.")]
pub struct TopologyKey {
    #[arg(long)]
    pub id: String,
}

impl Watchable for TopologyNode {
    fn changes() -> Box<dyn ChangeFeed> {
        db::changes::changes(sources::TABLES)
    }
}

impl Resource for TopologyNode {
    type Item = Self;
    type Filter = TopologyFilter;
    type SortKey = TopologySortKey;
    type Store = Self;
    type Key = TopologyKey;
    type Draft = Singleton;
    type Changes = Singleton;

    fn get(key: TopologyKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move {
            graph(&sources::load(ctx).await?)
                .into_iter()
                .find(|node| node.id == key.id)
                .ok_or_else(|| {
                    contract::OrcaError::not_found(format!(
                        "no topology node has the id `{}`",
                        key.id
                    ))
                    .into()
                })
        })
    }
}

impl ResourceStore<Self> for TopologyNode {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async move { Ok((graph(&sources::load(ctx).await?), Vec::new())) })
    }
}
