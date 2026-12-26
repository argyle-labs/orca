use contract::ToolCtx;
use derive_tool::orca_tool;
use mesh::SystemState;
use orca_inventory::{
    ClaimNode, InventoryCluster, InventoryNode, MeshTopologyOutput, NodeSource, RunState,
};
use uuid::Uuid;

use crate::args::{FilterArgs, NodeArgs, ScopeArgs, WorkloadIdArgs};
use crate::build::{
    Concern, RowParts, TOP_ATTENTION, attention, breakdown, fact, facts, grouped, headline,
    health_of, link, manual, of_ref, page, row, rows, slice, status, target, txt, word,
};
use crate::model::{
    Attention, DestinationKind, Fact, HealthLevel, ItemKey, Ref, RefKind, ScopeOption, SeamPage,
    Status, Tone, TopologyNode, TopologyView,
};
use crate::source::{Member, NoFilter, fetch, subject};

fn peer_status(state: SystemState) -> Status {
    match state {
        SystemState::Up => status("up", Tone::Success),
        SystemState::Asleep => status("asleep", Tone::Info),
        SystemState::Busy => status("busy", Tone::Warning),
        SystemState::Stale => status("not heard from lately", Tone::Warning),
        SystemState::Unreachable => status("unreachable", Tone::Error),
    }
}

const fn peer_health(state: SystemState) -> HealthLevel {
    match state {
        SystemState::Up | SystemState::Asleep => HealthLevel::Ok,
        SystemState::Busy | SystemState::Stale => HealthLevel::Warn,
        SystemState::Unreachable => HealthLevel::Critical,
    }
}

fn claim_status(claim: &ClaimNode) -> Status {
    match claim.run_state() {
        Some(RunState::Running) => status("running", Tone::Success),
        Some(RunState::Stopped) => status("stopped", Tone::Neutral),
        None => status(
            claim.state.as_deref().unwrap_or("not reported"),
            Tone::Neutral,
        ),
    }
}

fn kind_label(claim: &ClaimNode) -> String {
    claim
        .workload_kind()
        .map_or_else(|| claim.kind.clone(), |k| k.label().to_owned())
}

fn image_of(claim: &ClaimNode) -> Option<String> {
    claim
        .labels
        .get("org.opencontainers.image.title")
        .zip(claim.labels.get("org.opencontainers.image.version"))
        .map(|(t, v)| format!("{t} {v}"))
        .or_else(|| claim.image.clone().filter(|i| !i.starts_with("sha256:")))
}

fn peer_ref(peer: &Member) -> Option<Ref> {
    subject(RefKind::System, &peer.id, &peer.label)
}

fn claim_ref(claim: &ClaimNode) -> Option<Ref> {
    claim.workload_kind().and_then(|_| {
        subject(
            RefKind::Workload,
            crate::source::claim_key(claim),
            &claim.label,
        )
    })
}

fn tree_node(node: &InventoryNode) -> TopologyNode {
    let children = node.children.iter().map(tree_node).collect();
    match &node.source {
        NodeSource::Peer(p) => {
            let mut summary = vec![word(
                &p.version
                    .clone()
                    .map_or_else(String::new, |v| format!("orca {v}")),
            )];
            if let Some(cluster) = p.system.as_ref().and_then(|s| s.cluster.as_deref()) {
                summary.push(word(&format!(" · {cluster}")));
            }
            TopologyNode {
                key: ItemKey::of(&[&p.id]),
                subject: peer_ref(p),
                name: p.label.clone(),
                kind_label: p
                    .system
                    .as_ref()
                    .and_then(|s| s.system_type_label.clone())
                    .unwrap_or_else(|| "System".to_owned()),
                status: peer_status(p.state),
                summary,
                children,
            }
        }
        NodeSource::Claim(c) => TopologyNode {
            key: ItemKey::of(&[crate::source::claim_key(c)]),
            subject: claim_ref(c),
            name: c.label.clone(),
            kind_label: kind_label(c),
            status: claim_status(c),
            summary: txt(&image_of(c).unwrap_or_else(|| c.provider.clone())),
            children,
        },
    }
}

fn cluster_status(nodes: &[TopologyNode]) -> Status {
    if nodes.iter().any(|n| n.status.tone == Tone::Error) {
        status("a system is unreachable", Tone::Error)
    } else if nodes.iter().any(|n| n.status.tone == Tone::Warning) {
        status("a system needs attention", Tone::Warning)
    } else {
        status("up", Tone::Success)
    }
}

fn cluster_nodes(cluster: &InventoryCluster) -> Vec<TopologyNode> {
    let children: Vec<TopologyNode> = cluster.roots.iter().map(tree_node).collect();
    match &cluster.name {
        Some(name) => vec![TopologyNode {
            key: ItemKey::of(&["cluster", name]),
            subject: None,
            name: name.clone(),
            kind_label: "Cluster".to_owned(),
            status: cluster_status(&children),
            summary: txt(&crate::build::count(children.len(), "system", "systems")),
            children,
        }],
        None => children,
    }
}

fn find(nodes: &[TopologyNode], id: Uuid) -> Option<&TopologyNode> {
    nodes
        .iter()
        .find(|n| n.subject.as_ref().is_some_and(|s| s.id == id))
        .or_else(|| nodes.iter().find_map(|n| find(&n.children, id)))
}

fn peers<'a>(nodes: &'a [InventoryNode], out: &mut Vec<&'a Member>) {
    for n in nodes {
        if let NodeSource::Peer(p) = &n.source {
            out.push(p);
        }
        peers(&n.children, out);
    }
}

fn all_peers(topology: &MeshTopologyOutput) -> Vec<&Member> {
    let mut out = Vec::new();
    for c in &topology.clusters {
        peers(&c.roots, &mut out);
    }
    out
}

fn peer_finding(p: &Member) -> Option<Concern> {
    let health = peer_health(p.state);
    let system = peer_ref(p)?;
    (health != HealthLevel::Ok).then(|| Concern {
        key: ItemKey::of(&["system", &p.id]),
        health,
        title: vec![
            of_ref(&system),
            word(&format!(" is {}", peer_status(p.state).label)),
        ],
        remedy: manual(
            "How to bring it back",
            "orca cannot reach or change anything this system runs until it answers again.",
            &[
                (
                    "Check it is on",
                    "Make sure the system is powered on and on the network.",
                ),
                (
                    "Check orca runs there",
                    "On the system, check that the orca service is running.",
                ),
            ],
        ),
    })
}

fn system_ids(node: &TopologyNode, out: &mut Vec<Uuid>) {
    if let Some(s) = node.subject.as_ref().filter(|s| s.kind == RefKind::System) {
        out.push(s.id);
    }
    for c in &node.children {
        system_ids(c, out);
    }
}

#[must_use]
pub(crate) fn view(
    topology: &MeshTopologyOutput,
    filter: Option<Uuid>,
    ctx: &ToolCtx,
) -> TopologyView {
    let roots: Vec<TopologyNode> = topology.clusters.iter().flat_map(cluster_nodes).collect();
    let focus = filter.and_then(|id| find(&roots, id)).cloned();
    let shown = focus.map_or_else(|| roots, |f| vec![f]);
    let mut in_view = Vec::new();
    for n in &shown {
        system_ids(n, &mut in_view);
    }
    let found: Vec<Attention> = all_peers(topology)
        .into_iter()
        .filter(|p| crate::source::v7(&p.id).is_some_and(|id| in_view.contains(&id)))
        .filter_map(peer_finding)
        .map(|f| {
            let to = target(DestinationKind::Topology, filter);
            attention(&f, to, ctx)
        })
        .collect();
    let health = health_of(&found);
    let count = found.len();
    let mut filters = vec![ScopeOption {
        id: None,
        label: txt("Everything"),
        current: filter.is_none(),
    }];
    filters.extend(all_peers(topology).into_iter().filter_map(|p| {
        peer_ref(p).map(|r| ScopeOption {
            id: Some(r.id),
            current: filter == Some(r.id),
            label: vec![of_ref(&r)],
        })
    }));
    let mut attention = found;
    attention.truncate(TOP_ATTENTION);
    TopologyView {
        health,
        headline: headline(count, "Every system answers"),
        attention,
        filters,
        roots: shown,
    }
}

fn walk<'a>(
    nodes: &'a [InventoryNode],
    host: Option<&'a Member>,
    out: &mut Vec<(&'a ClaimNode, Option<&'a Member>)>,
) {
    for n in nodes {
        match &n.source {
            NodeSource::Peer(p) => walk(&n.children, Some(p), out),
            NodeSource::Claim(c) => {
                out.push((c, host));
                walk(&n.children, host, out);
            }
        }
    }
}

#[must_use]
pub(crate) fn claims(topology: &MeshTopologyOutput) -> Vec<(&ClaimNode, Option<&Member>)> {
    let mut out = Vec::new();
    for cluster in &topology.clusters {
        walk(&cluster.roots, None, &mut out);
    }
    out
}

#[must_use]
pub(crate) fn node_page(topology: &MeshTopologyOutput, node_id: Uuid) -> Option<SeamPage> {
    let roots: Vec<TopologyNode> = topology.clusters.iter().flat_map(cluster_nodes).collect();
    let n = find(&roots, node_id)?.clone();
    let r = n.subject.clone()?;
    let mut actions = vec![link(
        n.key.under("focus"),
        "Show only this",
        vec![word("Show only "), of_ref(&r)],
        target(DestinationKind::Topology, Some(r.id)),
    )];
    match r.kind {
        RefKind::Workload => actions.insert(
            0,
            link(
                n.key.under("open"),
                "Open workload",
                vec![word("Open workload "), of_ref(&r)],
                target(DestinationKind::Workload, Some(r.id)),
            ),
        ),
        RefKind::System => actions.insert(
            0,
            link(
                n.key.under("workloads"),
                "Open its workloads",
                vec![word("Open the workloads of "), of_ref(&r)],
                target(DestinationKind::Workloads, Some(r.id)),
            ),
        ),
        RefKind::Service
        | RefKind::Person
        | RefKind::Share
        | RefKind::Mount
        | RefKind::Replication
        | RefKind::App => {}
    }
    let runs: Vec<String> = n.children.iter().map(|c| c.name.clone()).collect();
    let mut out = page(&n.name, &n.kind_label, Vec::new(), &n.status.label);
    out.title = vec![of_ref(&r)];
    out.blocks = vec![facts(
        "details",
        "Details",
        vec![
            fact("state", "State", txt(&n.status.label)),
            fact("summary", "Summary", n.summary.clone()),
            fact(
                "runs",
                "Runs",
                txt(&if runs.is_empty() {
                    "Nothing below it".to_owned()
                } else {
                    runs.join(", ")
                }),
            ),
        ],
    )];
    out.actions = actions;
    Some(out)
}

fn workload_row(claim: &ClaimNode) -> crate::model::Row {
    let r = claim_ref(claim);
    let detail = image_of(claim).map_or_else(String::new, |i| format!(" · {i}"));
    row(
        ItemKey::of(&[crate::source::claim_key(claim)]),
        vec![crate::build::named(r.as_ref(), &claim.label)],
        txt(&format!("{}{detail}", kind_label(claim))),
        RowParts {
            status: Some(claim_status(claim)),
            badges: vec![status(&claim.provider, Tone::Info)],
            link: r.map(|r| target(DestinationKind::Workload, Some(r.id))),
            ..RowParts::default()
        },
    )
}

#[must_use]
pub(crate) fn workloads(topology: &MeshTopologyOutput, scope: Option<Uuid>) -> SeamPage {
    let all: Vec<(&ClaimNode, Option<&Member>)> = claims(topology)
        .into_iter()
        .filter(|(c, _)| c.workload_kind().is_some())
        .filter(|(_, p)| {
            scope.is_none_or(|s| p.is_some_and(|p| crate::source::v7(&p.id) == Some(s)))
        })
        .collect();
    let mut hosts: Vec<(String, String)> = Vec::new();
    for (_, p) in &all {
        let key = p.map_or_else(String::new, |p| p.id.clone());
        if !hosts.iter().any(|(k, _)| *k == key) {
            hosts.push((
                key,
                p.map_or_else(|| "Not placed".to_owned(), |p| p.label.clone()),
            ));
        }
    }
    let running = all
        .iter()
        .filter(|(c, _)| c.run_state() == Some(RunState::Running))
        .count();
    let mut out = page(
        "Workloads",
        "VMs, LXCs, containers and stacks in one list",
        Vec::new(),
        "",
    );
    out.headline = txt(&crate::build::count(all.len(), "workload", "workloads"));
    out.blocks = vec![
        breakdown(
            "by-state",
            "By state",
            vec![
                slice("running", "Running", running, Tone::Success),
                slice("other", "Not running", all.len() - running, Tone::Neutral),
            ],
        ),
        grouped(
            "by-provider",
            "By provider",
            all.iter().map(|(c, _)| c.provider.as_str()),
        ),
    ];
    out.blocks.extend(hosts.iter().map(|(key, label)| {
        rows(
            &format!("host:{key}"),
            label,
            all.iter()
                .filter(|(_, p)| p.map_or_else(String::new, |p| p.id.clone()) == *key)
                .map(|(c, _)| workload_row(c))
                .collect(),
            "Nothing runs here",
        )
    }));
    out
}

#[must_use]
pub(crate) fn workload(topology: &MeshTopologyOutput, id: Uuid) -> Option<SeamPage> {
    let (claim, host) = claims(topology)
        .into_iter()
        .find(|(c, _)| crate::source::v7(crate::source::claim_key(c)) == Some(id))?;
    let r = claim_ref(claim)?;
    let host_ref = host.and_then(peer_ref);
    let mut details: Vec<Fact> = vec![];
    if let Some(h) = &host_ref {
        details.push(fact("host", "Runs on", vec![of_ref(h)]));
    }
    details.push(fact("runtime", "Runs as", txt(&kind_label(claim))));
    details.push(fact("provider", "Provider", txt(&claim.provider)));
    if let Some(image) = image_of(claim) {
        details.push(fact("image", "From", txt(&image)));
    }
    details.push(fact("state", "State", txt(&claim_status(claim).label)));
    if let Some(project) = claim.labels.get("com.docker.compose.project") {
        details.push(fact("group", "Group", txt(project)));
    }
    let mut out = page(
        &claim.label,
        &kind_label(claim),
        Vec::new(),
        &claim_status(claim).label,
    );
    out.title = vec![of_ref(&r)];
    out.subtitle = Some(host_ref.as_ref().map_or_else(
        || txt(&kind_label(claim)),
        |h| vec![word(&format!("{} on ", kind_label(claim))), of_ref(h)],
    ));
    out.blocks = vec![facts("facts", "Workload", details)];
    Some(out)
}

async fn topology(ctx: &ToolCtx) -> anyhow::Result<MeshTopologyOutput> {
    fetch("system.topology", &NoFilter {}, ctx).await
}

#[orca_tool(
    id = "019b57f1-364f-77b5-b27b-e28753c2bcaa",
    domain = "topology",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.topology"],
    description = "The fleet as one tree: clusters, systems and what each runs, filtered to any system, with what needs attention in the part shown."
)]
async fn topology_view_verb(args: FilterArgs, ctx: &ToolCtx) -> anyhow::Result<TopologyView> {
    Ok(view(&topology(ctx).await?, args.filter_id, ctx))
}

#[orca_tool(
    id = "019b57e2-2c0d-77dc-b486-8ac55afb847f",
    domain = "topology",
    verb = "node",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.topology"],
    description = "One system or workload in the topology: its details and where to go from it."
)]
async fn topology_node_verb(args: NodeArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    node_page(&topology(ctx).await?, args.node_id)
        .ok_or_else(|| contract::OrcaError::not_found("This node is not in the topology").into())
}

#[orca_tool(
    id = "019b57f6-cf9a-7c11-8958-57055deb971a",
    domain = "workload",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.topology"],
    description = "Every VM, LXC, container and stack the fleet reports, grouped by the system that runs it, with counts by state and provider."
)]
async fn workload_overview_verb(args: ScopeArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    Ok(workloads(&topology(ctx).await?, args.scope_id))
}

#[orca_tool(
    id = "019b57cb-cb26-75b5-83ea-db4956a2abfa",
    domain = "workload",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.topology"],
    description = "One workload: where it runs, as what, from which image, and its state."
)]
async fn workload_view_verb(args: WorkloadIdArgs, ctx: &ToolCtx) -> anyhow::Result<SeamPage> {
    workload(&topology(ctx).await?, args.workload_id)
        .ok_or_else(|| contract::OrcaError::not_found("This workload is not in the fleet").into())
}

#[cfg(test)]
mod tests {
    use orca_inventory::MeshTopologyOutput;

    const FRIGG: &str = "0193a6f0-0000-7000-8000-000000000001";
    const STACK: &str = "0193a6f0-0000-7000-8000-0000000000a3";

    fn peer(id: &str, label: &str, state: &str, children: &str) -> String {
        format!(
            r#"{{"source":{{"nodeType":"peer","id":"{id}","peerId":"{id}","label":"{label}","origin":"","port":0,"role":"system","updateAvailable":false,"health":"","addresses":[],"reachableAddrs":[],"availableVersions":[],"state":"{state}"}},"children":[{children}]}}"#
        )
    }

    fn claim(id: &str, label: &str, kind: &str, state: &str) -> String {
        format!(
            r#"{{"source":{{"nodeType":"claim","id":"{id}","label":"{label}","kind":"{kind}","provider":"docker","providerInstance":"","nativeId":"","state":"{state}"}},"children":[]}}"#
        )
    }

    fn sample() -> MeshTopologyOutput {
        let frigg = peer(
            FRIGG,
            "frigg",
            "up",
            &[
                claim(
                    "0193a6f0-0000-7000-8000-0000000000a1",
                    "audiobookshelf",
                    "lxc",
                    "running",
                ),
                claim(STACK, "arr", "stack", "running"),
            ]
            .join(","),
        );
        let thor = peer(
            "0193a6f0-0000-7000-8000-000000000002",
            "thor",
            "unreachable",
            "",
        );
        serde_json::from_str(&format!(
            r#"{{"clusters":[{{"name":"lab","roots":[{frigg},{thor}]}}]}}"#
        ))
        .unwrap()
    }

    #[test]
    fn the_tree_flags_an_unreachable_system_with_a_remedy() {
        let view = super::view(&sample(), None, &tool_registry::test_ctx());
        assert_eq!(view.roots.len(), 1);
        assert_eq!(view.roots[0].children.len(), 2);
        assert_eq!(view.roots[0].status.tone, crate::model::Tone::Error);
        assert_eq!(view.attention.len(), 1);
        assert!(!view.attention[0].remedy.actions.is_empty());
        assert_eq!(view.filters.len(), 3);
    }

    #[test]
    fn a_filter_shows_only_its_subtree_and_its_attention() {
        let frigg = uuid::Uuid::parse_str(FRIGG).unwrap();
        let view = super::view(&sample(), Some(frigg), &tool_registry::test_ctx());
        assert_eq!(view.roots.len(), 1);
        assert_eq!(view.roots[0].name, "frigg");
        assert!(view.attention.is_empty());
    }

    #[test]
    fn stacks_are_workloads_and_one_opens_by_its_id() {
        let all = super::workloads(&sample(), None);
        assert_eq!(all.blocks.len(), 3);
        let one = super::workload(&sample(), uuid::Uuid::parse_str(STACK).unwrap()).unwrap();
        assert_eq!(one.title.len(), 1);
    }
}
