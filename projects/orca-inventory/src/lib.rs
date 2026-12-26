//! Server-side mesh topology aggregator. `system.topology` returns a nested
//! cluster → roots → recursive nodes structure the systems UI renders as
//! visually-contained parent cards wrapping child cards. The topology is a
//! POD-level concept (the mesh of systems and the services they hold); the
//! node model is deliberately composable UPWARD so a future `network` parent
//! (routers/firewalls above the mesh) can wrap these clusters without a rework.
//!
//! - Parent inference by MAC-claim matching (`system.claims[].macs`
//!   intersected with `system.interfaces[].mac`).
//! - `system.parent_peer_id` overrides MAC inference when set and the
//!   referenced peer exists.
//! - Non-peer entities (guest VMs/LXCs, containers, compose stacks that don't
//!   run orca) render as synthesized [`ClaimNode`] leaves under their host —
//!   see [`synthesize_claim_nodes`]. Parented by `TopologyClaim.runs_on` when
//!   the provider reports it, else the reporting peer.
//! - Cluster bucketing using `contract::ClusterRoster` (today populated by
//!   the proxmox plugin).
//! - Local row first among roots; siblings alphabetic by hostname.
//! - Server returns the full tree every render; expansion is client-local.
//!
//! Per-node drill-down comes from the level-specific detail verbs
//! (`system.detail`, `service.status`); `network.topology_view` sits above.

use anyhow::Result;
use derive_tool::orca_tool;
use mesh::{MeshInstance, collect_mesh_instances, match_clusters_instances};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

// ── Output shapes ───────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct MeshTopologyOutput {
    pub clusters: Vec<InventoryCluster>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct InventoryCluster {
    #[schemars(description = "`None` = ungrouped bucket (rendered last).")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<ClusterSummary>,
    pub roots: Vec<InventoryNode>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct InventoryNode {
    pub source: NodeSource,
    pub children: Vec<Self>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(tag = "nodeType", rename_all = "snake_case")]
#[schemars(
    description = "A node's identity. Either an orca **peer** (runs the daemon, has a full `system` snapshot) or a **claim** — a non-peer entity (guest VM/LXC, container, compose stack) that a host reports running but which does not itself run orca. Claim nodes are synthesized from `system.claims[]`."
)]
pub enum NodeSource {
    Peer(Box<MeshInstance>),
    Claim(Box<ClaimNode>),
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A non-peer entity synthesized from a host's [`contract::TopologyClaim`]."
)]
pub struct ClaimNode {
    #[serde(flatten)]
    pub identity: NodeIdentity,
    #[schemars(description = "Display name — guest hostname, container name, or stack name.")]
    pub label: String,
    #[schemars(description = "`\"vm\"`, `\"lxc\"`, `\"container\"`, `\"stack\"`.")]
    pub kind: String,
    pub provider: String,
    pub provider_instance: String,
    #[schemars(description = "Provider-native id (proxmox vmid, docker short id, stack name).")]
    pub native_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Hostname of the node this entity runs on, when the provider reports it."
    )]
    pub runs_on: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Endpoints (ports) this workload listens on. Passthrough from the claim."
    )]
    pub endpoints: Vec<contract::topology::ClaimEndpoint>,
    #[serde(default, skip_serializing_if = "contract::topology::Routes::is_empty")]
    #[schemars(
        description = "Network addresses this entity is reachable at. Passthrough from the claim; same channel vocabulary peers carry."
    )]
    pub routes: contract::topology::Routes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Container image / template ref, when known. Passthrough from the claim."
    )]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(description = "Provider labels/metadata. Passthrough from the claim.")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Service role after correlation: a matched runtime registration wins over the provider's claim hint."
    )]
    pub service_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Host-scoped compose-stack correlation key (a DESCRIPTIVE attribute, not an id). Passthrough from `TopologyClaim.service_identity`; the key used to group this container under a synthesized `stack` node. `None` on a stack node itself and on claims the provider can't attribute to a stack."
    )]
    pub service_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The runtime service identity correlated to this node by `(host, port)`, when a registration matches one of its endpoints."
    )]
    pub service: Option<contract::service_identity::ServiceRegistration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Normalized runtime run-state (`\"running\"`/`\"stopped\"`/`\"paused\"`) when the provider reports it. Passthrough from the claim; drives the topology node's `status`."
    )]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Every control pathway to this entity — the provider(s) that can observe and act on it. A single-provider node carries one entry; when the same logical container is reported by more than one provider on the same host (docker's socket AND unraid's GraphQL; docker AND dockge) all pathways are preserved so callers can tell whether it is controllable over docker, dockge, both, or unraid. Never collapsed to one — mirrors `unit::UnitSource`."
    )]
    pub controllers: Vec<Controller>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Container claims nested under a synthesized `stack` node. Empty on leaf (container/vm/lxc) nodes; populated only on `kind == \"stack\"` nodes, which group the container claims that share a `service_identity`."
    )]
    pub children: Vec<Self>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(description = "A node whose UUIDv7 is not assigned yet.")]
pub struct IdPending {
    pub cause: IdPendingCause,
    pub remedy: contract::Remedy,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Why a node has no UUIDv7 yet.")]
pub enum IdPendingCause {
    #[schemars(description = "The reporting peer sent the claim without a valid UUIDv7.")]
    ClaimNotMinted,
    #[schemars(description = "No peer has minted this stack's id yet.")]
    StackNotMinted,
    #[schemars(description = "This hub could not read its stored stack ids.")]
    StackIdsUnreadable,
    #[schemars(description = "This hub's stored id for the stack is not a UUIDv7.")]
    StackIdMalformed,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(
    description = "A synthesized node's identity: `id` once it has a UUIDv7, else `idPending` with the cause and the fix. Exactly one is present."
)]
pub enum NodeIdentity {
    #[serde(rename = "id")]
    #[schemars(
        description = "The entity's UUIDv7. A claim node takes the reporter's `TopologyClaim.uuid`; a stack node takes the id this hub holds for its `service_identity`, else the one the reporter minted."
    )]
    Assigned(utils::id::Id),
    #[serde(rename = "idPending")]
    Pending(IdPending),
}

impl NodeIdentity {
    #[must_use]
    pub const fn id(&self) -> Option<&utils::id::Id> {
        match self {
            Self::Assigned(id) => Some(id),
            Self::Pending(_) => None,
        }
    }

    #[must_use]
    pub const fn pending(&self) -> Option<&IdPending> {
        match self {
            Self::Assigned(_) => None,
            Self::Pending(pending) => Some(pending),
        }
    }

    fn waiting_on(cause: IdPendingCause) -> Self {
        let reminted = || contract::Remediation::Automatic {
            tool: "system.topology".to_owned(),
            args: contract::JsonAny::default(),
        };
        let (title, why, action) = match cause {
            IdPendingCause::ClaimNotMinted => (
                "this entity has no id yet",
                "the reporting system sent it without a UUIDv7; it mints one on its next claim collection",
                reminted(),
            ),
            IdPendingCause::StackNotMinted => (
                "this stack has no id yet",
                "no system has minted an id for this stack; the reporting system mints one on its next claim collection",
                reminted(),
            ),
            IdPendingCause::StackIdsUnreadable => (
                "this stack's id could not be read",
                "this hub could not read its stored stack ids; its log names the error",
                system::remediation::database_check(
                    "the stored stack ids could not be read",
                    "`orca system topology` shows the stack with an id",
                ),
            ),
            IdPendingCause::StackIdMalformed => (
                "this stack's stored id is not a UUIDv7",
                "this hub holds an id for the stack that is not a UUIDv7, so it is neither used nor replaced",
                system::remediation::database_check(
                    "a stored stack id is not a UUIDv7",
                    "`orca system topology` shows the stack with an id",
                ),
            ),
        };
        let remedy = contract::Remedy::new("topology.id_pending", title)
            .cause(why)
            .action(action);
        Self::Pending(IdPending { cause, remedy })
    }
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A single control pathway to a synthesized entity: the provider (and which instance of it) through which the entity can be observed and acted on."
)]
pub struct Controller {
    pub provider: String,
    pub provider_instance: String,
    #[schemars(
        description = "Provider-native id under this pathway; may differ across providers for the same logical entity."
    )]
    pub native_id: String,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadKind {
    Vm,
    Lxc,
    Container,
    Stack,
}

impl WorkloadKind {
    const ALL: [Self; 4] = [Self::Vm, Self::Lxc, Self::Container, Self::Stack];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vm => "vm",
            Self::Lxc => "lxc",
            Self::Container => "container",
            Self::Stack => "stack",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vm => "VM",
            Self::Lxc => "LXC",
            Self::Container => "Container",
            Self::Stack => "Stack",
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Stopped,
}

impl RunState {
    const REPORTED_AS: [(&'static str, Self); 3] = [
        ("running", Self::Running),
        ("stopped", Self::Stopped),
        ("exited", Self::Stopped),
    ];
}

impl ClaimNode {
    #[must_use]
    pub fn workload_kind(&self) -> Option<WorkloadKind> {
        WorkloadKind::ALL
            .into_iter()
            .find(|k| k.as_str() == self.kind)
    }

    #[must_use]
    pub fn run_state(&self) -> Option<RunState> {
        let reported = self.state.as_deref()?;
        RunState::REPORTED_AS
            .into_iter()
            .find_map(|(raw, state)| (raw == reported).then_some(state))
    }
}

impl InventoryNode {
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        match &self.source {
            NodeSource::Peer(p) => Some(p.peer_id.as_str()),
            NodeSource::Claim(c) => c.identity.id().map(utils::id::Id::as_str),
        }
    }

    /// The peer, if this node is an orca peer.
    #[must_use]
    pub fn peer(&self) -> Option<&MeshInstance> {
        match &self.source {
            NodeSource::Peer(p) => Some(p),
            NodeSource::Claim(_) => None,
        }
    }

    /// The claim, if this node is a synthesized non-peer entity.
    #[must_use]
    pub fn claim(&self) -> Option<&ClaimNode> {
        match &self.source {
            NodeSource::Claim(c) => Some(c.as_ref()),
            NodeSource::Peer(_) => None,
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(
    description = "Cluster header summary. Online/total counts derived from `contract::ClusterRoster::list_clusters()`."
)]
pub struct ClusterSummary {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quorate: Option<bool>,
    pub online: u32,
    pub total: u32,
}

// ── Args ────────────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[orca(description = "`system.topology` takes no args — it aggregates the whole fleet.")]
#[derive(Debug, Clone, Copy)]
pub struct SystemTopologyArgs {}

// ── Tool ────────────────────────────────────────────────────────────────────

/// The recursive fleet topology tree. Invoked by `system.topology`.
async fn mesh_topology_view(ctx: &contract::ToolCtx) -> Result<MeshTopologyOutput> {
    let instances_out = collect_mesh_instances().await?;
    let instances = instances_out.members;

    let clusters = match ctx.service::<std::sync::Arc<dyn contract::ClusterRoster>>() {
        Ok(svc) => svc.list_clusters().await.unwrap_or_else(|e| {
            tracing::debug!(error = %e, "cluster roster not answered yet; grouping by self-report");
            Vec::new()
        }),
        Err(_) => Vec::new(),
    };
    let mut cluster_by_peer = match_clusters_instances(&instances, &clusters);
    augment_clusters_from_system(&instances, &mut cluster_by_peer);
    let summaries = build_cluster_summaries(&clusters);

    let regs = contract::service_identity::collect_registrations()
        .await
        .ok_or_else(|| contract::swr::warming("service registrations"))?;
    let (roots, children_of, claim_children) = build_forest(&instances, &regs);
    let bucketed = bucket_roots(
        &roots,
        &children_of,
        &claim_children,
        &cluster_by_peer,
        &summaries,
    );
    Ok(MeshTopologyOutput { clusters: bucketed })
}

#[orca_tool(
    id = "e18d8c80-55c6-775b-a6c3-41db1440720e",
    domain = "system",
    verb = "topology",
    tool_callable = true,
    description = "READ-ONLY. The canonical fleet topology: the deduped cluster → systems → guests tree. Every system (orca peer) is a node; each non-peer entity it runs (VM/LXC/container/stack) is attributed ONCE to the system it runs on (`runs_on`), deduped across every system that reported it — so a Proxmox cluster's guests, which every cluster member reports, appear once under their owning node instead of duplicated under each reporter. This replaces the retired naive `mesh.topology`, which projected each reporter's claims verbatim (double-counting cluster guests). A system is reached locally or over its route; \"where\" is resolved internally, never selected by the caller. The tree includes every node's routes and endpoint host IPs; provider labels whose name or value looks secret are returned as `<redacted>`. Plugins may call it through `tool.call` on behalf of the invoking user."
)]
async fn system_topology(
    _args: SystemTopologyArgs,
    ctx: &contract::ToolCtx,
) -> Result<MeshTopologyOutput> {
    mesh_topology_view(ctx).await
}

// ── Algorithm ───────────────────────────────────────────────────────────────

/// Fold each peer's self-reported `system.cluster` into the peer→cluster map.
/// The local `ClusterRoster` (when a provider is loaded) wins; self-report
/// fills the gaps — so a daemon with no proxmox plugin (e.g. a laptop) still
/// groups PVE peers by the cluster name they each gossip in their snapshot.
fn augment_clusters_from_system(
    instances: &[MeshInstance],
    cluster_by_peer: &mut BTreeMap<String, String>,
) {
    for inst in instances {
        if let Some(sys) = inst.system.as_ref()
            && let Some(c) = sys.cluster.as_deref()
            && !c.is_empty()
        {
            cluster_by_peer
                .entry(inst.peer_id.clone())
                .or_insert_with(|| c.to_owned());
        }
    }
}

fn build_cluster_summaries(clusters: &[contract::ClusterEntry]) -> HashMap<String, ClusterSummary> {
    let mut out: HashMap<String, ClusterSummary> = HashMap::new();
    for entry in clusters {
        let Some(cname) = entry.name.as_deref() else {
            continue;
        };
        let total = u32::try_from(entry.nodes.len()).unwrap_or(u32::MAX);
        let online = u32::try_from(
            entry
                .nodes
                .iter()
                .filter(|n| n.online == Some(true))
                .count(),
        )
        .unwrap_or(u32::MAX);
        let summary = ClusterSummary {
            name: cname.to_owned(),
            quorate: entry.quorate,
            online,
            total,
        };
        match out.get(cname) {
            Some(prev) if prev.online >= summary.online => {}
            _ => {
                out.insert(cname.to_owned(), summary);
            }
        }
    }
    out
}

/// Roots (sorted: local first, then alphabetic), a `peer_id -> sorted peer
/// children` map, and a `peer_id -> sorted claim-node children` map.
type Forest = (
    Vec<MeshInstance>,
    HashMap<String, Vec<MeshInstance>>,
    HashMap<String, Vec<ClaimNode>>,
);

/// Build the parent-inference forest.
/// Presentation-boundary canonical peer identity: the bare uuidv7, stripped of
/// the legacy `peer.` secure-registration prefix. Per the uuidv7 identity rule a
/// peer has exactly ONE id; the secure/insecure registration form is a separate
/// concern the transport/PKI layer owns (and `MeshInstance::secure` already
/// carries), never part of the identity the inventory + topology views expose.
fn canonical_peer_id(id: &str) -> &str {
    id.strip_prefix("peer.").unwrap_or(id)
}

/// Normalize a peer-instance list for the view layer: rewrite each `peer_id`
/// (and any `system.parent_peer_id`) to its canonical bare uuidv7, and collapse
/// secure/insecure twins of the same peer to a single instance (keep first).
fn canonicalize_instances(instances: &[MeshInstance]) -> Vec<MeshInstance> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for inst in instances {
        let mut c = inst.clone();
        canonical_peer_id(&inst.peer_id).clone_into(&mut c.peer_id);
        canonical_peer_id(&inst.id).clone_into(&mut c.id);
        if let Some(sys) = c.system.as_mut()
            && let Some(p) = sys.parent_peer_id.as_mut()
        {
            *p = canonical_peer_id(p).to_owned();
        }
        if let Some(sys) = c.system.as_mut() {
            sys.claims
                .iter_mut()
                .flatten()
                .for_each(redact_secret_labels);
        }
        if seen.insert(c.peer_id.clone()) {
            out.push(c);
        }
    }
    out
}

fn redact_secret_labels(claim: &mut contract::TopologyClaim) {
    for (k, v) in &mut claim.labels {
        if utils::scrub::is_secret(k, v) {
            utils::scrub::REDACTED.clone_into(v);
        }
    }
}

fn build_forest(
    instances: &[MeshInstance],
    regs: &[contract::service_identity::ServiceRegistration],
) -> Forest {
    let instances = canonicalize_instances(instances);
    let instances = instances.as_slice();
    let by_peer: HashMap<&str, &MeshInstance> =
        instances.iter().map(|i| (i.peer_id.as_str(), i)).collect();

    let mut mac_index: HashMap<String, String> = HashMap::new();
    for inst in instances {
        let Some(sys) = inst.system.as_ref() else {
            continue;
        };
        for c in sys.claims.iter().flatten() {
            for m in &c.macs {
                if !m.is_empty() {
                    mac_index.insert(m.to_lowercase(), inst.peer_id.clone());
                }
            }
        }
    }

    let infer_parent = |inst: &MeshInstance| -> Option<String> {
        if let Some(sys) = inst.system.as_ref() {
            if let Some(server_parent) = sys.parent_peer_id.as_deref()
                && server_parent != inst.peer_id
                && by_peer.contains_key(server_parent)
            {
                return Some(server_parent.to_owned());
            }
            for mac in &sys.macs {
                if mac.is_empty() {
                    continue;
                }
                if let Some(claimer) = mac_index.get(&mac.to_lowercase())
                    && claimer != &inst.peer_id
                    && by_peer.contains_key(claimer.as_str())
                {
                    return Some(claimer.clone());
                }
            }
        }
        None
    };

    let mut children_of: HashMap<String, Vec<MeshInstance>> = HashMap::new();
    let mut roots: Vec<MeshInstance> = Vec::new();
    for inst in instances {
        match infer_parent(inst) {
            Some(parent) => children_of.entry(parent).or_default().push(inst.clone()),
            None => roots.push(inst.clone()),
        }
    }

    let sort_key = |inst: &MeshInstance| -> String {
        inst.system
            .as_ref()
            .and_then(|s| s.hostname.as_deref())
            .unwrap_or(inst.label.as_str())
            .to_lowercase()
    };
    for arr in children_of.values_mut() {
        arr.sort_by_key(sort_key);
    }
    roots.sort_by(|a, b| match (a.role.as_str(), b.role.as_str()) {
        ("local", "local") => sort_key(a).cmp(&sort_key(b)),
        ("local", _) => std::cmp::Ordering::Less,
        (_, "local") => std::cmp::Ordering::Greater,
        _ => sort_key(a).cmp(&sort_key(b)),
    });

    let claim_children = synthesize_claim_nodes(instances, regs);
    (roots, children_of, claim_children)
}

struct ClaimCandidate {
    claim: contract::TopologyClaim,
    reporting_peer: String,
    reporting_host: String,
}

struct PeerIndex {
    macs: HashSet<String>,
    by_key: HashMap<String, String>,
}

/// Turn each host's unmatched `system.claims[]` into non-peer child nodes.
///
/// A claim whose MACs resolve to an existing orca peer is skipped — that
/// guest already renders as a real peer node (e.g. an Alpine VM running the
/// daemon). Everything else (guests/containers/stacks that don't run orca)
/// becomes a synthetic [`ClaimNode`] parented to a peer:
///
/// - by `runs_on` → the peer whose hostname matches, when the provider
///   reported it (needed for cluster-shared sources like proxmox pmxcfs,
///   where every cluster peer reports every guest);
/// - otherwise → the reporting peer (correct for single-host providers).
///
/// Claims are deduped by `(provider, provider_instance, kind, native_id)`,
/// preferring the copy that carries `runs_on`, then the lexicographically
/// smallest reporting hostname (deterministic across a cluster).
///
/// Each synthesized node is then correlated against `regs`: a runtime
/// [`contract::service_identity::ServiceRegistration`] joins to the node when
/// its `host` resolves to the node's parent peer (or the claim reports that
/// host directly) and its `port` matches one of the claim's endpoints. A match
/// sets `service`/`service_role` (registration wins over the provider hint).
fn synthesize_claim_nodes(
    instances: &[MeshInstance],
    regs: &[contract::service_identity::ServiceRegistration],
) -> HashMap<String, Vec<ClaimNode>> {
    synthesize_claim_nodes_with(instances, regs, &system::unit_identity::lookup)
}

fn synthesize_claim_nodes_with(
    instances: &[MeshInstance],
    regs: &[contract::service_identity::ServiceRegistration],
    lookup: &impl Fn(&str) -> Result<Option<utils::id::Id>>,
) -> HashMap<String, Vec<ClaimNode>> {
    let stack_ids = reported_stack_ids(instances);
    let peers = index_peers(instances);
    let mut out: HashMap<String, Vec<ClaimNode>> = HashMap::new();
    for cand in choose_claims(instances, &peers.macs).into_values() {
        let (parent, node) = claim_node(&cand, &peers.by_key, regs);
        out.entry(parent).or_default().push(node);
    }
    for v in out.values_mut() {
        consolidate_controllers(v);
    }
    for v in out.values_mut() {
        group_stacks(v, &stack_ids, lookup);
    }
    out
}

fn reported_stack_ids(instances: &[MeshInstance]) -> HashMap<String, utils::id::Id> {
    instances
        .iter()
        .filter_map(|inst| inst.system.as_ref())
        .flat_map(|sys| sys.claims.iter().flatten())
        .filter_map(|c| Some((c.stack_key()?.to_owned(), c.stack_uuid.clone()?)))
        .collect()
}

fn stack_node_id(
    service_identity: &str,
    minted_ids: &HashMap<String, utils::id::Id>,
    lookup: &impl Fn(&str) -> Result<Option<utils::id::Id>>,
) -> NodeIdentity {
    match lookup(service_identity) {
        Ok(Some(held)) => NodeIdentity::Assigned(held),
        Ok(None) if system::unit_identity::is_malformed(service_identity) => {
            NodeIdentity::waiting_on(IdPendingCause::StackIdMalformed)
        }
        Ok(None) => minted_ids.get(service_identity).cloned().map_or_else(
            || NodeIdentity::waiting_on(IdPendingCause::StackNotMinted),
            |reported| {
                system::unit_identity::queue_adopt(service_identity, &reported);
                NodeIdentity::Assigned(reported)
            },
        ),
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "inventory: stored stack ids unreadable");
            NodeIdentity::waiting_on(IdPendingCause::StackIdsUnreadable)
        }
    }
}

fn index_peers(instances: &[MeshInstance]) -> PeerIndex {
    let mut macs: HashSet<String> = HashSet::new();
    let mut by_key: HashMap<String, String> = HashMap::new();
    for inst in instances {
        let Some(sys) = inst.system.as_ref() else {
            continue;
        };
        macs.extend(
            sys.macs
                .iter()
                .filter(|mac| !mac.is_empty())
                .map(|mac| mac.to_lowercase()),
        );
        let keys = sys
            .hostname
            .iter()
            .chain(sys.primary_ipv4.iter())
            .chain(inst.addresses.iter().map(|a| &a.value));
        for k in keys.filter(|k| !k.is_empty()) {
            by_key
                .entry(k.to_lowercase())
                .or_insert_with(|| inst.peer_id.clone());
        }
    }
    PeerIndex { macs, by_key }
}

fn choose_claims(
    instances: &[MeshInstance],
    peer_macs: &HashSet<String>,
) -> HashMap<String, ClaimCandidate> {
    let mut chosen: HashMap<String, ClaimCandidate> = HashMap::new();
    for inst in instances {
        let Some(sys) = inst.system.as_ref() else {
            continue;
        };
        let rhost = sys.hostname.clone().unwrap_or_else(|| inst.label.clone());
        for c in sys.claims.iter().flatten() {
            let is_peer = c
                .macs
                .iter()
                .any(|m| !m.is_empty() && peer_macs.contains(&m.to_lowercase()));
            if is_peer {
                continue;
            }
            let key = format!(
                "{}\u{1}{}\u{1}{}\u{1}{}",
                c.provider, c.provider_instance, c.kind, c.id
            );
            let cand = ClaimCandidate {
                claim: c.clone(),
                reporting_peer: inst.peer_id.clone(),
                reporting_host: rhost.clone(),
            };
            if chosen.get(&key).is_none_or(|prev| prefers(&cand, prev)) {
                chosen.insert(key, cand);
            }
        }
    }
    chosen
}

fn prefers(cand: &ClaimCandidate, prev: &ClaimCandidate) -> bool {
    match (prev.claim.runs_on.is_some(), cand.claim.runs_on.is_some()) {
        (false, true) => true,
        (true, false) => false,
        _ => cand.reporting_host.to_lowercase() < prev.reporting_host.to_lowercase(),
    }
}

fn claim_node(
    cand: &ClaimCandidate,
    peer_by_key: &HashMap<String, String>,
    regs: &[contract::service_identity::ServiceRegistration],
) -> (String, ClaimNode) {
    let c = &cand.claim;
    let parent = c
        .runs_on
        .as_deref()
        .and_then(|h| peer_by_key.get(&h.to_lowercase()).cloned())
        .unwrap_or_else(|| cand.reporting_peer.clone());
    let claim_hosts: HashSet<String> = std::iter::once(cand.reporting_host.to_lowercase())
        .chain(c.runs_on.iter().map(|h| h.to_lowercase()))
        .collect();
    let service = regs
        .iter()
        .find(|r| {
            let host_lc = r.host.to_lowercase();
            let host_ok =
                peer_by_key.get(&host_lc) == Some(&parent) || claim_hosts.contains(&host_lc);
            let port_ok = c
                .endpoints
                .iter()
                .any(|e| e.port == r.port || e.published_port == Some(r.port));
            host_ok && port_ok
        })
        .cloned();
    let service_role = service
        .as_ref()
        .map(|r| r.role.clone())
        .or_else(|| c.service_role.clone());
    let identity = c.uuid.parse().map_or_else(
        |_| NodeIdentity::waiting_on(IdPendingCause::ClaimNotMinted),
        NodeIdentity::Assigned,
    );
    let node = ClaimNode {
        identity,
        label: c.name.clone(),
        kind: c.kind.clone(),
        provider: c.provider.clone(),
        provider_instance: c.provider_instance.clone(),
        native_id: c.id.clone(),
        runs_on: c.runs_on.clone(),
        endpoints: c.endpoints.clone(),
        routes: c.routes.clone(),
        image: c.image.clone(),
        labels: c.labels.clone(),
        service_role,
        service,
        service_identity: c.service_identity.clone(),
        state: c.state.clone(),
        controllers: vec![Controller {
            provider: c.provider.clone(),
            provider_instance: c.provider_instance.clone(),
            native_id: c.id.clone(),
        }],
        children: Vec::new(),
    };
    (parent, node)
}

fn group_stacks(
    nodes: &mut Vec<ClaimNode>,
    reported: &HashMap<String, utils::id::Id>,
    lookup: &impl Fn(&str) -> Result<Option<utils::id::Id>>,
) {
    // Preserve deterministic first-seen order of stacks by their identity key.
    let mut stack_order: Vec<String> = Vec::new();
    let mut stacks: HashMap<String, Vec<ClaimNode>> = HashMap::new();
    let mut passthrough: Vec<ClaimNode> = Vec::new();

    for n in nodes.drain(..) {
        match contract::topology::stack_key(&n.kind, n.service_identity.as_deref()) {
            Some(sid) => {
                let sid = sid.to_owned();
                if !stacks.contains_key(&sid) {
                    stack_order.push(sid.clone());
                }
                stacks.entry(sid).or_default().push(n);
            }
            None => passthrough.push(n),
        }
    }

    let mut out: Vec<ClaimNode> = passthrough;
    for sid in stack_order {
        let mut members = stacks.remove(&sid).unwrap_or_default();
        members.sort_by_key(|a| a.label.to_lowercase());
        // Union every member's control pathways onto the stack node so callers
        // can tell which providers manage the stack as a whole.
        let mut controllers: Vec<Controller> = Vec::new();
        for m in &members {
            for c in &m.controllers {
                if !controllers.contains(c) {
                    controllers.push(c.clone());
                }
            }
        }
        // Stack display name: the last path segment of the compose working dir
        // (or the bare project name), whichever the service_identity encodes —
        // strip the host-scope prefix and any leading path.
        let label = stack_label(&sid);
        let identity = stack_node_id(&sid, reported, lookup);
        // runs_on / provider_instance describe the stack via its members; take
        // them from the first member so the stack parents to the right host.
        let runs_on = members.first().and_then(|m| m.runs_on.clone());
        let provider = members
            .first()
            .map(|m| m.provider.clone())
            .unwrap_or_default();
        let provider_instance = members
            .first()
            .map(|m| m.provider_instance.clone())
            .unwrap_or_default();
        out.push(ClaimNode {
            identity,
            label,
            kind: "stack".to_owned(),
            provider,
            provider_instance,
            native_id: sid.clone(),
            runs_on,
            endpoints: Vec::new(),
            routes: contract::topology::Routes::default(),
            image: None,
            labels: BTreeMap::new(),
            service_role: None,
            service: None,
            service_identity: Some(sid),
            state: None,
            controllers,
            children: members,
        });
    }
    out.sort_by_key(|a| a.label.to_lowercase());
    *nodes = out;
}

/// Human label for a synthesized stack from its `service_identity` key. The key
/// is `"<host>\u{1f}<signal>"` where signal is a compose working dir or project
/// name; the label is the final path segment of the signal.
fn stack_label(service_identity: &str) -> String {
    let signal = service_identity
        .split('\u{1f}')
        .next_back()
        .unwrap_or(service_identity);
    signal
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(signal)
        .to_owned()
}

/// Container names compared for cross-provider identity: case-folded, with the
/// leading `/` docker sometimes prefixes stripped.
fn norm_container_name(s: &str) -> String {
    s.trim_start_matches('/').to_lowercase()
}

/// The real-world-entity identity key for cross-provider merging, scoped to one
/// host (this runs per-parent). Two claims that resolve to the SAME key denote
/// the SAME physical/logical thing seen by different providers/instances and
/// MUST collapse to one node — NOT stay separate because their
/// `provider_instance` differs (that produced the fleet's double-counted guests:
/// each emitted every running guest, minting distinct uuids). Identity is the
/// entity, never the reporter.
///
/// - `container` → normalized container name (docker socket, dockge, and the
///   unraid GraphQL collector all agree on the name; the container id is not
///   exposed by every provider, the name is the reliable cross-provider join).
/// - `vm`/`lxc` → the provider-native id (the PVE vmid is cluster-unique and
///   identical across every reader), falling back to the normalized name for a
///   provider that can't supply an id.
/// - everything else (`stack`, …) → `None`: not a shared-control atom, passes
///   through untouched.
fn entity_merge_key(n: &ClaimNode) -> Option<String> {
    match n.kind.as_str() {
        "container" => Some(format!("container\u{1}{}", norm_container_name(&n.label))),
        "vm" | "lxc" => {
            let ident = if n.native_id.is_empty() {
                norm_container_name(&n.label)
            } else {
                n.native_id.to_lowercase()
            };
            // Group vm+lxc together under one guest namespace: a single PVE vmid
            // is one guest regardless of how a reader typed it.
            Some(format!("guest\u{1}{ident}"))
        }
        _ => None,
    }
}

/// Merge nodes that denote the SAME real entity across providers/instances,
/// unioning their control pathways and facets. Covers containers (docker /
/// dockge / unraid) AND guests (vm/lxc reported by both the pmxcfs conf-reader
/// and the proxmox API). `stack` and other non-atoms pass through untouched.
///
/// Deterministic: the representative is the node with the smallest
/// `(provider, provider_instance)`; every descriptive facet the rep lacks is
/// filled from a sibling, list facets (addresses/endpoints/labels) are unioned,
/// run-state prefers `running` (a live reader beats a config-only reader), and
/// `controllers` preserve every reporting pathway.
fn consolidate_controllers(nodes: &mut Vec<ClaimNode>) {
    let mut groups: BTreeMap<String, Vec<ClaimNode>> = BTreeMap::new();
    let mut passthrough: Vec<ClaimNode> = Vec::new();
    for n in nodes.drain(..) {
        match entity_merge_key(&n) {
            Some(key) => groups.entry(key).or_default().push(n),
            None => passthrough.push(n),
        }
    }
    let mut merged: Vec<ClaimNode> = Vec::new();
    for group in groups.into_values() {
        let mut group = group;
        group.sort_by(|a, b| {
            (a.provider.as_str(), a.provider_instance.as_str())
                .cmp(&(b.provider.as_str(), b.provider_instance.as_str()))
        });
        let Some(mut rep) = group.first().cloned() else {
            continue;
        };
        let mut controllers: Vec<Controller> = Vec::new();
        for m in &group {
            for c in &m.controllers {
                if !controllers.contains(c) {
                    controllers.push(c.clone());
                }
            }
            if rep.service.is_none() && m.service.is_some() {
                rep.service.clone_from(&m.service);
                rep.service_role = m.service_role.clone().or_else(|| rep.service_role.clone());
            }
            // Run-state: a live reader (`running`) wins over a config-only
            // reader that reports nothing/`unknown`, whichever order they merge.
            if (m.state.as_deref() == Some("running") || rep.state.is_none())
                && let Some(s) = m.state.clone()
            {
                rep.state = Some(s);
            }
            if rep.image.is_none() && m.image.is_some() {
                rep.image.clone_from(&m.image);
            }
            if rep.service_identity.is_none() && m.service_identity.is_some() {
                rep.service_identity.clone_from(&m.service_identity);
            }
            if rep.runs_on.is_none() && m.runs_on.is_some() {
                rep.runs_on.clone_from(&m.runs_on);
            }
            // Union list facets so one provider's routes and another's
            // ports/labels/icons all survive on the single unified node.
            // `Routes::push` dedups by (kind, value), so no explicit guard.
            for a in &m.routes {
                rep.routes.push(a.clone());
            }
            for e in &m.endpoints {
                if !rep.endpoints.contains(e) {
                    rep.endpoints.push(e.clone());
                }
            }
            for (k, v) in &m.labels {
                rep.labels.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        rep.controllers = controllers;
        merged.push(rep);
    }
    merged.append(&mut passthrough);
    merged.sort_by_key(|a| a.label.to_lowercase());
    *nodes = merged;
}

/// Recursively materialize a node and its descendants. `visited` guards
/// against cycles (shouldn't happen with current inference rules).
fn build_node(
    inst: &MeshInstance,
    children_of: &HashMap<String, Vec<MeshInstance>>,
    claim_children: &HashMap<String, Vec<ClaimNode>>,
    visited: &mut HashSet<String>,
) -> InventoryNode {
    visited.insert(inst.peer_id.clone());
    let kids = children_of
        .get(&inst.peer_id)
        .map_or_else(<&[MeshInstance]>::default, Vec::as_slice);
    let mut children: Vec<InventoryNode> = Vec::new();
    for k in kids {
        if !visited.contains(&k.peer_id) {
            children.push(build_node(k, children_of, claim_children, visited));
        }
    }
    // Non-peer claim entities render as children after the peer children. A
    // `stack` claim carries its container children nested; materialize them so
    // the tree shows host → stack → containers.
    if let Some(claims) = claim_children.get(&inst.peer_id) {
        for c in claims {
            children.push(claim_to_node(c));
        }
    }
    // The inventory graph carries identity + lean topology facts only; the fat
    // host snapshot + time-series are explicit drill-in calls
    // (`system.info.detail` / `system.history`), never bundled here.
    InventoryNode {
        source: NodeSource::Peer(Box::new(inst.clone())),
        children,
    }
}

/// Materialize a [`ClaimNode`] (and any nested stack children) into an
/// [`InventoryNode`]. A stack node's `children` become nested inventory nodes;
/// the stack node itself keeps an empty `children` vec on the `ClaimNode` copy
/// stored in `source` so the nested containers aren't duplicated on the wire.
fn claim_to_node(c: &ClaimNode) -> InventoryNode {
    let mut bare = c.clone();
    let nested = std::mem::take(&mut bare.children);
    InventoryNode {
        source: NodeSource::Claim(Box::new(bare)),
        children: nested.iter().map(claim_to_node).collect(),
    }
}

/// Bucket roots by cluster. Named clusters alphabetical; ungrouped bucket
/// (None) trails. When no clusters are configured, returns a single
/// ungrouped bucket holding every root.
fn bucket_roots(
    roots: &[MeshInstance],
    children_of: &HashMap<String, Vec<MeshInstance>>,
    claim_children: &HashMap<String, Vec<ClaimNode>>,
    cluster_by_peer: &BTreeMap<String, String>,
    summaries: &HashMap<String, ClusterSummary>,
) -> Vec<InventoryCluster> {
    let mut visited: HashSet<String> = HashSet::new();

    // Only fall back to a single ungrouped bucket when there is NO cluster
    // signal at all — neither a roster summary nor a self-reported
    // `system.cluster`. Summaries may be empty while peers still self-report
    // a cluster name (mesh vantage without the proxmox plugin); those still
    // group, with `summary: None`.
    if cluster_by_peer.is_empty() {
        let nodes: Vec<InventoryNode> = roots
            .iter()
            .map(|r| build_node(r, children_of, claim_children, &mut visited))
            .collect();
        return vec![InventoryCluster {
            name: None,
            summary: None,
            roots: nodes,
        }];
    }

    let mut buckets: HashMap<Option<String>, Vec<InventoryNode>> = HashMap::new();
    let mut seen_keys: Vec<Option<String>> = Vec::new();
    for root in roots {
        let cname = cluster_by_peer.get(&root.peer_id).cloned();
        if !buckets.contains_key(&cname) {
            seen_keys.push(cname.clone());
        }
        let node = build_node(root, children_of, claim_children, &mut visited);
        buckets.entry(cname).or_default().push(node);
    }

    let mut named: Vec<String> = seen_keys.iter().filter_map(Clone::clone).collect();
    named.sort();
    let has_ungrouped = seen_keys.iter().any(Option::is_none);

    let mut out: Vec<InventoryCluster> = Vec::new();
    for n in named {
        let summary = summaries.get(&n).cloned();
        let nodes = buckets.remove(&Some(n.clone())).unwrap_or_default();
        out.push(InventoryCluster {
            name: Some(n),
            summary,
            roots: nodes,
        });
    }
    if has_ungrouped {
        let nodes = buckets.remove(&None).unwrap_or_default();
        out.push(InventoryCluster {
            name: None,
            summary: None,
            roots: nodes,
        });
    }
    out
}

// Per-node drill-down (former `inventory.detail`) is retired: the mesh topology
// tree (`system.topology`) carries structure, and per-node richness comes from the
// level-specific detail verbs (`system.detail`, `service.status`).

/// Index a materialized tree by node id and record each node's parent id. Kept
/// for the topology-structure test below; the parent-inference forest it walks
/// still powers `system.topology`.
#[cfg(test)]
fn index_tree(
    node: &InventoryNode,
    parent: Option<&str>,
    by_id: &mut HashMap<String, InventoryNode>,
    parent_of: &mut HashMap<String, String>,
) {
    let id = node.id().unwrap_or_default().to_owned();
    if let Some(p) = parent {
        parent_of.insert(id.clone(), p.to_owned());
    }
    for child in &node.children {
        index_tree(child, Some(&id), by_id, parent_of);
    }
    by_id.insert(id, node.clone());
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use contract::TopologyClaim;
    use system::system_info_types::TopologyFacts;

    fn empty_sys() -> TopologyFacts {
        TopologyFacts::default()
    }

    /// The inventory graph carries the lean topology facts (identity + topology)
    /// verbatim — the fat host snapshot and time-series never ride the tree;
    /// they are explicit `system.info.detail` / `system.history` drill-ins.
    #[test]
    fn build_node_carries_lean_topology_facts() {
        let mut fat = inst("p1", "system", "host1");
        fat.system.as_mut().unwrap().primary_ipv4 = Some("10.0.0.1".into());
        let node = build_node(&fat, &HashMap::new(), &HashMap::new(), &mut HashSet::new());
        let NodeSource::Peer(p) = &node.source else {
            panic!("expected peer node");
        };
        let sys = p.system.as_ref().expect("system present");
        assert_eq!(
            sys.primary_ipv4.as_deref(),
            Some("10.0.0.1"),
            "lean topology facts must ride the graph node"
        );
    }

    fn inst(peer_id: &str, role: &str, hostname: &str) -> MeshInstance {
        let mut sys = empty_sys();
        sys.hostname = Some(hostname.to_owned());
        MeshInstance {
            id: peer_id.to_owned(),
            peer_id: peer_id.to_owned(),
            label: hostname.to_owned(),
            origin: String::new(),
            port: 12000,
            role: role.to_owned(),
            version: None,
            target: None,
            mode: None,
            channel: None,
            pinned_to: None,
            update_available: false,
            update_latest: None,
            update_checked_secs: None,
            health: "up".to_owned(),
            error: None,
            last_checked: Some(1_760_000_000),
            status: None,
            addresses: vec![],
            system: Some(sys),
            reachable_addrs: vec![],
            available_versions: vec![],
            state: mesh::SystemState::default(),
            last_seen_at: None,
            route: String::new(),
            disk: None,
            alerts: None,
            running: None,
            uptime_secs: None,
        }
    }

    fn with_iface_mac(mut i: MeshInstance, mac: &str) -> MeshInstance {
        i.system.as_mut().unwrap().macs.push(mac.to_owned());
        i
    }

    fn with_claim_mac(mut i: MeshInstance, mac: &str) -> MeshInstance {
        let sys = i.system.as_mut().unwrap();
        sys.claims.get_or_insert_default().push(TopologyClaim {
            kind: "guest".into(),
            id: "1".into(),
            name: "guest".into(),
            macs: vec![mac.to_owned()],
            provider: "test".into(),
            provider_instance: "local".into(),
            runs_on: None,
            ..Default::default()
        });
        i
    }

    /// Push a fully-specified claim (no MAC → never matches a peer) onto a peer.
    struct ClaimSpec<'a> {
        kind: &'a str,
        native_id: &'a str,
        name: &'a str,
        provider: &'a str,
        instance: &'a str,
        runs_on: Option<&'a str>,
    }

    fn with_claim(mut i: MeshInstance, spec: &ClaimSpec<'_>) -> MeshInstance {
        let sys = i.system.as_mut().unwrap();
        sys.claims.get_or_insert_default().push(TopologyClaim {
            kind: spec.kind.into(),
            id: spec.native_id.into(),
            name: spec.name.into(),
            macs: vec![],
            provider: spec.provider.into(),
            provider_instance: spec.instance.into(),
            runs_on: spec.runs_on.map(str::to_owned),
            ..Default::default()
        });
        i
    }

    fn bucket_empty(
        roots: &[MeshInstance],
        children_of: &HashMap<String, Vec<MeshInstance>>,
        claim_children: &HashMap<String, Vec<ClaimNode>>,
    ) -> Vec<InventoryCluster> {
        bucket_roots(
            roots,
            children_of,
            claim_children,
            &BTreeMap::new(),
            &HashMap::new(),
        )
    }

    #[test]
    fn single_root_no_children_emits_one_node() {
        let only = inst("only", "local", "only");
        let (roots, kids, claims) = build_forest(&[only], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        assert_eq!(out.len(), 1);
        assert!(out[0].name.is_none());
        assert_eq!(out[0].roots.len(), 1);
        assert_eq!(out[0].roots[0].id(), Some("only"));
        assert!(out[0].roots[0].children.is_empty());
    }

    #[test]
    fn root_with_two_children_sorted_alphabetic() {
        let host = with_claim_mac(inst("host", "local", "host"), "aa:bb:cc:dd:ee:01");
        let host = with_claim_mac(host, "aa:bb:cc:dd:ee:02");
        let kid_b = with_iface_mac(inst("kb", "system", "beta"), "aa:bb:cc:dd:ee:01");
        let kid_a = with_iface_mac(inst("ka", "system", "alpha"), "aa:bb:cc:dd:ee:02");
        let (roots, kids, claims) = build_forest(&[host, kid_b, kid_a], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].roots.len(), 1);
        let root = &out[0].roots[0];
        assert_eq!(root.id(), Some("host"));
        assert_eq!(root.children.len(), 2);
        assert_eq!(root.children[0].id(), Some("ka"));
        assert_eq!(root.children[1].id(), Some("kb"));
    }

    #[test]
    fn multi_root_local_first_then_alphabetic() {
        let a = inst("a", "system", "alpha");
        let local = inst("z", "local", "zulu");
        let m = inst("m", "system", "mike");
        let (roots, kids, claims) = build_forest(&[a, local, m], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        assert_eq!(out[0].roots.len(), 3);
        assert_eq!(out[0].roots[0].id(), Some("z"));
        assert_eq!(out[0].roots[1].id(), Some("a"));
        assert_eq!(out[0].roots[2].id(), Some("m"));
    }

    #[test]
    fn mac_inference_nests_child_under_host() {
        let host = with_claim_mac(inst("host", "system", "host"), "aa:bb:cc:dd:ee:01");
        let guest = with_iface_mac(inst("guest", "system", "guest"), "AA:BB:CC:DD:EE:01");
        let (roots, kids, claims) = build_forest(&[host, guest], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        assert_eq!(out[0].roots.len(), 1);
        assert_eq!(out[0].roots[0].id(), Some("host"));
        assert_eq!(out[0].roots[0].children.len(), 1);
        assert_eq!(out[0].roots[0].children[0].id(), Some("guest"));
    }

    #[test]
    fn parent_peer_id_override_takes_precedence_over_mac() {
        // Two potential hosts; child has MAC matching host_a's claim, but
        // parent_peer_id pins to host_b.
        let host_a = with_claim_mac(inst("host_a", "local", "ahost"), "aa:bb:cc:dd:ee:01");
        let host_b = inst("host_b", "system", "bhost");
        let mut guest = with_iface_mac(inst("guest", "system", "guest"), "aa:bb:cc:dd:ee:01");
        guest.system.as_mut().unwrap().parent_peer_id = Some("host_b".into());
        let (roots, kids, claims) = build_forest(&[host_a, host_b, guest], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        // Two roots: host_a and host_b. guest nests under host_b.
        let root_b = out[0]
            .roots
            .iter()
            .find(|n| n.id() == Some("host_b"))
            .unwrap();
        assert_eq!(root_b.children.len(), 1);
        assert_eq!(root_b.children[0].id(), Some("guest"));
        let root_a = out[0]
            .roots
            .iter()
            .find(|n| n.id() == Some("host_a"))
            .unwrap();
        assert!(root_a.children.is_empty());
    }

    #[test]
    fn orphan_with_unknown_parent_peer_id_surfaces_as_root() {
        let mut orphan = inst("orphan", "system", "orphan");
        orphan.system.as_mut().unwrap().parent_peer_id = Some("ghost".into());
        let (roots, kids, claims) = build_forest(&[orphan], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        assert_eq!(out[0].roots.len(), 1);
        assert_eq!(out[0].roots[0].id(), Some("orphan"));
    }

    #[test]
    fn nonpeer_claim_renders_as_leaf_child() {
        // A host reports a guest that does not run orca → synthetic leaf node.
        let host = with_claim(
            inst("host", "local", "host"),
            &ClaimSpec {
                kind: "lxc",
                native_id: "113",
                name: "jellyfin",
                provider: "proxmox",
                instance: "local",
                runs_on: None,
            },
        );
        let (roots, kids, claims) = build_forest(&[host], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        let root = &out[0].roots[0];
        assert_eq!(root.id(), Some("host"));
        assert_eq!(root.children.len(), 1);
        let child = &root.children[0];
        assert_eq!(
            child
                .claim()
                .and_then(|c| c.identity.pending())
                .map(|p| p.cause),
            Some(IdPendingCause::ClaimNotMinted)
        );
        let c = child.claim().expect("claim node");
        assert_eq!(c.label, "jellyfin");
        assert_eq!(c.kind, "lxc");
        assert_eq!(c.native_id, "113");
        assert!(child.peer().is_none());
    }

    /// Push a claim carrying a published endpoint (for correlation tests).
    fn with_claim_endpoint(
        mut i: MeshInstance,
        kind: &str,
        native_id: &str,
        name: &str,
        port: u16,
    ) -> MeshInstance {
        let sys = i.system.as_mut().unwrap();
        sys.claims.get_or_insert_default().push(TopologyClaim {
            kind: kind.into(),
            id: native_id.into(),
            name: name.into(),
            provider: "docker".into(),
            provider_instance: "local".into(),
            endpoints: vec![contract::topology::ClaimEndpoint {
                port,
                published_port: Some(port),
                protocol: "tcp".into(),
                host_ip: None,
            }],
            ..Default::default()
        });
        i
    }

    #[test]
    fn topology_is_tool_callable() {
        assert!(dispatch::tool_roles::is_tool_callable("system.topology"));
    }

    #[test]
    fn claim_labels_with_secret_names_or_values_are_redacted() {
        let mut host = with_claim_endpoint(
            inst("host", "local", "node-12"),
            "container",
            "abc123",
            "app",
            8080,
        );
        host.system.as_mut().unwrap().claims.as_mut().unwrap()[0].labels = BTreeMap::from([
            ("app".to_owned(), "media".to_owned()),
            (
                "traefik.http.middlewares.a.basicauth.users".to_owned(),
                "admin:$apr1$hash".to_owned(),
            ),
            (
                "notify.url".to_owned(),
                "https://discord.com/api/webhooks/1/abc".to_owned(),
            ),
        ]);
        let (roots, _, claims) = build_forest(&[host], &[]);
        let peer_labels = &roots[0].system.as_ref().unwrap().claims.as_ref().unwrap()[0].labels;
        let node_labels = &claims["host"][0].labels;
        for labels in [peer_labels, node_labels] {
            assert_eq!(labels["app"], "media");
            assert_eq!(
                labels["traefik.http.middlewares.a.basicauth.users"],
                utils::scrub::REDACTED
            );
            assert_eq!(labels["notify.url"], utils::scrub::REDACTED);
        }
    }

    fn reg(role: &str, host: &str, port: u16) -> contract::service_identity::ServiceRegistration {
        contract::service_identity::ServiceRegistration {
            role: role.into(),
            host: host.into(),
            port,
            provider: "sonarr".into(),
            version: None,
            primitives: Vec::new(),
        }
    }

    #[test]
    fn registration_correlates_to_claim_by_host_and_port() {
        let host = with_claim_endpoint(
            inst("host", "local", "node-12"),
            "container",
            "abc123",
            "sonarr",
            8989,
        );
        let regs = vec![reg("sonarr", "node-12", 8989)];
        let (roots, kids, claims) = build_forest(&[host], &regs);
        let out = bucket_empty(&roots, &kids, &claims);
        let child = &out[0].roots[0].children[0];
        let c = child.claim().expect("claim node");
        assert_eq!(c.service_role.as_deref(), Some("sonarr"));
        assert_eq!(c.service.as_ref().map(|s| s.role.as_str()), Some("sonarr"));
    }

    #[test]
    fn registration_with_wrong_port_does_not_correlate() {
        let host = with_claim_endpoint(
            inst("host", "local", "node-12"),
            "container",
            "abc123",
            "sonarr",
            8989,
        );
        let regs = vec![reg("sonarr", "node-12", 9999)];
        let (roots, kids, claims) = build_forest(&[host], &regs);
        let out = bucket_empty(&roots, &kids, &claims);
        let c = out[0].roots[0].children[0].claim().unwrap();
        assert!(c.service.is_none());
        assert!(c.service_role.is_none());
    }

    #[test]
    fn detail_traversal_yields_ancestors_and_descendants() {
        let claim_id = "0190aaaa-bbbb-7ccc-8ddd-000000000c01";
        let mut host = with_claim_endpoint(
            inst("host", "local", "node-12"),
            "container",
            "abc123",
            "sonarr",
            8989,
        );
        let claims = host.system.as_mut().unwrap().claims.as_mut().unwrap();
        claim_id.clone_into(&mut claims.last_mut().unwrap().uuid);
        let (roots, children_of, claim_children) = build_forest(&[host], &[]);
        let mut by_id = HashMap::new();
        let mut parent_of = HashMap::new();
        for root in &roots {
            let mut visited = HashSet::new();
            let tree = build_node(root, &children_of, &claim_children, &mut visited);
            index_tree(&tree, None, &mut by_id, &mut parent_of);
        }
        // The claim node's parent is the host peer.
        assert_eq!(parent_of.get(claim_id).map(String::as_str), Some("host"));
        // Host has the claim as a descendant; host itself has no parent (root).
        assert!(!parent_of.contains_key("host"));
        let host_node = &by_id["host"];
        assert_eq!(host_node.children.len(), 1);
        assert_eq!(host_node.children[0].id(), Some(claim_id));
    }

    #[test]
    fn claim_matching_a_peer_is_not_duplicated() {
        // host claims MAC ee:01; guest peer owns ee:01 → guest renders as a
        // real peer child, and the claim must NOT also synthesize a leaf.
        let host = with_claim_mac(inst("host", "local", "host"), "aa:bb:cc:dd:ee:01");
        let guest = with_iface_mac(inst("guest", "system", "guest"), "AA:BB:CC:DD:EE:01");
        let (roots, kids, claims) = build_forest(&[host, guest], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        let root = &out[0].roots[0];
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].id(), Some("guest"));
        assert!(root.children[0].peer().is_some());
    }

    #[test]
    fn runs_on_parents_claim_to_matching_peer() {
        // Two cluster peers both report the same guest (cluster-shared config);
        // runs_on pins it to the peer whose hostname matches.
        let a = with_claim(
            inst("a", "local", "alpha"),
            &ClaimSpec {
                kind: "vm",
                native_id: "200",
                name: "web",
                provider: "proxmox",
                instance: "local",
                runs_on: Some("beta"),
            },
        );
        let b = inst("b", "system", "beta");
        let (roots, kids, claims) = build_forest(&[a, b], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        let root_a = out[0].roots.iter().find(|n| n.id() == Some("a")).unwrap();
        let root_b = out[0].roots.iter().find(|n| n.id() == Some("b")).unwrap();
        // parented to beta (b) via runs_on, not to the reporting peer alpha (a).
        assert!(root_a.children.is_empty());
        assert_eq!(root_b.children.len(), 1);
        assert_eq!(
            root_b.children[0].claim().map(|c| c.native_id.as_str()),
            Some("200")
        );
    }

    #[test]
    fn cluster_shared_claim_deduped_across_reporting_peers() {
        // Three cluster peers each report the SAME guest (shared pmxcfs), all
        // runs_on=None → one synthetic node total, deterministically under the
        // lexicographically-smallest reporting hostname.
        let mk = |peer: &str, host: &str| {
            with_claim(
                inst(peer, "system", host),
                &ClaimSpec {
                    kind: "lxc",
                    native_id: "110",
                    name: "plex",
                    provider: "proxmox",
                    instance: "local",
                    runs_on: None,
                },
            )
        };
        let (roots, kids, claims) = build_forest(
            &[mk("p3", "gamma"), mk("p1", "alpha"), mk("p2", "beta")],
            &[],
        );
        let out = bucket_empty(&roots, &kids, &claims);
        let total_claims: usize = out[0]
            .roots
            .iter()
            .map(|r| r.children.iter().filter(|c| c.claim().is_some()).count())
            .sum();
        assert_eq!(total_claims, 1);
        // under "alpha" (p1), the smallest reporting hostname.
        let root_a = out[0].roots.iter().find(|n| n.id() == Some("p1")).unwrap();
        assert_eq!(root_a.children.len(), 1);
        assert_eq!(
            root_a.children[0].claim().map(|c| c.native_id.as_str()),
            Some("110")
        );
    }

    #[derive(Clone, Copy)]
    struct ContainerClaim<'a> {
        native_id: &'a str,
        name: &'a str,
        provider: &'a str,
        instance: &'a str,
        uuid: &'a str,
        service_identity: Option<&'a str>,
    }

    fn with_container_claim(
        mut i: MeshInstance,
        container_claim: ContainerClaim<'_>,
    ) -> MeshInstance {
        let ContainerClaim {
            native_id,
            name,
            provider,
            instance,
            uuid,
            service_identity,
        } = container_claim;
        let sys = i.system.as_mut().unwrap();
        sys.claims.get_or_insert_default().push(TopologyClaim {
            kind: "container".into(),
            id: native_id.into(),
            uuid: uuid.into(),
            name: name.into(),
            provider: provider.into(),
            provider_instance: instance.into(),
            service_identity: service_identity.map(str::to_owned),
            ..Default::default()
        });
        i
    }

    /// (a) The same logical container reported by two providers (docker socket
    /// AND dockge) carries ONE shared uuidv7. It must collapse to a single node
    /// whose `controllers` enumerate both pathways — never two parallel nodes.
    #[test]
    fn two_container_reps_same_uuid_collapse_to_one() {
        let shared_uuid = "0190aaaa-bbbb-7ccc-8ddd-eeeeeeeeeeee";
        let host = with_container_claim(
            inst("host", "local", "host"),
            ContainerClaim {
                native_id: "abc123",
                name: "jellyfin",
                provider: "docker",
                instance: "local",
                uuid: shared_uuid,
                service_identity: None,
            },
        );
        let host = with_container_claim(
            host,
            ContainerClaim {
                native_id: "abc123",
                name: "jellyfin",
                provider: "dockge",
                instance: "instance1",
                uuid: shared_uuid,
                service_identity: None,
            },
        );
        let claims = synthesize_claim_nodes(&[host], &[]);
        let kids = claims.get("host").expect("host has claims");
        assert_eq!(kids.len(), 1, "two reps must collapse to one node");
        let node = &kids[0];
        assert_eq!(
            node.identity.id().map(utils::id::Id::as_str),
            Some(shared_uuid)
        );
        let providers: HashSet<&str> = node
            .controllers
            .iter()
            .map(|c| c.provider.as_str())
            .collect();
        assert!(providers.contains("docker"));
        assert!(providers.contains("dockge"), "both pathways preserved");
    }

    /// (b) Two container claims sharing a `service_identity` nest under ONE
    /// synthesized `stack` node — docker and dockge claims dedup onto the same
    #[test]
    fn two_claims_sharing_service_identity_nest_under_one_stack() {
        let sid = "host1\u{1f}/opt/stacks/arr";
        let host = with_container_claim(
            inst("host", "local", "host"),
            ContainerClaim {
                native_id: "aaa",
                name: "sonarr",
                provider: "docker",
                instance: "local",
                uuid: "0190aaaa-bbbb-7ccc-8ddd-000000000a01",
                service_identity: Some(sid),
            },
        );
        let host = with_container_claim(
            host,
            ContainerClaim {
                native_id: "bbb",
                name: "radarr",
                provider: "docker",
                instance: "local",
                uuid: "0190aaaa-bbbb-7ccc-8ddd-000000000a02",
                service_identity: Some(sid),
            },
        );
        let claims = synthesize_claim_nodes_with(&[host], &[], &|_| Ok(None));
        let kids = claims.get("host").expect("host has claims");
        // Exactly one top-level node under the host: the stack.
        assert_eq!(kids.len(), 1, "both containers roll up into one stack");
        let stack = &kids[0];
        assert_eq!(stack.kind, "stack");
        assert_eq!(stack.service_identity.as_deref(), Some(sid));
        assert_eq!(stack.label, "arr");
        // Both containers nested under it.
        assert_eq!(stack.children.len(), 2);
        let names: HashSet<&str> = stack.children.iter().map(|c| c.label.as_str()).collect();
        assert!(names.contains("sonarr"));
        assert!(names.contains("radarr"));
    }

    fn arr_stack_host(stack_uuid: Option<&str>) -> MeshInstance {
        let sid = "host1\u{1f}/opt/stacks/arr";
        let mut host = inst("host", "local", "host");
        for (native_id, uuid) in [
            ("aaa", "0190aaaa-bbbb-7ccc-8ddd-000000000d01"),
            ("bbb", "0190aaaa-bbbb-7ccc-8ddd-000000000d02"),
        ] {
            host = with_container_claim(
                host,
                ContainerClaim {
                    native_id,
                    name: native_id,
                    provider: "docker",
                    instance: "local",
                    uuid,
                    service_identity: Some(sid),
                },
            );
            let claims = host.system.as_mut().unwrap().claims.as_mut().unwrap();
            claims.last_mut().unwrap().stack_uuid = stack_uuid.map(|u| u.parse().unwrap());
        }
        host
    }

    fn arr_stack(
        host: &MeshInstance,
        lookup: &impl Fn(&str) -> Result<Option<utils::id::Id>>,
    ) -> ClaimNode {
        let claims = synthesize_claim_nodes_with(std::slice::from_ref(host), &[], lookup);
        let stack = claims["host"][0].clone();
        assert_eq!(stack.kind, "stack");

        stack
    }

    fn pending_cause(stack: &ClaimNode) -> Option<IdPendingCause> {
        stack.identity.pending().map(|p| p.cause)
    }

    #[test]
    fn a_stack_takes_the_id_its_reporter_minted_on_every_call() {
        let reported = "0190aaaa-bbbb-7ccc-8ddd-000000000d10";
        let host = arr_stack_host(Some(reported));
        let first = arr_stack(&host, &|_| Ok(None));
        assert_eq!(
            first.identity.id().map(utils::id::Id::as_str),
            Some(reported)
        );
        assert_eq!(
            arr_stack(&host, &|_| Ok(None)).identity.id(),
            first.identity.id()
        );
        let json = serde_json::to_string(&first).unwrap();
        assert!(json.contains(&format!("\"id\":\"{reported}\"")), "{json}");
        assert!(!json.contains("idPending"), "{json}");
    }

    #[test]
    fn a_stack_keeps_the_id_this_hub_already_holds() {
        let held: utils::id::Id = "0190aaaa-bbbb-7ccc-8ddd-000000000d11".parse().unwrap();
        let host = arr_stack_host(Some("0190aaaa-bbbb-7ccc-8ddd-000000000d12"));
        let kept = held.clone();
        assert_eq!(
            arr_stack(&host, &move |_| Ok(Some(kept.clone())))
                .identity
                .id()
                .cloned(),
            Some(held)
        );
    }

    #[test]
    fn an_unminted_stack_id_is_pending_with_a_typed_cause_and_remedy() {
        let host = arr_stack_host(None);
        let unminted = arr_stack(&host, &|_| Ok(None));
        assert_eq!(
            pending_cause(&unminted),
            Some(IdPendingCause::StackNotMinted)
        );
        let remedy = &unminted.identity.pending().unwrap().remedy;
        assert_eq!(remedy.id, "topology.id_pending");
        assert!(!remedy.actions.is_empty());
        let unreadable = arr_stack(&host, &|_| anyhow::bail!("secret db path"));
        assert_eq!(
            pending_cause(&unreadable),
            Some(IdPendingCause::StackIdsUnreadable)
        );
        let json = serde_json::to_string(&unreadable).unwrap();
        assert!(!json.contains("secret db path"), "{json}");
        assert!(json.contains("orca db detail"), "{json}");
        assert!(!json.contains("\"tool\":\"db.detail\""), "{json}");
        let reported = arr_stack_host(Some("0190aaaa-bbbb-7ccc-8ddd-000000000d13"));
        assert_eq!(
            pending_cause(&arr_stack(&reported, &|_| anyhow::bail!("db down"))),
            Some(IdPendingCause::StackIdsUnreadable),
            "an unreadable hub id never falls back to the reporter's"
        );
        assert!(
            json.contains("\"cause\":\"stack_ids_unreadable\""),
            "{json}"
        );
    }

    #[test]
    fn topology_reads_stack_ids_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            let conn = db::open_default().unwrap();
            db::schema_fragments::apply_fragments(&conn).unwrap();
            let rows = || -> i64 {
                conn.query_row(
                    "SELECT (SELECT COUNT(*) FROM unit_identities) + (SELECT COUNT(*) FROM claim_identity)",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            let unseen = arr_stack_host(None);
            assert_eq!(
                pending_cause(&arr_stack(&unseen, &system::unit_identity::lookup)),
                Some(IdPendingCause::StackNotMinted)
            );
            assert_eq!(rows(), 0);
            let minted =
                system::unit_identity::resolve_or_mint("host1\u{1f}/opt/stacks/arr").unwrap();
            let before = rows();
            let first = arr_stack(&unseen, &system::unit_identity::lookup);
            assert_eq!(first.identity.id(), Some(&minted));
            let (roots, kids, claims) = build_forest(std::slice::from_ref(&unseen), &[]);
            let tree = bucket_empty(&roots, &kids, &claims);
            assert_eq!(tree[0].roots[0].children[0].id(), Some(minted.as_str()));
            assert_eq!(rows(), before);
        });
    }

    #[test]
    fn container_without_service_identity_stays_a_leaf() {
        let host = with_container_claim(
            inst("host", "local", "host"),
            ContainerClaim {
                native_id: "solo",
                name: "adguard",
                provider: "docker",
                instance: "local",
                uuid: "0190aaaa-bbbb-7ccc-8ddd-000000000b01",
                service_identity: None,
            },
        );
        let claims = synthesize_claim_nodes(&[host], &[]);
        let kids = claims.get("host").expect("host has claims");
        assert_eq!(kids.len(), 1);
        assert_eq!(kids[0].kind, "container");
        assert!(kids[0].children.is_empty());
    }

    /// Set `routes` on the most recently pushed claim of a peer.
    fn with_claim_routes(mut i: MeshInstance, routes: contract::topology::Routes) -> MeshInstance {
        let claims = i.system.as_mut().unwrap().claims.as_mut().unwrap();
        claims.last_mut().unwrap().routes = routes;
        i
    }

    /// Set `state` on the most recently pushed claim of a peer.
    fn with_claim_state(mut i: MeshInstance, state: &str) -> MeshInstance {
        let claims = i.system.as_mut().unwrap().claims.as_mut().unwrap();
        claims.last_mut().unwrap().state = Some(state.to_owned());
        i
    }

    #[test]
    fn same_container_across_providers_merges_control_pathways() {
        // One host reports the same container name via docker AND unraid
        // (leading-slash and case variants) → one node carrying both control
        // pathways, so a caller can see it is controllable over "both".
        let host = with_claim(
            inst("host", "local", "host"),
            &ClaimSpec {
                kind: "container",
                native_id: "abc123",
                name: "Sonarr",
                provider: "docker",
                instance: "local",
                runs_on: None,
            },
        );
        let host = with_claim(
            host,
            &ClaimSpec {
                kind: "container",
                native_id: "def456",
                name: "/sonarr",
                provider: "unraid",
                instance: "tower",
                runs_on: None,
            },
        );
        let claims = synthesize_claim_nodes(std::slice::from_ref(&host), &[]);
        let nodes = claims.get("host").expect("claims under host");
        assert_eq!(
            nodes.len(),
            1,
            "docker+unraid container collapses to one node"
        );
        let mut provs: Vec<_> = nodes[0]
            .controllers
            .iter()
            .map(|c| c.provider.as_str())
            .collect();
        provs.sort_unstable();
        assert_eq!(provs, vec!["docker", "unraid"]);
    }

    #[test]
    fn proxmox_guest_reported_by_two_readers_dedups_to_one() {
        // The fleet double-count: the built-in pmxcfs conf-reader (instance
        // "local", NO runtime state) and the proxmox plugin API (instance
        // They must collapse to ONE node keyed on the entity (vmid), carrying
        // BOTH control pathways, with run-state resolved to `running`.
        let host = with_claim(
            inst("node-14", "local", "node-14"),
            &ClaimSpec {
                kind: "lxc",
                native_id: "101",
                name: "adguard",
                provider: "proxmox",
                instance: "local",
                runs_on: Some("node-14"),
            },
        );
        let host = with_claim(
            host,
            &ClaimSpec {
                kind: "lxc",
                native_id: "101",
                name: "adguard",
                provider: "proxmox",
                instance: "cluster-11",
                runs_on: Some("node-14"),
            },
        );
        let host = with_claim_state(host, "running");
        let claims = synthesize_claim_nodes(std::slice::from_ref(&host), &[]);
        let nodes = claims.get("node-14").expect("claims under node-14");
        assert_eq!(nodes.len(), 1, "two proxmox readers collapse to one guest");
        assert_eq!(
            nodes[0].state.as_deref(),
            Some("running"),
            "live API state wins over the config-only reader"
        );
        let mut insts: Vec<_> = nodes[0]
            .controllers
            .iter()
            .map(|c| c.provider_instance.as_str())
            .collect();
        insts.sort_unstable();
        assert_eq!(insts, vec!["cluster-11", "local"]);
    }

    #[test]
    fn distinct_guests_on_same_host_stay_separate() {
        // Different vmids are different guests — must NOT merge.
        let host = with_claim(
            inst("node-14", "local", "node-14"),
            &ClaimSpec {
                kind: "lxc",
                native_id: "101",
                name: "adguard",
                provider: "proxmox",
                instance: "cluster-11",
                runs_on: Some("node-14"),
            },
        );
        let host = with_claim(
            host,
            &ClaimSpec {
                kind: "vm",
                native_id: "105",
                name: "haos",
                provider: "proxmox",
                instance: "cluster-11",
                runs_on: Some("node-14"),
            },
        );
        let claims = synthesize_claim_nodes(std::slice::from_ref(&host), &[]);
        assert_eq!(claims.get("node-14").expect("claims").len(), 2);
    }

    #[test]
    fn distinct_containers_keep_separate_single_pathways() {
        let host = with_claim(
            inst("host", "local", "host"),
            &ClaimSpec {
                kind: "container",
                native_id: "a",
                name: "sonarr",
                provider: "docker",
                instance: "local",
                runs_on: None,
            },
        );
        let host = with_claim(
            host,
            &ClaimSpec {
                kind: "container",
                native_id: "b",
                name: "radarr",
                provider: "docker",
                instance: "local",
                runs_on: None,
            },
        );
        let claims = synthesize_claim_nodes(std::slice::from_ref(&host), &[]);
        let nodes = claims.get("host").expect("claims under host");
        assert_eq!(nodes.len(), 2);
        for n in nodes {
            assert_eq!(n.controllers.len(), 1, "single provider → single pathway");
        }
    }

    #[test]
    fn claim_routes_survive_into_synthesis_and_surface() {
        // A topology claim route is the schemeless mesh form tagged with its
        // provider source.
        let route = contract::topology::Route {
            source: Some("provider".into()),
            ..contract::topology::Route::mesh("lan_v4", "10.0.0.5", None)
        };
        let host = with_claim(
            inst("host", "local", "host"),
            &ClaimSpec {
                kind: "container",
                native_id: "abc123",
                name: "nginx",
                provider: "docker",
                instance: "local",
                runs_on: None,
            },
        );
        let host = with_claim_routes(host, contract::topology::Routes::from(vec![route.clone()]));

        // Synthesis: the ClaimNode carries the route.
        let nodes = synthesize_claim_nodes(std::slice::from_ref(&host), &[]);
        let cnode = &nodes["host"][0];
        assert_eq!(cnode.routes.len(), 1);
        assert_eq!(cnode.routes[0], route);

        // Surface: the materialized forest node carries the route too.
        let (roots, kids, claims) = build_forest(&[host], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        let snode = out[0].roots[0]
            .children
            .iter()
            .find(|n| n.claim().is_some_and(|c| c.native_id == "abc123"))
            .expect("claim surface node");
        let c = snode.claim().expect("claim node");
        assert_eq!(c.routes.len(), 1);
        assert_eq!(c.routes[0], route);
    }

    fn with_system_type(mut i: MeshInstance, t: &str) -> MeshInstance {
        i.system.as_mut().unwrap().system_type = Some(t.to_owned());
        i
    }

    fn with_cluster(mut i: MeshInstance, name: &str) -> MeshInstance {
        i.system.as_mut().unwrap().cluster = Some(name.to_owned());
        i
    }

    #[test]
    fn self_reported_cluster_groups_without_roster() {
        // No ClusterRoster (empty summaries), but peers gossip system.cluster —
        // the mesh-vantage path a laptop with no proxmox plugin relies on.
        let insts = vec![
            with_cluster(inst("a", "local", "alpha"), "ygg"),
            with_cluster(inst("b", "system", "beta"), "ygg"),
            inst("c", "system", "gamma"), // standalone, no cluster
        ];
        let (roots, kids, claims) = build_forest(&insts, &[]);
        let mut cbp = BTreeMap::new();
        augment_clusters_from_system(&insts, &mut cbp);
        let out = bucket_roots(&roots, &kids, &claims, &cbp, &HashMap::new());
        let ygg = out
            .iter()
            .find(|c| c.name.as_deref() == Some("ygg"))
            .unwrap();
        assert_eq!(ygg.roots.len(), 2);
        assert!(ygg.summary.is_none()); // no roster → no summary, still grouped
        let ungrouped = out.iter().find(|c| c.name.is_none()).unwrap();
        assert_eq!(ungrouped.roots.len(), 1);
        assert_eq!(ungrouped.roots[0].id(), Some("c"));
    }

    #[test]
    fn roster_cluster_wins_over_self_report() {
        // When both exist, the roster mapping takes precedence.
        let insts = vec![with_cluster(inst("a", "local", "alpha"), "self-name")];
        let mut cbp = BTreeMap::new();
        cbp.insert("a".to_owned(), "roster-name".to_owned());
        augment_clusters_from_system(&insts, &mut cbp);
        assert_eq!(cbp.get("a").map(String::as_str), Some("roster-name"));
    }

    #[test]
    fn empty_input_emits_empty_bucket() {
        let (roots, kids, claims) = build_forest(&[], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        assert_eq!(out.len(), 1);
        assert!(out[0].name.is_none());
        assert!(out[0].roots.is_empty());
    }

    // ── canonical peer id (task #17) ─────────────────────────────────────────

    #[test]
    fn virtualized_appliance_nests_under_its_hypervisor() {
        let node_13 = with_claim_mac(
            with_system_type(inst("node-13", "system", "node-13"), "proxmox-ve"),
            "bc:24:11:f8:0f:ac",
        );
        let nas_12 = with_iface_mac(
            with_system_type(inst("nas-12", "system", "nas-12"), "unraid"),
            "BC:24:11:F8:0F:AC",
        );
        let (roots, kids, claims) = build_forest(&[node_13, nas_12], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        let node_13_root = out[0]
            .roots
            .iter()
            .find(|n| n.id() == Some("node-13"))
            .unwrap();
        assert_eq!(
            node_13_root.children.len(),
            1,
            "the virtualized unraid nests"
        );
        assert_eq!(node_13_root.children[0].id(), Some("nas-12"));
    }

    #[test]
    fn real_vm_still_nests_under_hypervisor() {
        // The guard must not over-root: a real VM (kvm, no appliance
        // system_type) with a matching MAC still nests.
        let node_13 = with_claim_mac(
            with_system_type(inst("node-13", "system", "node-13"), "proxmox-ve"),
            "aa:bb:cc:dd:ee:02",
        );
        let mut node_11 = with_iface_mac(inst("node-11", "system", "node-11"), "aa:bb:cc:dd:ee:02");
        node_11.system.as_mut().unwrap().virtualization = Some("kvm".into());
        let (roots, kids, claims) = build_forest(&[node_13, node_11], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        let node_13_root = out[0]
            .roots
            .iter()
            .find(|n| n.id() == Some("node-13"))
            .unwrap();
        assert_eq!(node_13_root.children.len(), 1, "the vm nests");
        assert_eq!(node_13_root.children[0].id(), Some("node-11"));
    }

    #[test]
    fn peer_prefix_stripped_and_twins_collapse() {
        // One peer registered twice — secure `peer.<uuid>` + bare `<uuid>` —
        // must collapse to a single node keyed by the canonical bare uuid.
        let secure = inst("019e7105-abc", "system", "node-13");
        let bare = inst("019e7105-abc", "system", "node-13");
        let (roots, kids, claims) = build_forest(&[secure, bare], &[]);
        let out = bucket_empty(&roots, &kids, &claims);
        assert_eq!(out[0].roots.len(), 1, "secure/insecure twins collapse");
        assert_eq!(
            out[0].roots[0].id(),
            Some("019e7105-abc"),
            "identity is the bare uuidv7, never the peer.-prefixed form"
        );
    }

    #[test]
    fn clusters_named_alphabetic_then_ungrouped_last() {
        let a = inst("a", "system", "a"); // ungrouped
        let b = inst("b", "system", "b"); // cluster "zeta"
        let c = inst("c", "system", "c"); // cluster "alpha"
        let mut cluster_by_peer = BTreeMap::new();
        cluster_by_peer.insert("b".to_owned(), "zeta".to_owned());
        cluster_by_peer.insert("c".to_owned(), "alpha".to_owned());
        let mut summaries = HashMap::new();
        summaries.insert(
            "alpha".to_owned(),
            ClusterSummary {
                name: "alpha".into(),
                quorate: Some(true),
                online: 1,
                total: 1,
            },
        );
        summaries.insert(
            "zeta".to_owned(),
            ClusterSummary {
                name: "zeta".into(),
                quorate: Some(true),
                online: 1,
                total: 1,
            },
        );
        let (roots, kids, claims) = build_forest(&[a, b, c], &[]);
        let out = bucket_roots(&roots, &kids, &claims, &cluster_by_peer, &summaries);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].name.as_deref(), Some("alpha"));
        assert_eq!(out[0].roots.len(), 1);
        assert_eq!(out[0].roots[0].id(), Some("c"));
        assert_eq!(out[1].name.as_deref(), Some("zeta"));
        assert_eq!(out[1].roots[0].id(), Some("b"));
        assert!(out[2].name.is_none());
        assert_eq!(out[2].roots[0].id(), Some("a"));
    }
}
