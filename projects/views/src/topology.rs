use derive_tool::orca_tool;
use uuid::Uuid;

use crate::args::{FilterArgs, NodeArgs, ScopeArgs, WorkloadIdArgs};
use crate::build::{
    RowParts, Trouble, addr, attention, breakdown, fact, facts, headline, id_of, of_ref, page,
    reference, row, rows, slice, status, target, tile, txt, word, worst,
};
use crate::model::{
    AllowedAction, DestinationKind, Fact, HealthLevel, Ref, RefKind, ScopeOption, SeamPage, Status,
    Tone, TopologyNode, TopologyView, Wording,
};
use crate::source::{ClaimSource, Cluster, Node, Nothing, PeerNode, Topology, TreeSource, fetch};

const WORKLOAD_KINDS: [&str; 3] = ["vm", "lxc", "container"];

#[must_use]
pub(crate) fn node_id(source: &TreeSource) -> Uuid {
    match source {
        TreeSource::Peer(p) => id_of(&p.id),
        TreeSource::Claim(c) => id_of(&c.id),
    }
}

fn kind_label(claim: &ClaimSource) -> String {
    match (claim.kind.as_str(), claim.provider.as_str()) {
        ("vm", _) => "VM".to_owned(),
        ("lxc", _) => "LXC".to_owned(),
        ("container", "docker") => "Docker container".to_owned(),
        ("container", "podman") => "Podman container".to_owned(),
        ("container", provider) => format!("{provider} container"),
        ("stack", _) => "Stack".to_owned(),
        (kind, _) => kind.to_owned(),
    }
}

fn peer_status(peer: &PeerNode) -> Status {
    match peer.health.as_deref() {
        Some("up") => status("up", Tone::Success),
        Some("down") => status("down", Tone::Error),
        Some("degraded") => status("degraded", Tone::Warning),
        _ => status("unknown", Tone::Neutral),
    }
}

fn claim_status(claim: &ClaimSource) -> Status {
    match claim.state.as_deref() {
        Some("running") => status("running", Tone::Success),
        Some("stopped" | "exited") => status("stopped", Tone::Neutral),
        Some(other) => status(other, Tone::Info),
        None => status("reported", Tone::Neutral),
    }
}

fn image_of(claim: &ClaimSource) -> Option<String> {
    claim
        .labels
        .get("org.opencontainers.image.title")
        .zip(claim.labels.get("org.opencontainers.image.version"))
        .map(|(t, v)| format!("{t} {v}"))
        .or_else(|| claim.image.clone().filter(|i| !i.starts_with("sha256:")))
}

fn peer_ref(peer: &PeerNode) -> Ref {
    reference(RefKind::System, &peer.id, &peer.label)
}

fn claim_ref(claim: &ClaimSource) -> Ref {
    let kind = if WORKLOAD_KINDS.contains(&claim.kind.as_str()) || claim.kind == "stack" {
        RefKind::Workload
    } else {
        RefKind::Guest
    };
    reference(kind, &claim.id, &claim.label)
}

fn tree_node(node: &Node) -> TopologyNode {
    let (r, kind_label, s, summary) = match &node.source {
        TreeSource::Peer(p) => {
            let kind = p
                .system
                .as_ref()
                .and_then(|s| s.system_type_label.clone())
                .unwrap_or_else(|| "System".to_owned());
            let mut summary = vec![word(
                &p.version
                    .clone()
                    .map_or_else(String::new, |v| format!("orca {v}")),
            )];
            if let Some(cluster) = p.system.as_ref().and_then(|s| s.cluster.as_deref()) {
                summary.push(word(&format!(" · {cluster}")));
            }
            (peer_ref(p), kind, peer_status(p), summary)
        }
        TreeSource::Claim(c) => (
            claim_ref(c),
            kind_label(c),
            claim_status(c),
            txt(&image_of(c).unwrap_or_else(|| c.provider.clone())),
        ),
    };
    TopologyNode {
        id: node_id(&node.source),
        r#ref: r,
        kind_label,
        status: s,
        summary,
        children: node.children.iter().map(tree_node).collect(),
    }
}

fn cluster_nodes(cluster: &Cluster) -> Vec<TopologyNode> {
    let children: Vec<TopologyNode> = cluster.roots.iter().map(tree_node).collect();
    match &cluster.name {
        Some(name) => vec![TopologyNode {
            id: id_of(&format!("cluster:{name}")),
            r#ref: reference(RefKind::Cluster, &format!("cluster:{name}"), name),
            kind_label: "Cluster".to_owned(),
            status: worst_status(&children),
            summary: txt(&format!("{} systems", children.len())),
            children,
        }],
        None => children,
    }
}

fn worst_status(nodes: &[TopologyNode]) -> Status {
    if nodes.iter().any(|n| n.status.tone == Tone::Error) {
        status("a system is down", Tone::Error)
    } else {
        status("up", Tone::Success)
    }
}

fn find(nodes: &[TopologyNode], id: Uuid) -> Option<&TopologyNode> {
    nodes
        .iter()
        .find(|n| n.id == id)
        .or_else(|| nodes.iter().find_map(|n| find(&n.children, id)))
}

fn down(nodes: &[TopologyNode], out: &mut Vec<crate::model::Attention>) {
    for n in nodes {
        if n.r#ref.kind == RefKind::System && n.status.tone == Tone::Error {
            out.push(attention(
                &format!("down:{}", n.id),
                Trouble {
                    health: HealthLevel::Critical,
                    title: vec![of_ref(&n.r#ref), word(" is down")],
                    cause: txt(
                        "The roster has no answer from this system, so nothing it runs can be reached or changed through orca.",
                    ),
                    remedies: vec![crate::build::link(
                        &format!("{}:systems", n.id),
                        "Check the system",
                        vec![word("Check "), of_ref(&n.r#ref)],
                        target(DestinationKind::Systems, Some(n.r#ref.id)),
                    )],
                },
                target(DestinationKind::Topology, Some(n.id)),
            ));
        }
        down(&n.children, out);
    }
}

#[must_use]
pub(crate) fn view(topology: &Topology, filter: Option<Uuid>) -> TopologyView {
    let roots: Vec<TopologyNode> = topology.clusters.iter().flat_map(cluster_nodes).collect();
    let mut attention_items = Vec::new();
    down(&roots, &mut attention_items);
    let count = attention_items.len();
    attention_items.truncate(crate::build::TOP_ATTENTION);
    let focus = filter.and_then(|id| find(&roots, id)).cloned();
    let mut filters = vec![ScopeOption {
        id: None,
        label: txt("Everything"),
        current: focus.is_none(),
    }];
    filters.extend(roots.iter().map(|n| ScopeOption {
        id: Some(n.id),
        label: vec![of_ref(&n.r#ref)],
        current: focus.as_ref().is_some_and(|f| f.id == n.id),
    }));
    TopologyView {
        health: worst(attention_items.iter().map(|a| a.health)),
        headline: headline(count, "Every system answers"),
        attention: attention_items,
        filters,
        roots: focus.map_or(roots, |f| vec![f]),
    }
}

fn link(
    id: &str,
    label: &str,
    aria: Wording,
    to: DestinationKind,
    subject: Option<Uuid>,
) -> AllowedAction {
    crate::build::link(id, label, aria, target(to, subject))
}

fn walk<'a>(
    nodes: &'a [Node],
    host: Option<&'a PeerNode>,
    out: &mut Vec<(&'a ClaimSource, Option<&'a PeerNode>)>,
) {
    for n in nodes {
        match &n.source {
            TreeSource::Peer(p) => walk(&n.children, Some(p), out),
            TreeSource::Claim(c) => {
                out.push((c, host));
                walk(&n.children, host, out);
            }
        }
    }
}

#[must_use]
pub(crate) fn claims(topology: &Topology) -> Vec<(ClaimSource, Option<PeerNode>)> {
    let mut out = Vec::new();
    for cluster in &topology.clusters {
        walk(&cluster.roots, None, &mut out);
    }
    out.into_iter()
        .map(|(c, p)| (c.clone(), p.cloned()))
        .collect()
}

#[must_use]
pub(crate) fn node_page(topology: &Topology, node_id: Uuid) -> Option<SeamPage> {
    let roots: Vec<TopologyNode> = topology.clusters.iter().flat_map(cluster_nodes).collect();
    let n = find(&roots, node_id)?.clone();
    let mut actions = vec![link(
        &format!("{}:focus", n.id),
        "Show only this",
        vec![word("Show only "), of_ref(&n.r#ref)],
        DestinationKind::Topology,
        Some(n.id),
    )];
    if n.r#ref.kind == RefKind::Workload {
        actions.insert(
            0,
            link(
                &format!("{}:open", n.id),
                "Open workload",
                vec![word("Open workload "), of_ref(&n.r#ref)],
                DestinationKind::Workload,
                Some(n.r#ref.id),
            ),
        );
    }
    if n.r#ref.kind == RefKind::System {
        actions.insert(
            0,
            link(
                &format!("{}:workloads", n.id),
                "Open its workloads",
                vec![word("Open the workloads of "), of_ref(&n.r#ref)],
                DestinationKind::Workloads,
                Some(n.r#ref.id),
            ),
        );
    }
    let runs: Vec<String> = n.children.iter().map(|c| c.r#ref.name.clone()).collect();
    let mut out = page(&n.r#ref.name, &n.kind_label, Vec::new(), &n.status.label);
    out.title = vec![of_ref(&n.r#ref)];
    out.blocks = vec![facts(
        "details",
        "Details",
        vec![
            fact("kind", "Kind", txt(&n.kind_label)),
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

fn workload_row(claim: &ClaimSource) -> crate::model::Row {
    let r = claim_ref(claim);
    let detail = image_of(claim).map_or_else(String::new, |i| format!(" · {i}"));
    row(
        &claim.id,
        vec![of_ref(&r)],
        txt(&format!("{}{detail}", kind_label(claim))),
        RowParts {
            status: Some(claim_status(claim)),
            badges: vec![status(&claim.provider, Tone::Info)],
            progress: None,
            link: Some(target(DestinationKind::Workload, Some(r.id))),
        },
    )
}

#[must_use]
pub(crate) fn workloads(topology: &Topology, scope: Option<Uuid>) -> SeamPage {
    let all: Vec<(ClaimSource, Option<PeerNode>)> = claims(topology)
        .into_iter()
        .filter(|(c, _)| WORKLOAD_KINDS.contains(&c.kind.as_str()))
        .filter(|(_, p)| scope.is_none_or(|s| p.as_ref().is_some_and(|p| id_of(&p.id) == s)))
        .collect();
    let mut hosts: Vec<(String, String)> = Vec::new();
    for (_, p) in &all {
        let key = p.as_ref().map_or_else(String::new, |p| p.id.clone());
        if !hosts.iter().any(|(k, _)| *k == key) {
            hosts.push((
                key,
                p.as_ref()
                    .map_or_else(|| "Unplaced".to_owned(), |p| p.label.clone()),
            ));
        }
    }
    let running = all
        .iter()
        .filter(|(c, _)| c.state.as_deref() == Some("running"))
        .count();
    let mut out = page(
        "Workloads",
        "VMs, LXCs and containers in one list",
        Vec::new(),
        "Every workload as reported",
    );
    out.headline = txt(&format!("{} workloads · {running} running", all.len()));
    out.tiles = vec![
        tile("running", "Running", running, HealthLevel::Ok),
        tile(
            "stopped",
            "Not running",
            all.len() - running,
            HealthLevel::Ok,
        ),
    ];
    let mut providers: Vec<(String, usize)> = Vec::new();
    for (c, _) in &all {
        match providers.iter_mut().find(|(p, _)| *p == c.provider) {
            Some((_, n)) => *n += 1,
            None => providers.push((c.provider.clone(), 1)),
        }
    }
    let mut charts = vec![
        breakdown(
            "by-state",
            "By state",
            vec![
                slice("running", "Running", running, Tone::Success),
                slice("other", "Not running", all.len() - running, Tone::Neutral),
            ],
        ),
        breakdown(
            "by-provider",
            "By provider",
            providers
                .iter()
                .map(|(p, n)| slice(p, p, *n, Tone::Info))
                .collect(),
        ),
    ];
    out.blocks = hosts
        .iter()
        .enumerate()
        .map(|(i, (key, label))| {
            rows(
                &format!("host-{i}"),
                label,
                all.iter()
                    .filter(|(_, p)| p.as_ref().map_or_else(String::new, |p| p.id.clone()) == *key)
                    .map(|(c, _)| workload_row(c))
                    .collect(),
                "Nothing runs here",
            )
        })
        .collect();
    charts.append(&mut out.blocks);
    out.blocks = charts;
    out
}

#[must_use]
pub(crate) fn workload(topology: &Topology, id: Uuid) -> Option<SeamPage> {
    let (claim, host) = claims(topology)
        .into_iter()
        .find(|(c, _)| id_of(&c.id) == id)?;
    let r = claim_ref(&claim);
    let mut details: Vec<Fact> = vec![];
    if let Some(h) = &host {
        details.push(fact("host", "Runs on", vec![of_ref(&peer_ref(h))]));
    }
    details.push(fact("runtime", "Runs as", txt(&kind_label(&claim))));
    details.push(fact("provider", "Provider", txt(&claim.provider)));
    if let Some(image) = image_of(&claim) {
        details.push(fact("image", "From", txt(&image)));
    }
    details.push(fact("state", "State", txt(&claim_status(&claim).label)));
    if let Some(native) = claim.labels.get("com.docker.compose.project") {
        details.push(fact("group", "Group", vec![addr(native)]));
    }
    let mut out = page(
        &claim.label,
        &kind_label(&claim),
        Vec::new(),
        &claim_status(&claim).label,
    );
    out.title = vec![of_ref(&r)];
    out.subtitle = Some(host.as_ref().map_or_else(
        || txt(&kind_label(&claim)),
        |h| {
            vec![
                word(&format!("{} on ", kind_label(&claim))),
                of_ref(&peer_ref(h)),
            ]
        },
    ));
    out.blocks = vec![facts("facts", "Workload", details)];
    Some(out)
}

#[orca_tool(
    id = "019b57f1-364f-77b5-b27b-e28753c2bcaa",
    domain = "topology",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.topology"],
    description = "The fleet as one tree: clusters, systems and what each runs, with server filters."
)]
async fn topology_view_verb(
    args: FilterArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<TopologyView> {
    let topology: Topology = fetch("system.topology", &Nothing {}, ctx).await?;
    Ok(view(&topology, args.filter_id))
}

#[orca_tool(
    id = "019b57e2-2c0d-77dc-b486-8ac55afb847f",
    domain = "topology",
    verb = "node",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["system.topology"],
    description = "One topology node: its details and where to go from it."
)]
async fn topology_node_verb(args: NodeArgs, ctx: &contract::ToolCtx) -> anyhow::Result<SeamPage> {
    let topology: Topology = fetch("system.topology", &Nothing {}, ctx).await?;
    node_page(&topology, args.node_id)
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
    description = "Every VM, LXC and container the fleet reports, grouped by the system that runs it."
)]
async fn workload_overview_verb(
    args: ScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    let topology: Topology = fetch("system.topology", &Nothing {}, ctx).await?;
    Ok(workloads(&topology, args.scope_id))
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
async fn workload_view_verb(
    args: WorkloadIdArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SeamPage> {
    let topology: Topology = fetch("system.topology", &Nothing {}, ctx).await?;
    workload(&topology, args.workload_id)
        .ok_or_else(|| contract::OrcaError::not_found("This workload is not in the fleet").into())
}

#[cfg(test)]
mod tests {
    use crate::build::id_of;
    use crate::source::Topology;

    const SAMPLE: &str = r#"{"clusters":[{"name":"lab","roots":[{"source":{"nodeType":"peer","id":"0193a6f0-0000-7000-8000-000000000001","label":"frigg","health":"up","version":"0.2.9"},"children":[{"source":{"nodeType":"claim","id":"0193a6f0-0000-7000-8000-0000000000a1","label":"audiobookshelf","kind":"lxc","provider":"proxmox","state":"running"},"children":[]},{"source":{"nodeType":"claim","id":"0193a6f0-0000-7000-8000-0000000000a2","label":"sonarr","kind":"container","provider":"docker","state":"stopped","image":"sha256:abc"},"children":[]}]},{"source":{"nodeType":"peer","id":"0193a6f0-0000-7000-8000-000000000002","label":"thor","health":"down"},"children":[]}]}]}"#;

    fn sample() -> Topology {
        serde_json::from_str(SAMPLE).unwrap()
    }

    #[test]
    fn the_tree_nests_cluster_systems_and_workloads_and_flags_a_down_system() {
        let view = super::view(&sample(), None);
        assert_eq!(view.roots.len(), 1);
        assert_eq!(view.roots[0].children.len(), 2);
        assert_eq!(view.roots[0].children[0].children.len(), 2);
        assert_eq!(view.attention.len(), 1);
        assert_eq!(view.filters.len(), 2);
    }

    #[test]
    fn a_filter_shows_only_its_subtree() {
        let frigg = super::view(&sample(), None).roots[0].children[0].id;
        let view = super::view(&sample(), Some(frigg));
        assert_eq!(view.roots.len(), 1);
        assert_eq!(view.roots[0].r#ref.name, "frigg");
    }

    #[test]
    fn workloads_group_by_host_and_scope_to_one() {
        let all = super::workloads(&sample(), None);
        assert_eq!(all.blocks.len(), 3);
        let none = super::workloads(
            &sample(),
            Some(id_of("0193a6f0-0000-7000-8000-000000000002")),
        );
        assert_eq!(none.blocks.len(), 2);
        let one =
            super::workload(&sample(), id_of("0193a6f0-0000-7000-8000-0000000000a2")).unwrap();
        assert_eq!(one.title.len(), 1);
    }
}
