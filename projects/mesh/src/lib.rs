//! Mesh / mesh tools surfaced to every tool surface (CLI + REST + MCP).

pub mod cli;
pub mod exec;
pub mod fleet_targets;
pub mod host_status_sweep;
pub mod host_status_writer;
pub mod topology_infer;

pub use db::replicate_engine::PeerSyncReport;

use serde::{Deserialize, Serialize};

use derive_tool::orca_tool;

// ── Args / Output types (shared by every surface) ────────────────

#[derive(Debug, Copy, Clone, clap::Args, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EmptyArgs {}

pub use utils::route::{Route, Routes};

/// Stamp the server-owned `kind_label` onto a mesh [`Route`] so every surface
/// renders identical channel text without re-implementing the switch per
/// client. The single label-stamping step reused by the local-row builder and
/// the peer-DTO shaping.
pub(crate) fn labeled(mut route: Route) -> Route {
    route.kind_label = Some(system::system_info::labels::addr_kind_label(&route.kind));
    route
}

#[derive(Serialize, Deserialize, schemars::JsonSchema, Clone, Copy, Debug)]
#[schemars(
    description = "Every member is mutually secure. Daemons that predate membership-as-trust still require both keys on a joined roster row, so `system.list` emits them only while the mesh still accepts unbound envelopes from such daemons (see [`trust_registry::require_bound`])."
)]
pub struct MemberTrustWire {
    local_secure: bool,
    peer_secure: bool,
}

impl Default for MemberTrustWire {
    fn default() -> Self {
        Self {
            local_secure: true,
            peer_secure: true,
        }
    }
}

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshPeerDto {
    #[serde(rename = "id", alias = "peer_id", alias = "peerId")]
    #[schemars(description = "Aliases decode rosters from peers that still emit `peer_id`.")]
    pub peer_id: String,
    pub hostname: String,
    #[serde(default, skip_serializing)]
    #[schemars(
        description = "Legacy single dial address. No longer serialized — every address now lives in `addresses` as an equal channel (there is no privileged \"primary\" address). Kept as a `serde(default)` inbound field so rosters from pre-collapse peers (which still send `addr`) still deserialize, and as an internal fallback until every peer advertises a full `addresses` snapshot. The shaping layer folds this value into `addresses` so nothing is lost when it stops being serialized."
    )]
    pub addr: String,
    pub port: u16,
    pub last_seen_at: i64,
    #[serde(flatten, skip_deserializing)]
    pub trust_wire: Option<MemberTrustWire>,
    #[schemars(description = "\"active\" | \"departed\".")]
    pub status: String,
    #[serde(default)]
    #[schemars(
        description = "Multi-channel routes (LAN v4/v6, Tailscale, FQDN, …) as shared [`Route`]s. May be empty for peers paired before slice 4 of the host-addressing plan landed."
    )]
    pub routes: Routes,
    #[serde(default)]
    #[schemars(
        description = "True for the synthetic local-host row prepended to `system.list`. Remote peers are always false. Lets UIs flag \"this is me\" without string matching the hostname."
    )]
    pub local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "`mesh/ping` succeeded inside the fanout budget. `None` when probing was skipped (e.g. departed peers); `Some(false)` when the dial errored."
    )]
    pub reachable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Round-trip latency of the `mesh/ping` probe, milliseconds.")]
    pub latency_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Error string from the probe path (ping / runtime-spec / update-check). First failure wins so the UI has one line to surface."
    )]
    pub probe_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Peer-reported `system.runtime-spec.version`.")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Peer-reported build target triple.")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Peer-reported \"embedded\" / \"disabled\" UI flag.")]
    pub frontend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Peer-reported daemon mode: \"daemon\" | \"parked\" | \"dev\".")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Peer-reported release channel.")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Peer-reported version pin if set.")]
    pub pinned_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Latest release tag visible to the peer on its channel. Pulled from `system.update-check`; `None` when the probe failed or timed out."
    )]
    pub update_latest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "True when an update is available for the peer (and not blocked by `pinned_to`)."
    )]
    pub update_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Age in seconds of the last successful `system.update {}` probe against this peer. `None` until the periodic probe has succeeded at least once (or for the synthetic local-host row)."
    )]
    pub update_checked_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Lean topology facts (hostname/type/cluster/virt/macs/claims/primary IPs) projected from the peer's `system.detail`. Drives parent-inference, cluster grouping, and host-card rendering without the fat host snapshot (which lives on `system.info.detail`). `None` when the probe failed."
    )]
    pub system: Option<system::system_info_types::TopologyFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Bootstrap-pubkey fingerprint of this peer, as known to the responder. Propagated through roster sync so peers learned via intermediary can transitively pin the fp instead of arriving with `None` — without this, mesh/exec from a roster-synced peer is refused with \"no pinned bootstrap key\" forever after."
    )]
    pub pubkey_fp: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "The system announced it is asleep. Nothing contacts it until it wakes, so `reachable` is left unset rather than reported as a failure."
    )]
    pub asleep: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Plugin tools loaded on this system. Only the responder's own row carries them; peers cache them so every member lists and routes them."
    )]
    pub plugin_tools: Vec<dispatch::peer_tools::PeerPluginTool>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "state", rename_all = "lowercase")]
#[schemars(
    description = "Unified mesh-membership view. Every row carries a `state` discriminant so callers see joined members, in-flight handshakes, and mDNS-discovered candidates in one shape. Replaces the previous trio of `system.peer.list`, `system.peer.discovery.list`, and `system.peer.handshake.list` (2026-05-28 consolidation)."
)]
pub enum MeshMember {
    #[serde(with = "legacy_id")]
    #[schemars(with = "Box<MeshPeerDto>")]
    #[schemars(
        description = "Paired mesh member — full mTLS peer with addressing, runtime info, and (when probed) ping latency + topology facts. Boxed because the joined row carries more fields than the other variants; without the indirection the whole enum pays that size on every row."
    )]
    Joined(Box<MeshPeerDto>),
    #[schemars(description = "Pending inbound or outbound offer — pairing handshake in progress.")]
    Handshaking(MeshPendingOfferDto),
    #[serde(with = "legacy_id")]
    #[schemars(with = "MeshDiscoveryRowDto")]
    #[schemars(description = "mDNS-discovered orca that is not yet paired.")]
    Discovered(MeshDiscoveryRowDto),
}

/// A roster row that also carries its system id under `peer_id`.
trait LegacyPeerId: Serialize {
    fn legacy_peer_id(&self) -> Option<&str>;
}

impl LegacyPeerId for MeshPeerDto {
    fn legacy_peer_id(&self) -> Option<&str> {
        Some(&self.peer_id)
    }
}

impl<T: LegacyPeerId> LegacyPeerId for Box<T> {
    fn legacy_peer_id(&self) -> Option<&str> {
        (**self).legacy_peer_id()
    }
}

impl LegacyPeerId for MeshDiscoveryRowDto {
    fn legacy_peer_id(&self) -> Option<&str> {
        self.peer_id.as_deref()
    }
}

/// Roster rows carry their id under both `id` and `peer_id`: peers on releases
/// that decode `peer_id` as a required field otherwise reject the whole roster.
/// Drop once every system runs a release that reads `id`.
mod legacy_id {
    use super::LegacyPeerId;
    use serde::{Deserialize, Serialize};

    pub(crate) fn serialize<T, S>(row: &T, serializer: S) -> Result<S::Ok, S::Error>
    where
        T: LegacyPeerId,
        S: serde::Serializer,
    {
        #[derive(Serialize)]
        struct WithLegacyId<'a, T> {
            #[serde(skip_serializing_if = "Option::is_none")]
            peer_id: Option<&'a str>,
            #[serde(flatten)]
            row: &'a T,
        }
        WithLegacyId {
            peer_id: row.legacy_peer_id(),
            row,
        }
        .serialize(serializer)
    }

    /// `peer_id` is an alias of `id`, so a row carrying both would be refused
    /// as a duplicate field; the copy is dropped when it agrees with `id`, and
    /// a row whose keys name different systems is refused.
    pub(crate) fn deserialize<'de, T, D>(deserializer: D) -> Result<T, D::Error>
    where
        T: serde::de::DeserializeOwned,
        D: serde::Deserializer<'de>,
    {
        let mut row = serde_json::Map::deserialize(deserializer)?;
        if let Some(id) = row.get("id").cloned() {
            for legacy in ["peer_id", "peerId"] {
                match row.remove(legacy) {
                    Some(other) if other != id => {
                        return Err(serde::de::Error::custom(format!(
                            "roster row `id` {id} and `{legacy}` {other} name different systems"
                        )));
                    }
                    _ => {}
                }
            }
        }
        serde_json::from_value(serde_json::Value::Object(row)).map_err(serde::de::Error::custom)
    }
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MeshListArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Return the pre-classified `snapshot` rollup (members + candidates + stale + inbound offers + clusters) instead of the thin paged roster."
    )]
    pub snapshot: bool,
    #[arg(long)]
    #[orca(
        description = "Return the fully-shaped `MeshInstance` roster for the systems UI instead of the thin paged roster. Wins over `snapshot` when both are set."
    )]
    pub instances: bool,
}

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshListOutput {
    pub members: Vec<MeshMember>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(
    description = "Shape returned by `system.list`. Defaults to the thin paged roster ([`MeshListOutput`]); the `snapshot`/`instances` flags fold the former `system.list --snapshot` / `system.list --instances` rollups into this one verb. Untagged so the default roster shape stays wire-identical for existing consumers (roster-sync deserializes [`MeshListOutput`] directly)."
)]
pub enum MeshListResult {
    Snapshot(Box<MeshSnapshotOutput>),
    Instances(Box<MeshInstancesOutput>),
    List(MeshListOutput),
}

// ── system.list --snapshot — pre-classified one-shot rollup for the systems UI ─────────
//
// `system.list` returns raw mesh state; the frontend then re-implements peer/
// candidate/stale/inbound-offer classification + cluster grouping in JS. That
// logic moves here so every surface gets the same shaped view and the systems
// page collapses from ~2000 lines to a thin renderer. The original JS
// source-of-truth (`refreshMeshPeers` + `refreshProxmoxClusters`) lived in the
// in-repo frontend, since extracted to the peacock plugin (argyle-labs/peacock).

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshCandidate {
    pub pubkey_fp: String,
    #[schemars(
        description = "The system id when announced; otherwise a UUID derived from `pubkey_fp`."
    )]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    pub can_invite: bool,
}

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshStaleRow {
    pub id: String,
    pub peer_id: String,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    #[schemars(description = "\"departed\" | \"orphan\" | \"stale self identity\".")]
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Unix seconds.")]
    pub last_seen_at: Option<i64>,
}

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshInboundOffer {
    pub offer_id: String,
    pub peer_hostname: String,
    pub peer_addr: String,
    pub peer_port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviter_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviter_peer_id: Option<String>,
    #[schemars(description = "Unix seconds.")]
    pub expires_at: i64,
    pub ttl_secs: i64,
}

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshSnapshotOutput {
    #[schemars(
        description = "Same shape as `system.list.members` — the UI reuses the existing type."
    )]
    pub members: Vec<MeshMember>,
    #[schemars(description = "mDNS-discovered, unclaimed, not a self-echo, not already paired.")]
    pub candidates: Vec<MeshCandidate>,
    #[schemars(
        description = "Departed joined peers + discovered orphans + stale self-identities."
    )]
    pub stale: Vec<MeshStaleRow>,
    #[schemars(description = "Handshaking offers whose `expires_at` is still in the future.")]
    pub inbound_offers: Vec<MeshInboundOffer>,
    #[schemars(description = "Plugin-neutral cluster roster (proxmox today; others later).")]
    pub clusters: Vec<contract::ClusterEntry>,
    #[schemars(
        description = "`peer_id` → cluster name for every joined peer matched to a cluster via IP-first then hostname. Only matches included."
    )]
    pub cluster_membership: std::collections::BTreeMap<String, String>,
}

const DISCOVERY_TTL_SECS: i64 = 900;

fn find_discovered<'a>(
    rows: &'a [::db::mesh::DiscoveryRow],
    id: &str,
    pinned_fp: impl Fn(&str) -> Result<Option<String>>,
) -> Result<&'a ::db::mesh::DiscoveryRow> {
    if let Some(row) = rows.iter().find(|r| r.candidate_id == id) {
        return Ok(row);
    }
    let claimants: Vec<&::db::mesh::DiscoveryRow> = rows
        .iter()
        .filter(|r| r.peer_id.as_deref().filter(|p| !p.is_empty()) == Some(id))
        .collect();
    let row = match claimants.as_slice() {
        [] => anyhow::bail!("no discovered candidate with id {id}"),
        [row] => *row,
        many => anyhow::bail!(
            "id {id} is claimed by {} discovered candidates; refusing to pick one",
            many.len()
        ),
    };
    if let Some(fp) = pinned_fp(id)?
        && fp != row.pubkey_fp
    {
        anyhow::bail!("discovered candidate {id} does not present its trusted pubkey");
    }
    Ok(row)
}

struct CandidateTarget {
    addr: String,
    port: Option<u16>,
    pubkey_fp: Option<String>,
}

#[derive(Debug)]
struct TargetRequest<'a> {
    action: &'a str,
    addr: Option<String>,
    id: Option<&'a str>,
    port: Option<u16>,
}

fn resolve_target(
    request: TargetRequest<'_>,
    rows: &[::db::mesh::DiscoveryRow],
    now_secs: i64,
    pinned_fp: impl Fn(&str) -> Result<Option<String>>,
) -> Result<CandidateTarget> {
    let TargetRequest {
        action,
        addr,
        id,
        port,
    } = request;
    let Some(id) = id else {
        let addr = addr.ok_or_else(|| {
            anyhow::anyhow!("system.join action={action} requires `addr` or `id`")
        })?;
        return Ok(CandidateTarget {
            addr,
            port,
            pubkey_fp: None,
        });
    };
    let row = find_discovered(rows, id, pinned_fp)?;
    let age = now_secs - row.last_seen_at;
    if age > DISCOVERY_TTL_SECS {
        anyhow::bail!("discovered candidate {id} was last seen {age}s ago; rediscover it first");
    }
    if let Some(addr) = addr
        && addr != row.addr
        && addr != format!("{}:{}", row.addr, row.port)
    {
        anyhow::bail!(
            "addr {addr} does not match discovered candidate {id} at {}",
            row.addr
        );
    }
    Ok(CandidateTarget {
        addr: row.addr.clone(),
        port: port.or(Some(row.port)),
        pubkey_fp: Some(row.pubkey_fp.clone()),
    })
}

fn candidate_target(
    action: &str,
    addr: Option<String>,
    id: Option<system::system_id::SystemId>,
    port: Option<u16>,
) -> Result<CandidateTarget> {
    let Some(id) = id else {
        return resolve_target(
            TargetRequest {
                action,
                addr,
                id: None,
                port,
            },
            &[],
            0,
            |_| Ok(None),
        );
    };
    ::db::pool::with_read_pooled_or_open(|conn| {
        let rows = ::db::mesh::list_discovery(conn)?;
        resolve_target(
            TargetRequest {
                action,
                addr,
                id: Some(id.as_str()),
                port,
            },
            &rows,
            utils::time::now_secs_since_epoch(),
            |peer_id| ::db::mesh::peerdb::pinned_pubkey_fp(conn, peer_id),
        )
    })
}

struct SnapshotParts {
    members: Vec<MeshMember>,
    candidates: Vec<MeshCandidate>,
    stale: Vec<MeshStaleRow>,
    inbound_offers: Vec<MeshInboundOffer>,
}

fn departed_row(p: &MeshPeerDto) -> Option<MeshStaleRow> {
    (!p.local && p.status != "active").then(|| MeshStaleRow {
        id: p.peer_id.clone(),
        peer_id: p.peer_id.clone(),
        hostname: if p.hostname.is_empty() {
            p.peer_id.clone()
        } else {
            p.hostname.clone()
        },
        addr: p.addr.clone(),
        port: p.port,
        reason: "departed".into(),
        last_seen_at: Some(p.last_seen_at),
    })
}

fn live_offer(o: &MeshPendingOfferDto, now_secs: i64) -> Option<MeshInboundOffer> {
    (o.expires_at > now_secs).then(|| MeshInboundOffer {
        offer_id: o.offer_id.clone(),
        peer_hostname: o.peer_hostname.clone(),
        peer_addr: o.peer_addr.clone(),
        peer_port: o.peer_port,
        inviter_id: o.inviter_peer_id.clone(),
        inviter_peer_id: o.inviter_peer_id.clone(),
        expires_at: o.expires_at,
        ttl_secs: o.ttl_secs,
    })
}

fn classify_discovered(
    d: &MeshDiscoveryRowDto,
    active_peer_ids: &std::collections::HashSet<String>,
    own_hostname: &str,
    parts: &mut SnapshotParts,
) {
    let peer_id = d.peer_id.clone().filter(|p| !p.is_empty());
    if peer_id
        .as_deref()
        .is_some_and(|pid| active_peer_ids.contains(pid))
    {
        return;
    }
    let is_self_echo = !own_hostname.is_empty() && d.hostname.to_lowercase() == own_hostname;
    if d.discovery_state == "unclaimed" && !is_self_echo {
        let Some(id) = peer_id
            .clone()
            .or_else(|| d.candidate_id.as_ref().map(ToString::to_string))
        else {
            tracing::warn!(
                pubkey_fp = %d.pubkey_fp,
                hostname = %d.hostname,
                "mesh: discovered candidate has no id; it is left out until its daemon reports a candidate id"
            );
            return;
        };
        parts.candidates.push(MeshCandidate {
            pubkey_fp: d.pubkey_fp.clone(),
            id,
            peer_id,
            hostname: d.hostname.clone(),
            addr: d.addr.clone(),
            port: d.port,
            can_invite: d.can_invite,
        });
    } else if let Some(pid) = peer_id {
        parts.stale.push(MeshStaleRow {
            id: pid.clone(),
            peer_id: pid,
            hostname: d.hostname.clone(),
            addr: d.addr.clone(),
            port: d.port,
            reason: if is_self_echo {
                "stale self identity".into()
            } else {
                "orphan".into()
            },
            last_seen_at: Some(d.last_seen_at),
        });
    }
}

fn classify_snapshot(members: Vec<MeshMember>, now_secs: i64) -> SnapshotParts {
    let own_hostname = members
        .iter()
        .find_map(|m| match m {
            MeshMember::Joined(p) if p.local => Some(p.hostname.to_lowercase()),
            MeshMember::Joined(_) | MeshMember::Handshaking(_) | MeshMember::Discovered(_) => None,
        })
        .unwrap_or_default();

    let active_peer_ids: std::collections::HashSet<String> = members
        .iter()
        .filter_map(|m| match m {
            MeshMember::Joined(p) if p.status == "active" => Some(p.peer_id.clone()),
            MeshMember::Joined(_) | MeshMember::Handshaking(_) | MeshMember::Discovered(_) => None,
        })
        .collect();

    let mut parts = SnapshotParts {
        members: Vec::new(),
        candidates: Vec::new(),
        stale: Vec::new(),
        inbound_offers: Vec::new(),
    };
    for m in &members {
        match m {
            MeshMember::Joined(p) => parts.stale.extend(departed_row(p)),
            MeshMember::Handshaking(o) => parts.inbound_offers.extend(live_offer(o, now_secs)),
            MeshMember::Discovered(d) => {
                classify_discovered(d, &active_peer_ids, &own_hostname, &mut parts);
            }
        }
    }
    parts.members = members;
    parts
}

struct ClusterIndex {
    by_ip: std::collections::HashMap<String, String>,
    by_host: std::collections::HashMap<String, String>,
}

impl ClusterIndex {
    fn new(clusters: &[contract::ClusterEntry]) -> Self {
        let mut index = Self {
            by_ip: std::collections::HashMap::new(),
            by_host: std::collections::HashMap::new(),
        };
        for entry in clusters {
            let Some(cname) = entry.name.as_deref() else {
                continue;
            };
            for n in &entry.nodes {
                if let Some(ip) = n.ip.as_deref() {
                    index
                        .by_ip
                        .entry(ip.to_owned())
                        .or_insert_with(|| cname.to_owned());
                }
                if !n.name.is_empty() {
                    index
                        .by_host
                        .entry(n.name.to_lowercase())
                        .or_insert_with(|| cname.to_owned());
                }
            }
        }
        index
    }

    fn cluster_of<'a>(
        &self,
        mut addresses: impl Iterator<Item = &'a str>,
        system: Option<&system::system_info_types::TopologyFacts>,
        fallback_host: &str,
    ) -> Option<&String> {
        if let Some(hit) = addresses.find_map(|a| self.by_ip.get(a)) {
            return Some(hit);
        }
        if let Some(hit) = system
            .and_then(|sys| sys.primary_ipv4.as_deref())
            .and_then(|ip| self.by_ip.get(ip))
        {
            return Some(hit);
        }
        let host = system
            .and_then(|s| s.hostname.as_deref())
            .unwrap_or(fallback_host)
            .to_lowercase();
        if host.is_empty() {
            None
        } else {
            self.by_host.get(&host)
        }
    }
}

#[must_use]
pub fn match_clusters_instances(
    instances: &[MeshInstance],
    clusters: &[contract::ClusterEntry],
) -> std::collections::BTreeMap<String, String> {
    let index = ClusterIndex::new(clusters);
    instances
        .iter()
        .filter_map(|inst| {
            index
                .cluster_of(
                    inst.addresses.iter().map(|a| a.value.as_str()),
                    inst.system.as_ref(),
                    &inst.label,
                )
                .map(|cname| (inst.peer_id.clone(), cname.clone()))
        })
        .collect()
}

fn match_clusters(
    members: &[MeshMember],
    clusters: &[contract::ClusterEntry],
) -> std::collections::BTreeMap<String, String> {
    let index = ClusterIndex::new(clusters);
    members
        .iter()
        .filter_map(|m| match m {
            MeshMember::Joined(p) => Some(p),
            MeshMember::Handshaking(_) | MeshMember::Discovered(_) => None,
        })
        .filter_map(|p| {
            index
                .cluster_of(
                    p.routes.iter().map(|a| a.value.as_str()),
                    p.system.as_ref(),
                    &p.hostname,
                )
                .map(|cname| (p.peer_id.clone(), cname.clone()))
        })
        .collect()
}

// ── system.list --instances — fully-shaped DTO for the systems UI ─────────────────────
//
// Returns a flat list of `MeshInstance` rows the frontend renders directly:
// local row + every active joined peer, plus the same candidate / stale /
// inbound-offer classification as `system.list --snapshot`. Replaces the client-side
// `seedInstancesFromLoad` / `seedInboundOffersFromLoad` / `reachableAddrs`
// utilities and the ~60-line bucketing block in `peers.svelte.ts`.

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema, Clone)]
pub struct MeshInstanceAddress {
    pub kind: String,
    pub kind_label: String,
    pub value: String,
}

#[derive(
    Serialize, Deserialize, schemars::JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Default,
)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Liveness of a roster row as orca sees it. `up`: answering. `asleep`: announced it is suspending, so nothing dials it. `busy`: a wake is in flight. `unreachable`: the last probe failed. `stale`: no fresh observation; `last_seen_at` says when it was last seen."
)]
pub enum SystemState {
    #[default]
    Up,
    Asleep,
    Busy,
    Unreachable,
    Stale,
}

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema, Clone)]
#[schemars(
    description = "Fully-shaped instance row the frontend systems UI renders directly, in the same camelCase wire form as the rest of the surface so the typed SDK from regen flows through unchanged."
)]
pub struct MeshInstance {
    pub id: String,
    pub peer_id: String,
    pub label: String,
    #[schemars(
        description = "For the synthetic local row this is emitted as `\"\"` — the frontend overwrites it with `window.location.origin` after fetch since the daemon doesn't know how the browser reached it. Remote rows carry the `addr:port` of the peer."
    )]
    pub origin: String,
    pub port: u16,
    #[schemars(
        description = "`\"local\"` for the synthetic self row, `\"system\"` for every paired peer."
    )]
    pub role: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_to: Option<String>,

    pub update_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_latest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_checked_secs: Option<u64>,

    #[schemars(description = "`\"up\"` | `\"down\"` | `\"unknown\"`.")]
    pub health: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Unix seconds when this row was assembled, the unit every other `system.list` timestamp uses."
    )]
    pub last_checked: Option<i64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,

    pub addresses: Vec<MeshInstanceAddress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<system::system_info_types::TopologyFacts>,

    #[schemars(
        description = "LAN addresses reachable by the browser. Computed server-side from `addresses` + `system` to replace the JS `reachableAddrs()` helper."
    )]
    pub reachable_addrs: Vec<String>,

    #[schemars(
        description = "Full version list from a `system.update {}` probe. Always empty on this endpoint — the page-level probe overlay populates it client-side."
    )]
    pub available_versions: Vec<system::update::VersionEntry>,

    #[serde(default)]
    pub state: SystemState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Unix seconds this system was last seen. Set when `state` is `stale`."
    )]
    pub last_seen_at: Option<i64>,
    #[serde(default)]
    #[schemars(
        description = "Address orca dials this system on: the last route that answered, else the first reachable address, else `origin`."
    )]
    pub route: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<system::host::DiskPressure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Active user-audience notifications on this system. Absent when the caller cannot read notifications or the system has not reported."
    )]
    pub alerts: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Whether the orca daemon is running, from the system's cached report."
    )]
    pub running: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
}

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshInstancesOutput {
    pub members: Vec<MeshInstance>,
    pub candidates: Vec<MeshCandidate>,
    pub stale: Vec<MeshStaleRow>,
    pub inbound_offers: Vec<MeshInboundOffer>,
}

/// Pure helper. Project a `MeshPeerDto` (or the synthetic local row) into the
/// frontend-shaped `MeshInstance`. Unit-tested.
fn build_instance(p: &MeshPeerDto, is_local: bool, now_secs: i64) -> MeshInstance {
    let role = if is_local { "local" } else { "system" };
    // Hard rule: ids are bare UUIDv7, never prefixed. Locality is carried
    // on the separate `role` field, so `id` and `peer_id` are simply the
    // machine's UUIDv7 — the same value the tree/roster exposes as a
    // selector, round-trippable with no `local:`/`system:` decoration.
    let peer_id = p.peer_id.clone();
    let id = p.peer_id.clone();
    let label = if p.hostname.is_empty() {
        p.peer_id.clone()
    } else {
        p.hostname.clone()
    };
    let origin = if is_local {
        String::new()
    } else {
        format!("{}:{}", p.addr, p.port)
    };
    let health = if is_local {
        // local health is filled in by the caller via the local probe; default
        // to "unknown" so a stale local row doesn't misreport.
        "unknown".to_owned()
    } else if p.asleep {
        "asleep".to_owned()
    } else if p.status == "active" {
        "up".to_owned()
    } else {
        "down".to_owned()
    };
    let addresses: Vec<MeshInstanceAddress> = p
        .routes
        .iter()
        .map(|a| MeshInstanceAddress {
            kind: a.kind.clone(),
            kind_label: a.kind_label.clone().unwrap_or_default(),
            value: a.value.clone(),
        })
        .collect();
    let reachable_addrs = reachable_addrs(
        &AddrFallback {
            label: &label,
            role,
            origin: &origin,
        },
        &addresses,
        p.system.as_ref(),
        p.port,
    );

    MeshInstance {
        id,
        peer_id,
        label,
        origin,
        port: p.port,
        role: role.into(),
        version: p.version.clone(),
        target: p.target.clone(),
        mode: p.mode.clone(),
        channel: p.channel.clone(),
        pinned_to: p.pinned_to.clone(),
        update_available: p.update_available.unwrap_or(false),
        update_latest: p.update_latest.clone(),
        update_checked_secs: p.update_checked_secs,
        health,
        error: None,
        last_checked: Some(now_secs),
        status: if is_local {
            None
        } else {
            Some(p.status.clone())
        },
        addresses,
        system: p.system.clone(),
        route: String::new(),
        reachable_addrs,
        available_versions: Vec::new(),
        state: system_state(p, is_local),
        last_seen_at: None,
        disk: None,
        alerts: None,
        running: None,
        uptime_secs: None,
    }
}

fn system_state(p: &MeshPeerDto, is_local: bool) -> SystemState {
    if is_local {
        return SystemState::Up;
    }
    if p.asleep {
        return SystemState::Asleep;
    }
    let waking = utils::reachability::reachability(&p.peer_id)
        .is_some_and(|r| r.state == utils::reachability::ReachState::Waking);
    if waking {
        return SystemState::Busy;
    }
    match p.reachable {
        Some(true) => SystemState::Up,
        Some(false) => SystemState::Unreachable,
        None => SystemState::Stale,
    }
}

fn resolve_route(inst: &mut MeshInstance, last_reached: Option<String>) {
    inst.route = last_reached
        .or_else(|| inst.reachable_addrs.first().cloned())
        .unwrap_or_else(|| inst.origin.clone());
}

fn apply_report(inst: &mut MeshInstance, report: Option<&system::host::ReportedHealth>) {
    let Some(r) = report else {
        return;
    };
    inst.disk.clone_from(&r.disk);
    inst.alerts = Some(r.alerts);
    inst.running = Some(r.running);
    inst.uptime_secs = r.uptime_seconds.and_then(|secs| u64::try_from(secs).ok());
}

fn newest_stale_per_id(stale: Vec<MeshStaleRow>, members: &[MeshInstance]) -> Vec<MeshStaleRow> {
    let member_ids: std::collections::HashSet<&str> =
        members.iter().map(|m| m.id.as_str()).collect();
    let mut kept: Vec<MeshStaleRow> = Vec::new();
    for row in stale {
        if member_ids.contains(row.id.as_str()) {
            continue;
        }
        match kept.iter_mut().find(|k| k.id == row.id) {
            Some(k) if row.last_seen_at.unwrap_or(0) > k.last_seen_at.unwrap_or(0) => *k = row,
            Some(_) => {}
            None => kept.push(row),
        }
    }
    kept
}

#[derive(Debug, Clone, Copy)]
struct AddrFallback<'a> {
    label: &'a str,
    role: &'a str,
    origin: &'a str,
}

fn reachable_addrs(
    fallback: &AddrFallback<'_>,
    addresses: &[MeshInstanceAddress],
    sys: Option<&system::system_info_types::TopologyFacts>,
    port: u16,
) -> Vec<String> {
    let AddrFallback {
        label,
        role,
        origin,
    } = *fallback;
    let v4 = addresses
        .iter()
        .find(|a| a.kind == "lan_v4")
        .map(|a| a.value.as_str())
        .or_else(|| sys.and_then(|s| s.primary_ipv4.as_deref()));
    let v6 = addresses
        .iter()
        .find(|a| a.kind == "lan_v6")
        .map(|a| a.value.as_str())
        .or_else(|| sys.and_then(|s| s.primary_ipv6.as_deref()));
    let mut out: Vec<String> = Vec::new();
    if let Some(v) = v4 {
        out.push(format!("{v}:{port}"));
    }
    if let Some(v) = v6 {
        out.push(format!("[{v}]:{port}"));
    }
    if !out.is_empty() {
        return out;
    }
    if let Some(fqdn) = sys.and_then(|s| s.fqdn.as_deref())
        && !fqdn.is_empty()
    {
        return vec![format!("{fqdn}:{port}")];
    }
    let is_ip = label.parse::<std::net::IpAddr>().is_ok();
    if !is_ip && role != "local" && !label.is_empty() {
        return vec![format!("{label}:{port}")];
    }
    vec![origin.to_owned()]
}

// ── system.join — unified pairing entry point ───────────────────────────────────
//
// `action` selects the pairing role:
//   "invite"  — inviter pushes offer to a discovered joiner  (needs `addr`)
//   "join"    — joiner pulls offer from an out-of-mDNS host  (needs `addr`)
//   "accept"  — joiner accepts a pending inbound offer        (needs `code`)

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Pairing path for `system.join`.")]
pub enum MeshCreateAction {
    #[default]
    #[orca(
        description = "Dial the inviter directly with an admin-issued join token (needs `addr` + `token`)."
    )]
    Join,
    #[orca(description = "Push an offer to an mDNS-discovered joiner (needs `addr`).")]
    Offer,
    #[orca(description = "Complete an out-of-band offer by its printed code (needs `code`).")]
    Accept,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[orca(
    description = "Union of args across the three pairing paths. Required fields are validated per `action` at dispatch (`join`/`offer` need `addr`; `accept` needs `code`)."
)]
#[derive(Debug)]
pub struct MeshCreateArgs {
    #[arg(long, default_value = "join")]
    #[orca(description = "`join` (default), `offer`, or `accept`.")]
    pub action: MeshCreateAction,
    #[arg(long)]
    #[orca(description = "(join/offer) Address to dial: host or `host:port`.")]
    pub addr: Option<String>,
    #[arg(long)]
    #[orca(description = "(join/offer) Override the mesh port. Defaults to `APP_PLUGIN_PORT`.")]
    pub port: Option<u16>,
    #[arg(long)]
    #[orca(description = "(accept) 6-char pairing code printed on the inviter's CLI.")]
    pub code: Option<String>,
    #[arg(long)]
    #[orca(
        description = "(join) Single-use join token issued by `system.mesh.update --action join_token` on the inviter."
    )]
    pub token: Option<String>,
    #[arg(long)]
    #[orca(
        description = "(join/offer) Candidate id from `system.list --snapshot`. With `addr`, the two must name the same candidate."
    )]
    pub id: Option<system::system_id::SystemId>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(
    description = "Tagged result of `system.join`: `join`/`accept` return the membership accept payload; `offer` returns the minted pairing code."
)]
pub enum MeshCreateOutput {
    Accept(MeshAcceptOutput),
    Offer(MeshOfferOutput),
}

// kept for internal use by accept path
#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshAcceptOutput {
    pub mesh_id: String,
    pub inviter_peer_id: String,
    pub inviter_hostname: String,
    pub inviter_addr: String,
    pub inviter_port: u16,
    pub secure: bool,
}

// ── mesh ping transport ───────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshSyncOutput {
    pub peers: Vec<PeerSyncReport>,
}

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshPingOutput {
    pub ok: bool,
    pub latency_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

// ── system.list --discovery ─────────────────────────────────────────────────────────────

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshDiscoveryRowDto {
    pub pubkey_fp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The UUIDv7 this host minted for the discovered candidate when it first saw it; the id to join it by when it advertises none. Absent from a daemon that predates candidate ids."
    )]
    pub candidate_id: Option<utils::id::Id>,
    #[serde(
        rename = "id",
        alias = "peer_id",
        alias = "peerId",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(description = "The discovered system's id, when it advertises one.")]
    pub peer_id: Option<String>,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    #[schemars(
        description = "mDNS-advertised membership: `\"unclaimed\"` or `\"mesh:<mesh_id>\"`. Named `discovery_state` (not `state`) so it doesn't collide with the `#[serde(tag = \"state\")]` discriminant on [`MeshMember`], which would otherwise clobber the `\"discovered\"` tag and break state filtering."
    )]
    pub discovery_state: String,
    pub can_invite: bool,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct MeshDiscoveryListOutput(pub Vec<MeshDiscoveryRowDto>);

// ── system.list --pending ──────────────────────────────────────────────────────────────

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshPendingOfferDto {
    pub offer_id: String,
    pub direction: String,
    pub peer_pubkey_fp: String,
    pub peer_hostname: String,
    pub peer_addr: String,
    pub peer_port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviter_peer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_id: Option<String>,
    pub expires_at: i64,
    pub ttl_secs: i64,
    pub created_at: i64,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct MeshPendingListOutput(pub Vec<MeshPendingOfferDto>);

// ── system.join --action offer ────────────────────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshOfferOutput {
    #[schemars(
        description = "Pairing code minted for this offer; show to the operator so they can run `system.join --action accept` on the joiner side."
    )]
    pub code: String,
    pub joiner_hostname: String,
    pub joiner_addr: String,
    pub joiner_port: u16,
    pub joiner_pubkey_fp: String,
    pub offer_id: String,
    pub expires_at: i64,
}

impl std::fmt::Debug for MeshOfferOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeshOfferOutput")
            .field("code", &"<redacted>")
            .field("joiner_hostname", &self.joiner_hostname)
            .field("joiner_addr", &self.joiner_addr)
            .field("joiner_port", &self.joiner_port)
            .field("joiner_pubkey_fp", &self.joiner_pubkey_fp)
            .field("offer_id", &self.offer_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshJoinTokenOutput {
    #[schemars(
        description = "Single-use token a joiner passes to `system.join --action join --token`."
    )]
    pub token: String,
    pub expires_at: i64,
}

impl std::fmt::Debug for MeshJoinTokenOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeshJoinTokenOutput")
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

// ── system.mesh.delete (kick / leave / forget) ───────────────────────────────────────

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Target selector for `system.mesh.delete`.")]
pub enum MeshDeleteAction {
    #[default]
    #[orca(description = "Evict a paired peer (needs `id`).")]
    Kick,
    #[orca(description = "Voluntary self exit. LOCAL-ONLY.")]
    Leave,
    #[orca(description = "Hard-delete a stale/orphan peer mesh-wide (needs `id`).")]
    Forget,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MeshDeleteArgs {
    #[arg(long, default_value = "kick")]
    #[orca(description = "`kick` (default), `leave`, or `forget`.")]
    pub action: MeshDeleteAction,
    // Aliases: pre-rename daemons send `peer_id` over the mesh.
    #[arg(long)]
    #[serde(alias = "peerId", alias = "peer_id")]
    #[orca(
        description = "(kick/forget) System to remove. Accepts an id of any UUID version so rows from before UUIDv7 can still be removed."
    )]
    pub id: Option<utils::id::Id<system::system_id::LegacySystem>>,
    #[arg(long)]
    #[orca(
        description = "(forget) A stored id spelled exactly as its row holds it — uppercase, braced, or URN — for a row whose id is not canonical. Use instead of `id`."
    )]
    pub stored_id: Option<utils::id::Id<system::system_id::StoredSystem>>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(description = "Tagged result of `system.mesh.delete`.")]
pub enum MeshDeleteOutput {
    Kick(MeshLeaveOutput),
    Leave(MeshLeaveSelfOutput),
    Forget(MeshForgetOutput),
}

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshLeaveOutput {
    pub peer_id: String,
    pub notify_result: String,
    pub rows_removed: u32,
}

// ── mesh.leave (voluntary self exit) ──────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshLeaveSelfResult {
    pub peer_id: String,
    pub notify_result: String,
}

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshLeaveSelfOutput {
    #[schemars(
        description = "Number of peer rows removed from `mesh_peers` (one per paired peer)."
    )]
    pub rows_removed: u32,
    pub peers: Vec<MeshLeaveSelfResult>,
}

// ── mesh.recover ──────────────────────────────────────────────────────────────

#[derive::camel_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshRecoverOutput {
    pub peer_id: String,
    #[schemars(
        description = "`true` if a `departed_at` flag was actually cleared. `false` means the peer either wasn't departed or doesn't exist locally."
    )]
    pub cleared: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshUnpinOutput {
    pub id: String,
    #[schemars(
        description = "`false` when the peer was not pinned or is not on this host's roster."
    )]
    pub cleared: bool,
}

// ── mesh.forget ───────────────────────────────────────────────────────────────

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshForgetNotice {
    #[schemars(description = "A live member we asked to forget the target.")]
    pub peer_id: String,
    #[schemars(description = "`\"notified\"` or `\"warn: <err>\"`.")]
    pub result: String,
}

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshForgetOutput {
    pub peer_id: String,
    #[schemars(description = "Rows deleted on THIS host across mesh_peers/mesh_discovery/offers.")]
    pub rows_removed: u32,
    #[schemars(description = "Per-member fan-out result.")]
    pub notified: Vec<MeshForgetNotice>,
}

// ── mesh.cancel_offer ─────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeshCancelOfferOutput {
    pub addr: String,
    #[schemars(description = "Rows removed from `mesh_pending_offers`.")]
    pub rows_removed: u32,
}

// ── mesh.cert-status ──────────────────────────────────────────────────────────

// Hoisted into `utils::pki` so the cert-status read (and the `system.certs.list`
// verb) no longer requires a mesh dependency. Re-exported here under the historic
// names so mesh's internal callers (mesh reconcile, tests) stay unchanged.
pub use utils::pki::{CertInfo, MeshCertStatus as MeshCertStatusOutput};

// ── system.mesh.update (settings / trust / sync / recover / cancel_offer) ────────────

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Operation selector for `system.mesh.update`.")]
pub enum MeshUpdateAction {
    #[default]
    #[orca(
        description = "Read this member's tier, or accept a mesh-CA-signed promotion grant (`secure=true` + `grant`). Default."
    )]
    Settings,
    #[orca(description = "Force a one-shot replication tick (optional `peer` filter).")]
    Sync,
    #[orca(description = "Clear a stale `departed_at` flag on THIS host (needs `id`). LOCAL-ONLY.")]
    Recover,
    #[orca(description = "Clear stuck outbound pairing offer(s) for `addr`.")]
    CancelOffer,
    #[orca(description = "Drop this host's identity pin for a peer (needs `id`).")]
    Unpin,
    #[orca(description = "Issue a single-use, short-lived join token for one joiner.")]
    JoinToken,
    #[orca(
        description = "Recover this member when the mesh refuses it: drop its local membership and re-join through `addr` with a join `token` from a CA holder (`action=join_token`). LOCAL-ONLY."
    )]
    Rejoin,
    #[orca(
        description = "Refuse unbound envelopes mesh-wide. One-way; refused until every active member has advertised bound-envelope support. Run on a CA holder."
    )]
    RequireBound,
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Operation selector for `system.mesh.tier.update`.")]
pub enum MeshTierAction {
    #[default]
    #[orca(
        description = "Promote member `id` to secure with a mesh-CA-signed grant. Run on a secure member that holds the mesh CA key. Default."
    )]
    Promote,
    #[orca(
        description = "Demote this member to insecure, or with `id`, revoke member `id`'s secure grant (run on a CA holder; needs nothing from `id`)."
    )]
    Demote,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[orca(
    description = "Args for `system.mesh.tier.update`; required fields are validated per `action` at dispatch."
)]
#[derive(Debug)]
pub struct MeshTierArgs {
    #[arg(long, default_value = "promote")]
    #[orca(description = "`promote` (default) or `demote`.")]
    pub action: MeshTierAction,
    #[arg(long)]
    #[serde(alias = "peerId", alias = "peer_id")]
    #[orca(description = "(promote, demote) Target system. Omit to demote this member.")]
    pub id: Option<system::system_id::SystemId>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(description = "Tagged result of `system.mesh.tier.update`, one variant per action.")]
pub enum MeshTierOutput {
    Settings(MeshSettingsOutput),
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[orca(
    description = "Union of args across the mesh-update operations; required fields are validated per `action` at dispatch."
)]
#[derive(Debug)]
pub struct MeshUpdateArgs {
    #[arg(long, default_value = "settings")]
    #[orca(
        description = "`settings` (default), `sync`, `recover`, `cancel_offer`, `unpin`, `join_token`, `rejoin`, or `require_bound`."
    )]
    pub action: MeshUpdateAction,
    #[arg(long)]
    #[orca(
        description = "(settings) `true` accepts a mesh-CA-signed `grant` and makes this member secure (see `system.mesh.tier.update --action promote`); `None` reads the current tier. Demote with `system.mesh.tier.update --action demote`."
    )]
    pub secure: Option<bool>,
    #[arg(skip)]
    #[orca(description = "(settings) Single-use mesh-CA-signed grant authorising promotion.")]
    pub grant: Option<PromotionGrant>,
    // Aliases: pre-rename daemons send `peer_id` over the mesh.
    #[arg(long)]
    #[serde(alias = "peerId", alias = "peer_id")]
    #[orca(description = "(recover/unpin/cancel_offer) Target system.")]
    pub id: Option<system::system_id::SystemId>,
    #[arg(long)]
    #[orca(description = "(sync) Optional source-peer filter (hostname / peer_id / addr).")]
    pub peer: Option<String>,
    #[arg(long)]
    #[orca(
        description = "(cancel_offer) Joiner address whose outbound offer(s) to clear; use `id` when several joiners share it. (rejoin) Address of the CA holder that issued `token`."
    )]
    pub addr: Option<String>,
    #[arg(long)]
    #[orca(description = "(rejoin) Join token from `action=join_token` on a CA holder.")]
    pub token: Option<String>,
}

pub use contract::mesh_relay::{CaProven, RelayingPeer, custody_cleared};

#[derive(Serialize, Deserialize, schemars::JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Single-use promotion grant signed by the mesh CA over `<target>:<issued_at>:<expires_at>:<nonce>`."
)]
pub struct PromotionGrant {
    pub signature: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub nonce: String,
}

#[derive::camel_aliases]
#[derive(Debug, Copy, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[schemars(description = "Result of `system.mesh.update action=settings`.")]
pub struct MeshSettingsOutput {
    pub secure: bool,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
#[schemars(description = "Tagged result of `system.mesh.update`, one variant per action.")]
pub enum MeshUpdateOutput {
    Settings(MeshSettingsOutput),
    Sync(MeshSyncOutput),
    Recover(MeshRecoverOutput),
    CancelOffer(MeshCancelOfferOutput),
    Unpin(MeshUnpinOutput),
    JoinToken(MeshJoinTokenOutput),
    Rejoin(MeshAcceptOutput),
    RequireBound(MeshRequireBoundOutput),
}

#[derive::camel_aliases]
#[derive(Debug, Copy, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MeshRequireBoundOutput {
    pub require_bound: bool,
}

// ── DTO conversions + wire-dispatch types ───────────────────────────────────

mod dto_conversions {
    use super::{MeshPeerDto, Route, Routes, labeled};

    impl From<db::mesh::PeerSummary> for MeshPeerDto {
        fn from(p: db::mesh::PeerSummary) -> Self {
            let mut routes: Routes = p.routes.into_iter().map(labeled).collect();
            if !p.addr.is_empty() && !routes.iter().any(|a| a.value == p.addr) {
                routes.push(labeled(Route::learned(
                    "legacy",
                    p.addr.clone(),
                    "peer_addr",
                    p.last_seen_at,
                )));
            }
            Self {
                peer_id: p.peer_id,
                hostname: p.hostname,
                addr: p.addr,
                port: p.port,
                last_seen_at: p.last_seen_at,
                trust_wire: None,
                status: p.status,
                routes,
                local: false,
                reachable: None,
                latency_ms: None,
                probe_error: None,
                version: None,
                target: None,
                frontend: None,
                mode: None,
                channel: None,
                pinned_to: None,
                update_latest: None,
                update_available: None,
                update_checked_secs: None,
                asleep: false,
                system: None,
                pubkey_fp: p.pubkey_fp,
                plugin_tools: Vec::new(),
            }
        }
    }
}

#[expect(
    clippy::disallowed_types,
    reason = "relays free-form tool args and results over mesh/exec"
)]
#[derive(Debug)]
pub struct MeshExecDispatch {
    pub peer: String,
    pub tool: String,
    pub result: serde_json::Value,
}

#[derive(Debug, Clone, Copy)]
pub struct MeshRemoteExec(());

impl MeshRemoteExec {
    pub(crate) const fn new() -> Self {
        Self(())
    }
}

pub fn register_host_transport(ctx: &mut contract::ToolCtx) {
    if ctx.relayed() {
        return;
    }
    ctx.register_service::<Arc<dyn contract::RemoteExec>>(Arc::new(MeshRemoteExec::new()));
}

#[async_trait::async_trait]
impl contract::RemoteExec for MeshRemoteExec {
    #[expect(
        clippy::disallowed_types,
        reason = "relays free-form tool args and results over mesh/exec"
    )]
    async fn exec(
        &self,
        peer: &str,
        tool: &str,
        args: serde_json::Value,
        origin: contract::RemoteCallOrigin,
    ) -> Result<serde_json::Value> {
        let contract::RemoteCallOrigin {
            caller,
            correlation_id,
        } = origin;
        Ok(
            exec::exec(peer, tool, args, CallOrigin::here(caller), correlation_id)
                .await?
                .result,
        )
    }

    fn attaches_ca_proof(&self) -> bool {
        true
    }

    async fn peers(&self) -> Result<Vec<contract::PeerRef>> {
        // Trait method (RemoteExec): the roster, projected to the minimum a
        // domain crate needs to find a resource's owner. Built on
        // `fleet_targets` so there is ONE answer to "who is in the mesh" —
        // a second enumeration here could disagree with the one a fleet roll
        // uses, and a domain searching a different set than the roller walks
        // is how a container goes missing on a host that is plainly joined.
        roster_snapshot().map_or_else(refresh_roster, Ok)
    }

    async fn host_addresses(&self, peer: Option<&str>) -> Result<Vec<std::net::IpAddr>> {
        let routes = db::pool::with_pooled_or_open(|conn| match peer {
            None => Ok(db::host_addressing::list_host_addressing(conn)?
                .iter()
                .map(Route::from)
                .collect()),
            Some(id) => db::host_addressing::list_peer_addresses(conn, id),
        })?;
        Ok(db::host_addressing::autodetected(&routes)
            .iter()
            .filter_map(|r| r.value.trim_matches(['[', ']']).parse().ok())
            .collect())
    }

    async fn refresh_peer_runtime(&self, peer: &str) -> Result<()> {
        // Trait method (RemoteExec): force-refresh the peer's write-through
        // system.detail cache so the next system.list reflects a just-applied
        // update without waiting out the TTL.
        peer_info::detail_as_node(peer, true).await?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct ExecRoute {
    pub origin: CallOrigin,
    pub correlation_id: Option<String>,
    pub attach_ca_proof: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CallOrigin {
    caller: Option<contract::CallerIdentity>,
    relayed: bool,
}

impl CallOrigin {
    #[must_use]
    pub fn of(ctx: &contract::ToolCtx) -> Self {
        Self {
            caller: ctx.relay_caller(),
            relayed: ctx.relayed(),
        }
    }

    pub(crate) const fn here(caller: Option<contract::CallerIdentity>) -> Self {
        Self {
            caller,
            relayed: false,
        }
    }

    pub(crate) const fn relayed(caller: Option<contract::CallerIdentity>) -> Self {
        Self {
            caller,
            relayed: true,
        }
    }

    pub(crate) fn signed_caller(&self, tool: &str) -> Result<Option<contract::CallerIdentity>> {
        if self.relayed && self.caller.is_some() {
            return Err(contract::OrcaError::forbidden(utils::refusal::deny(
                tool,
                "a relayed caller cannot be signed onward",
            ))
            .into());
        }
        Ok(self.caller.clone())
    }
}

#[derive(Debug, Copy, Clone)]
pub struct RelayedMeshRemoteExec;

#[async_trait::async_trait]
impl contract::RemoteExec for RelayedMeshRemoteExec {
    #[expect(
        clippy::disallowed_types,
        reason = "relays free-form tool args and results over mesh/exec"
    )]
    async fn exec(
        &self,
        peer: &str,
        tool: &str,
        args: serde_json::Value,
        origin: contract::RemoteCallOrigin,
    ) -> Result<serde_json::Value> {
        let contract::RemoteCallOrigin {
            caller,
            correlation_id,
        } = origin;
        let route = ExecRoute {
            origin: CallOrigin::relayed(caller),
            correlation_id,
            attach_ca_proof: false,
        };
        Ok(exec::exec_with(peer, tool, args, route).await?.result)
    }

    async fn peers(&self) -> Result<Vec<contract::PeerRef>> {
        contract::RemoteExec::peers(&MeshRemoteExec::new()).await
    }

    async fn refresh_peer_runtime(&self, peer: &str) -> Result<()> {
        contract::RemoteExec::refresh_peer_runtime(&MeshRemoteExec::new(), peer).await
    }

    async fn host_addresses(&self, peer: Option<&str>) -> Result<Vec<std::net::IpAddr>> {
        contract::RemoteExec::host_addresses(&MeshRemoteExec::new(), peer).await
    }
}

type RosterSnapshot = (u64, Vec<contract::PeerRef>);

static ROSTER: std::sync::RwLock<Option<RosterSnapshot>> = std::sync::RwLock::new(None);

fn roster_snapshot() -> Option<Vec<contract::PeerRef>> {
    let written = db::mesh::roster_generation();
    ROSTER
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .filter(|(read, _)| *read == written)
        .map(|(_, roster)| roster.clone())
}

pub(crate) fn refresh_roster() -> Result<Vec<contract::PeerRef>> {
    let local_id = system::host_identity::try_machine_id().ok_or_else(|| {
        anyhow::anyhow!("this system has no id: host identity was not initialized")
    })?;
    let read = db::mesh::roster_generation();
    let roster = peer_refs(fleet_targets::fleet_targets()?, local_id);
    *ROSTER
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((read, roster.clone()));
    Ok(roster)
}

/// Project fleet targets to `PeerRef`s, giving the local entry this system's
/// real id so a caller addressing this system by its own id matches.
fn peer_refs(targets: Vec<fleet_targets::Target>, local_id: &str) -> Vec<contract::PeerRef> {
    targets
        .into_iter()
        .map(|t| contract::PeerRef {
            id: if t.is_local {
                local_id.to_owned()
            } else {
                t.peer_id
            },
            name: t.host,
            is_local: t.is_local,
        })
        .collect()
}

// ── Tools ───────────────────────────────────────────────────────────────────

/// Canonical assembly of the mesh member set — the ONE place that answers
/// "who is in the mesh". Every read surface (`system.list`, `system.list --snapshot`,
/// `system.list --instances`) builds on this so their member views can never diverge.
///
/// Joins the three source layers (joined membership + in-flight handshakes +
/// mDNS-discovered candidates) and applies the two identity-dedup rules
/// exactly once (cf. canonical-identity: one row per real host):
///  - drop the mDNS discovery phantom for any host already joined, and our own
///    self-sighting, by collapsing to the `<mid>` machine key;
///  - drop any non-local joined row that is really THIS host registered as a
///    peer of itself — the local row already represents it. Locality is a
///    flag, never a masked id, so this compares real machine keys.
///
/// Returns pre-classification members; callers layer their own projection
/// (thin list / classified snapshot / UI instances) on top.
async fn assemble_members() -> Result<Vec<MeshMember>> {
    let joined = exec::list_enriched().await?;
    let handshaking = exec::pending().unwrap_or_default();
    let discovered = exec::discover().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "mesh members: discovered candidates omitted");
        Vec::new()
    });

    let own_key = system::host_identity::machine_id();
    let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
    claimed.insert(own_key.to_owned());
    for p in &joined {
        claimed.insert(p.peer_id.clone());
    }
    let discovered: Vec<_> = discovered
        .into_iter()
        .filter(|d| {
            d.peer_id
                .as_deref()
                .is_none_or(|pid| !claimed.contains(pid))
        })
        .collect();

    let mut members = Vec::with_capacity(joined.len() + handshaking.len() + discovered.len());
    // Every id is a canonical uuidv7 (the legacy `peer.`/`unclaimed.` prefix
    // forms are retired), so ids are compared and surfaced as-is — no key
    // collapse.
    members.extend(
        joined
            .into_iter()
            .filter(|p| p.local || p.peer_id != own_key)
            .map(|p| MeshMember::Joined(Box::new(p))),
    );
    members.extend(handshaking.into_iter().map(MeshMember::Handshaking));
    members.extend(discovered.into_iter().map(MeshMember::Discovered));
    Ok(members)
}

#[orca_tool(
    id = "f3e38b54-7b42-7502-b8d1-e7e429428627",
    domain = "system",
    verb = "list",
    description = "Unified systems roster: joined members + in-flight handshakes + mDNS-discovered candidates, each row tagged by `state`. A \"peer\" is just another system, so this is `system.list` — the canonical roster of systems (local + remote), replacing the old `system.list`."
)]
async fn mesh_list(args: MeshListArgs, ctx: &contract::ToolCtx) -> Result<MeshListResult> {
    // The former `system.list --snapshot` / `system.list --instances` verbs fold into `system.list`
    // as query flags — one roster verb, richer shapes on demand.
    let sees_update_state = may_see_update_state(ctx);
    if args.instances {
        return Ok(MeshListResult::Instances(Box::new(
            systems_roster(ctx).await?,
        )));
    }
    if args.snapshot {
        let mut out = collect_mesh_snapshot(ctx).await?;
        if !sees_update_state {
            for member in &mut out.members {
                if let MeshMember::Joined(peer) = member {
                    peer.hide_update_state();
                }
            }
        }
        return Ok(MeshListResult::Snapshot(Box::new(out)));
    }
    // `system.list` is THE thin systems roster: identity + addressing from the
    // cached `mesh_peers` row, plus a LIVE-LITE per-host probe for
    // reachability + version/channel. The controller caches NOTHING about
    // another host's telemetry — a failed probe leaves those fields absent and
    // `reachable = false`, never a stale mirror value. The heavy
    // `SystemInfoReport` (~85 KB/host) is NOT fetched here; it lives on
    // `system.detail`, and the fat classified candidate/stale/inbound-offer
    // view lives on `system.list --snapshot` / `system.list --instances`.
    let legacy = ::db::pool::with_pooled_or_open(|conn| {
        Ok(!trust_registry::require_bound(conn, &pki_dir()))
    })?;
    let mut members: Vec<MeshMember> = with_trust_wire(exec::list_lite().await?, legacy)
        .into_iter()
        .map(|p| MeshMember::Joined(Box::new(p)))
        .collect();
    // Stable, deterministic order before paginating: group by state, then by id.
    members.sort_by_key(member_sort_key);
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(members, &params);
    Ok(MeshListResult::List(MeshListOutput {
        members: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    }))
}

pub async fn systems_roster(ctx: &contract::ToolCtx) -> Result<MeshInstancesOutput> {
    let sees_update_state = may_see_update_state(ctx);
    let reads_alerts = may_read_alerts(ctx);
    let mut out = collect_mesh_instances().await?;
    for member in &mut out.members {
        if let Some(facts) = member.system.as_mut() {
            facts.claims = None;
        }
        if !sees_update_state {
            member.hide_update_state();
        }
        if !reads_alerts {
            member.hide_alerts();
        }
    }
    Ok(out)
}

fn may_see_update_state(ctx: &contract::ToolCtx) -> bool {
    let required = dispatch::required_role("system.update").unwrap_or("super-admin");
    ctx.owner_cli() || ctx.relay_caller().is_some_and(|c| c.satisfies(required))
}

impl MeshPeerDto {
    fn hide_update_state(&mut self) {
        self.update_latest = None;
        self.update_available = None;
        self.update_checked_secs = None;
    }
}

impl MeshInstance {
    fn hide_update_state(&mut self) {
        self.update_latest = None;
        self.update_available = false;
        self.update_checked_secs = None;
    }

    const fn hide_alerts(&mut self) {
        self.alerts = None;
    }
}

fn may_read_alerts(ctx: &contract::ToolCtx) -> bool {
    let required = dispatch::required_role("notify.list").unwrap_or("super-admin");
    ctx.owner_cli() || ctx.relay_caller().is_some_and(|c| c.satisfies(required))
}

fn with_trust_wire(mut peers: Vec<MeshPeerDto>, legacy: bool) -> Vec<MeshPeerDto> {
    for p in &mut peers {
        p.trust_wire = legacy.then(MemberTrustWire::default);
    }
    peers
}

/// Deterministic sort key for a [`MeshMember`]: `(state ordinal, identity)`.
fn member_sort_key(m: &MeshMember) -> (u8, String) {
    match m {
        MeshMember::Joined(p) => (0, p.peer_id.clone()),
        MeshMember::Handshaking(o) => (1, o.offer_id.clone()),
        MeshMember::Discovered(d) => (2, d.peer_id.clone().unwrap_or_else(|| d.pubkey_fp.clone())),
    }
}

pub async fn collect_mesh_snapshot(ctx: &contract::ToolCtx) -> Result<MeshSnapshotOutput> {
    // Canonical member set shared with `system.list` / `system.list --instances` so no
    // surface can get a diverging view.
    let members = assemble_members().await?;

    let now_secs = utils::time::now().unix_seconds();
    let SnapshotParts {
        members,
        candidates,
        stale,
        inbound_offers,
    } = classify_snapshot(members, now_secs);

    let clusters = match ctx.service::<Arc<dyn contract::ClusterRoster>>() {
        Ok(svc) => svc.list_clusters().await?,
        Err(_) => Vec::new(),
    };
    let cluster_membership = match_clusters(&members, &clusters);

    Ok(MeshSnapshotOutput {
        members,
        candidates,
        stale,
        inbound_offers,
        clusters,
        cluster_membership,
    })
}

pub async fn collect_mesh_instances() -> Result<MeshInstancesOutput> {
    // Canonical member set shared with `system.list` / `system.list --snapshot`.
    let members_raw = assemble_members().await?;

    let now_secs = utils::time::now().unix_seconds();
    let SnapshotParts {
        members: members_classified,
        candidates,
        stale,
        inbound_offers,
    } = classify_snapshot(members_raw, now_secs);

    // Project joined rows into MeshInstance. Local row first, then active
    // remote peers in stable order. Departed / non-active rows go to `stale`.
    let mut instances: Vec<MeshInstance> = Vec::new();
    let mut local_seen = false;
    for m in &members_classified {
        if let MeshMember::Joined(p) = m
            && p.local
        {
            instances.push(build_instance(p, true, now_secs));
            local_seen = true;
            break;
        }
    }
    if !local_seen {
        // Synthesize a minimal local row so the UI always has one. Carry this
        // host's real identity — locality is signalled by `local: true`, not by
        // masking the id (see build_instance).
        let synthetic = MeshPeerDto {
            peer_id: system::host_identity::machine_id().to_owned(),
            hostname: system::host_identity::hostname().to_owned(),
            addr: String::new(),
            port: 12000,
            last_seen_at: 0,
            trust_wire: None,
            status: "active".into(),
            routes: Routes::new(),
            local: true,
            reachable: None,
            latency_ms: None,
            probe_error: None,
            version: None,
            target: None,
            frontend: None,
            mode: None,
            channel: None,
            pinned_to: None,
            update_latest: None,
            update_available: None,
            update_checked_secs: None,
            asleep: false,
            system: None,
            pubkey_fp: None,
            plugin_tools: Vec::new(),
        };
        instances.push(build_instance(&synthetic, true, now_secs));
    }
    for m in &members_classified {
        if let MeshMember::Joined(p) = m
            && !p.local
            && p.status == "active"
        {
            let mut inst = build_instance(p, false, now_secs);
            if inst.state == SystemState::Stale && p.last_seen_at > 0 {
                inst.last_seen_at = Some(p.last_seen_at);
            }
            apply_report(&mut inst, peer_info::cached_health(&p.peer_id).as_ref());
            resolve_route(&mut inst, route_health::last_reached(&p.peer_id));
            instances.push(inst);
        }
    }
    if let Some(local) = instances.first_mut() {
        apply_report(local, system::host::local_health().await.as_ref());
        resolve_route(local, None);
    }
    let stale = newest_stale_per_id(stale, &instances);

    Ok(MeshInstancesOutput {
        members: instances,
        candidates,
        stale,
        inbound_offers,
    })
}

#[orca_tool(
    id = "2b52cb61-bc17-7782-afe4-c7f5f2d9dd3f",
    domain = "system",
    verb = "join",
    role = "admin",
    description = "Establish mesh membership. `action` selects the pairing path:\n  - `join`   — dial the inviter DIRECTLY over the bootstrap channel (no mDNS\n    required) and accept in one call (needs `addr` + `token`, optional `port`).\n  - `offer`  — push a membership offer to a joiner discovered via mDNS\n    (needs `addr`, optional `port`); returns a pairing code to show the\n    operator.\n  - `accept` — complete an out-of-band offer by its 6-char code (needs\n    `code`)."
)]
async fn mesh_create(args: MeshCreateArgs, _ctx: &contract::ToolCtx) -> Result<MeshCreateOutput> {
    match args.action {
        MeshCreateAction::Join => {
            let t = candidate_target("join", args.addr, args.id, args.port)?;
            let token = args
                .token
                .ok_or_else(|| anyhow::anyhow!("system.join action=join requires `token`"))?;
            Ok(MeshCreateOutput::Accept(
                exec::join(&t.addr, t.port, t.pubkey_fp.as_deref(), &token).await?,
            ))
        }
        MeshCreateAction::Offer => {
            let t = candidate_target("offer", args.addr, args.id, args.port)?;
            Ok(MeshCreateOutput::Offer(
                exec::offer(&t.addr, t.port, t.pubkey_fp.as_deref()).await?,
            ))
        }
        MeshCreateAction::Accept => {
            let code = args
                .code
                .ok_or_else(|| anyhow::anyhow!("system.join action=accept requires `code`"))?;
            Ok(MeshCreateOutput::Accept(exec::accept(&code).await?))
        }
    }
}

fn settings_secure(
    secure: Option<bool>,
    grant: Option<&PromotionGrant>,
    ctx: &contract::ToolCtx,
) -> Result<bool> {
    match secure {
        Some(true) => {
            let relaying = ctx.service::<RelayingPeer>().ok();
            exec::accept_promotion(relaying.as_ref().map(|p| p.0.as_str()), grant)
        }
        Some(false) => anyhow::bail!(
            "demote with `orca system mesh tier update --action demote` on this member"
        ),
        None => exec::get_secure(),
    }
}

fn cancel_offer_target(
    id: Option<system::system_id::SystemId>,
    addr: Option<String>,
) -> Result<(String, Option<String>)> {
    let Some(id) = id else {
        let addr = addr.ok_or_else(|| {
            anyhow::anyhow!("system.mesh.update action=cancel_offer requires `addr` or `id`")
        })?;
        return Ok((addr, None));
    };
    let (found, fp) = ::db::pool::with_read_pooled_or_open(|conn| {
        let rows = ::db::mesh::list_discovery(conn)?;
        let row = find_discovered(&rows, id.as_str(), |_| Ok(None))?;
        Ok((row.addr.clone(), row.pubkey_fp.clone()))
    })?;
    if let Some(a) = addr.as_deref()
        && a != found
    {
        anyhow::bail!("addr {a} does not match discovered candidate {id} at {found}");
    }
    Ok((found, Some(fp)))
}

#[orca_tool(
    id = "dabc26ef-efd0-79c2-bd04-fb2a6cec3b35",
    domain = "system.mesh",
    verb = "update",
    role = "admin",
    description = "Mutate mesh membership state on this host (or a `--peer` target). `action`\nselects the operation:\n  - `settings`     — read this member's tier, or accept a promotion grant\n    (`secure=true` + `grant`). Default.\n  - `sync`         — force a one-shot replication tick (optional `peer`\n    source filter).\n  - `recover`      — clear a stale `departed_at` flag on THIS host (needs\n    `peer_id`). LOCAL-ONLY: rejected for remote callers by the mesh listener.\n  - `cancel_offer` — clear stuck outbound pairing offer(s) for `addr` or `id`.\n  - `unpin`        — drop this host's identity pin for `peer_id`, so it\n    is accepted again with a cert that carries no identity name.\n  - `join_token`   — issue a single-use, short-lived join token.\n\nTrust, promotion and demotion live on `system.mesh.tier.update`."
)]
async fn mesh_update(args: MeshUpdateArgs, ctx: &contract::ToolCtx) -> Result<MeshUpdateOutput> {
    match args.action {
        MeshUpdateAction::Settings => {
            let secure = settings_secure(args.secure, args.grant.as_ref(), ctx)?;
            Ok(MeshUpdateOutput::Settings(MeshSettingsOutput { secure }))
        }
        MeshUpdateAction::Sync => {
            let reports = db::replicate_engine::sync_now(args.peer.as_deref()).await?;
            Ok(MeshUpdateOutput::Sync(MeshSyncOutput { peers: reports }))
        }
        MeshUpdateAction::Recover => {
            let peer_id = args.id.ok_or_else(|| {
                anyhow::anyhow!("system.mesh.update action=recover requires `id`")
            })?;
            Ok(MeshUpdateOutput::Recover(exec::recover(&peer_id)?))
        }
        MeshUpdateAction::CancelOffer => {
            let (addr, pubkey_fp) = cancel_offer_target(args.id, args.addr)?;
            let rows_removed = exec::cancel_offer(&addr, pubkey_fp.as_deref())?;
            Ok(MeshUpdateOutput::CancelOffer(MeshCancelOfferOutput {
                addr,
                rows_removed,
            }))
        }
        MeshUpdateAction::Unpin => {
            let peer_id = args
                .id
                .ok_or_else(|| anyhow::anyhow!("system.mesh.update action=unpin requires `id`"))?;
            Ok(MeshUpdateOutput::Unpin(exec::unpin(&peer_id)?))
        }
        MeshUpdateAction::JoinToken => Ok(MeshUpdateOutput::JoinToken(exec::issue_join_token()?)),
        MeshUpdateAction::Rejoin => {
            let (Some(addr), Some(token)) = (args.addr.as_deref(), args.token.as_deref()) else {
                anyhow::bail!("system.mesh.update action=rejoin requires `addr` and `token`");
            };
            Ok(MeshUpdateOutput::Rejoin(
                cli::rejoin(addr, None, token).await?,
            ))
        }
        MeshUpdateAction::RequireBound => {
            ::db::pool::with_pooled_or_open(|conn| {
                trust_registry::enable_require_bound(conn, &pki_dir())
            })?;
            Ok(MeshUpdateOutput::RequireBound(MeshRequireBoundOutput {
                require_bound: true,
            }))
        }
    }
}

#[orca_tool(
    id = "9a6e07f8-cfee-76c6-970d-8b7bc58acb0b",
    domain = "system.mesh.tier",
    verb = "update",
    role = "super-admin",
    sensitive = true,
    local_only = true,
    description = "Change the member tier on this host.\n`action` selects the operation:\n  - `promote` — promote member `id` to secure with a mesh-CA-signed grant;\n    run on a secure member that holds the mesh CA key. Default.\n  - `demote`  — demote this member to insecure; with `id`, revoke member\n    `id` in the secure registry so it is excluded from CA rotations."
)]
async fn mesh_tier_update(args: MeshTierArgs, ctx: &contract::ToolCtx) -> Result<MeshTierOutput> {
    match args.action {
        MeshTierAction::Promote => {
            let target = args.id.ok_or_else(|| {
                anyhow::anyhow!("system.mesh.tier.update action=promote requires `id`")
            })?;
            if ctx
                .service::<RelayingPeer>()
                .is_ok_and(|p| p.0 == target.as_str())
            {
                return Err(exec::promotion_refused("relayed by the member itself"));
            }
            let secure = exec::promote(target.as_str(), CallOrigin::of(ctx)).await?;
            Ok(MeshTierOutput::Settings(MeshSettingsOutput { secure }))
        }
        MeshTierAction::Demote => Ok(MeshTierOutput::Settings(MeshSettingsOutput {
            secure: match args.id {
                Some(target) => exec::revoke_member(target.as_str())?,
                None => exec::set_secure(false).await?,
            },
        })),
    }
}

#[orca_tool(
    id = "eb12e1fe-40f5-70a0-9af8-f6041bcaae3f",
    domain = "system.mesh",
    verb = "delete",
    role = "admin",
    description = "Remove mesh membership. `action` selects the target:\n  - `kick`   — evict a paired peer: best-effort notify, then drop its\n    `mesh_peers` rows (needs `id`). Default.\n  - `leave`  — voluntary self exit: notify every paired peer, then drop all\n    `mesh_peers` rows on this host. LOCAL-ONLY: rejected for\n    remote callers by the mesh listener.\n  - `forget` — hard-delete a stale/orphan `peer_id` here AND fan a one-way\n    forget notice to every live member (needs `id`)."
)]
async fn mesh_delete(args: MeshDeleteArgs, _ctx: &contract::ToolCtx) -> Result<MeshDeleteOutput> {
    match args.action {
        MeshDeleteAction::Kick => {
            let peer_id = args
                .id
                .ok_or_else(|| anyhow::anyhow!("system.mesh.delete action=kick requires `id`"))?;
            Ok(MeshDeleteOutput::Kick(exec::leave_peer(&peer_id).await?))
        }
        MeshDeleteAction::Leave => Ok(MeshDeleteOutput::Leave(exec::leave_self().await?)),
        MeshDeleteAction::Forget => {
            let peer_id = match (args.id, args.stored_id) {
                (Some(id), None) => id.to_string(),
                (None, Some(stored)) => stored.to_string(),
                (Some(_), Some(_)) => anyhow::bail!(
                    "system.mesh.delete action=forget takes `id` or `storedId`, not both"
                ),
                (None, None) => {
                    anyhow::bail!("system.mesh.delete action=forget requires `id`")
                }
            };
            Ok(MeshDeleteOutput::Forget(exec::forget(&peer_id).await?))
        }
    }
}

#[cfg(test)]
#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug)]
pub struct GateProbeArgs {}

#[cfg(test)]
#[derive_tool::orca_tool(
    id = "ab4c2c4e-304e-7a52-a402-b823bf133db3",
    domain = "test.gate",
    verb = "probe",
    role = "admin",
    remote_admin = true,
    description = "Role-gate fixture."
)]
async fn gate_probe(_args: GateProbeArgs, _ctx: &contract::ToolCtx) -> Result<()> {
    tokio::task::yield_now().await;
    Ok(())
}

#[cfg(test)]
#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug)]
pub struct UpdateRoleProbeArgs {}

#[cfg(test)]
#[derive_tool::orca_tool(
    id = "1a7874cf-8e97-741f-bb79-e9abe23bf2ae",
    domain = "system",
    verb = "update",
    role = "admin",
    execute_gated = false,
    description = "Update-verb role fixture."
)]
async fn update_role_probe(_args: UpdateRoleProbeArgs, _ctx: &contract::ToolCtx) -> Result<()> {
    tokio::task::yield_now().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_relayed_ctx_never_gets_the_host_transport() {
        use super::{RelayingPeer, dispatcher::tests::make_ctx, register_host_transport};
        use std::sync::Arc;

        let mut relayed = (*make_ctx()).clone();
        relayed.register_service(RelayingPeer("peer".into()));
        register_host_transport(&mut relayed);
        assert!(relayed.service::<Arc<dyn contract::RemoteExec>>().is_err());

        let mut local = (*make_ctx()).clone();
        register_host_transport(&mut local);
        assert!(local.service::<Arc<dyn contract::RemoteExec>>().is_ok());
    }

    #[tokio::test]
    async fn system_join_refuses_a_non_admin_caller() {
        use contract::OrcaToolDef;
        use contract::config::{Config, Model};
        use dispatch::ErasedTool;
        assert_eq!(<MeshCreate as OrcaToolDef>::REQUIRED_ROLE, "admin");
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = contract::ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.path().to_path_buf(),
            memory_root: dir.path().to_path_buf(),
            db_path: dir.path().join("join-test.db"),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }));
        let tool = dispatch::ToolWrapper::<MeshCreate>(std::marker::PhantomData);
        for (role, can_mutate) in [("user", false), ("user", true), ("read", true)] {
            ctx.set_caller(Some(contract::CallerIdentity {
                user_id: "u-test".into(),
                username: "tester".into(),
                role: role.into(),
                can_mutate,
            }));
            let err = tool
                .run_json(
                    serde_json::json!({ "action": "join", "addr": "127.0.0.1:1", "token": "t" }),
                    &ctx,
                )
                .await
                .expect_err("a non-admin caller must not join");
            assert!(
                err.to_string().contains("permission denied (ref "),
                "{role}: {err}"
            );
        }
    }

    #[test]
    fn the_local_peer_ref_carries_this_systems_id() {
        use crate::fleet_targets::Target;
        let me = "019f9f7b-1111-7e40-9e30-4987d8d12dcb";
        let kolvo = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
        let refs = peer_refs(
            vec![
                Target {
                    host: "kolvo".into(),
                    peer_id: kolvo.into(),
                    peer_ref: kolvo.into(),
                    is_local: false,
                },
                Target {
                    host: "harlo".into(),
                    peer_id: String::new(),
                    peer_ref: "local".into(),
                    is_local: true,
                },
            ],
            me,
        );
        assert_eq!(refs[0].id, kolvo);
        assert!(!refs[0].is_local);
        assert_eq!(refs[1].id, me);
        assert!(refs[1].is_local);
    }

    use super::*;

    #[test]
    fn learned_route_carries_source_and_stamped_label() {
        // The DB→Route path is `Route::learned`; the DTO edge stamps the label.
        let route = labeled(Route::learned("lan_v4", "10.0.0.5", "mdns", 42));
        assert_eq!(route.kind, "lan_v4");
        assert_eq!(route.value, "10.0.0.5");
        assert_eq!(route.source.as_deref(), Some("mdns"));
        assert_eq!(route.last_seen_at, Some(42));
        assert_eq!(route.kind_label.as_deref(), Some("LAN IPv4"));
        // Schemeless mesh route → not URL-addressable.
        assert!(route.base_url().is_none());
    }

    #[test]
    fn mesh_peer_from_db_summary_defaults_optional_fields_to_none() {
        let row = db::mesh::PeerSummary {
            peer_id: "x".into(),
            hostname: "h".into(),
            addr: "1.2.3.4".into(),
            port: 12002,
            last_seen_at: 1,
            status: "active".into(),
            routes: Routes::new(),
            pubkey_fp: None,
        };
        let dto: MeshPeerDto = row.into();
        assert_eq!(dto.peer_id, "x");
        assert!(!dto.local);
        assert!(dto.reachable.is_none());
        assert!(dto.version.is_none());
        assert!(dto.system.is_none());
    }

    // ── migrate-never-wipe: mesh leaf identity/format reconcile ──────────────
    //
    // Regression backstop for the rc.20 incident: the leaf CN moved from the
    // short 12-hex machine-id to the full 32-hex machine_id, and the daemon
    // *wiped* its leaf + mesh membership on the first restart, coming up
    // unpaired. The correct behaviour — asserted here — is to MIGRATE the leaf
    // in place from the existing CA and PRESERVE membership + trust.

    const OLD_SHORT_CN: &str = "24647a14a251";
    const NEW_FULL_CN: &str = "24647a14a251e863cdf8dcee692f2915";

    fn test_db() -> rusqlite::Connection {
        // Unencrypted on-disk temp DB with schema + migrations applied. Leaked
        // tempdir keeps the file alive for the connection's lifetime.
        let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        ::db::open_unencrypted(&dir.path().join("orca.db")).unwrap()
    }

    fn seed_membership(conn: &rusqlite::Connection) {
        db::mesh::set_secure(conn, true).unwrap();
        db::mesh::upsert_peer(
            conn,
            db::mesh::PeerEndpoint {
                peer_id: "019e7105-0000-7000-8000-0000000abc01",
                hostname: "mossa",
                addr: "peer.local",
                port: 12002,
            },
            Some("fp-abc"),
            "-----BEGIN CERTIFICATE-----\nfake\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
    }

    fn leaf_cn(pki_dir: &std::path::Path) -> String {
        let pem = std::fs::read_to_string(utils::pki::mesh_client_cert_path(pki_dir)).unwrap();
        utils::pki::cert_summary(&pem).unwrap().cn
    }

    /// The incident scenario: an on-disk leaf carrying the OLD short-CN format
    /// on a CA-holding node. Reconciling to the NEW full-CN format must MIGRATE
    /// the leaf in place and leave mesh membership untouched — never unpaired.
    #[test]
    fn old_format_leaf_is_migrated_not_wiped() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        // Founder-style init under the OLD short CN — leaf + CA both present.
        utils::pki::init_mesh_ca(pki, OLD_SHORT_CN).unwrap();
        assert_eq!(leaf_cn(pki), OLD_SHORT_CN, "fixture: leaf starts on old CN");

        let conn = test_db();
        seed_membership(&conn);
        assert_eq!(db::mesh::list_peers(&conn).unwrap().len(), 1);

        // Reconcile to the NEW full-CN format (as the rc.20 upgrade would).
        let outcome = reconcile_mesh_leaf_identity(pki, NEW_FULL_CN, &conn).unwrap();

        // MIGRATE, never wipe: leaf carries the new CN...
        assert_eq!(outcome, LeafReconcileOutcome::Migrated);
        assert_eq!(
            leaf_cn(pki),
            NEW_FULL_CN,
            "leaf must be re-issued under new CN"
        );
        // ...and the CA + server leaf are intact...
        assert!(utils::pki::has_mesh_ca_key(pki));
        assert!(utils::pki::mesh_server_cert_path(pki).exists());
        // ...and — the whole point — mesh membership/trust SURVIVES.
        // Under the old wipe behaviour this row would be gone and the node
        // would come up unpaired.
        assert_eq!(
            db::mesh::list_peers(&conn).unwrap().len(),
            1,
            "mesh membership must survive a leaf format migration"
        );
    }

    /// A leaf already on the expected format is a no-op.
    #[test]
    fn current_format_leaf_is_noop() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        utils::pki::init_mesh_ca(pki, NEW_FULL_CN).unwrap();
        let conn = test_db();
        seed_membership(&conn);

        let outcome = reconcile_mesh_leaf_identity(pki, NEW_FULL_CN, &conn).unwrap();
        assert_eq!(outcome, LeafReconcileOutcome::AlreadyCurrent);
        assert_eq!(leaf_cn(pki), NEW_FULL_CN);
        assert_eq!(db::mesh::list_peers(&conn).unwrap().len(), 1);
    }

    /// A host with neither leaf nor CA was never enrolled — no-op, no wipe.
    #[test]
    fn unenrolled_host_is_noop() {
        let dir = tempfile::tempdir().unwrap();
        let conn = test_db();
        let outcome = reconcile_mesh_leaf_identity(dir.path(), NEW_FULL_CN, &conn).unwrap();
        assert_eq!(outcome, LeafReconcileOutcome::NotEnrolled);
    }

    #[test]
    fn enrolled_host_with_lost_mesh_material_resets_not_noop() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        // No mesh material at all on disk...
        assert!(!utils::pki::mesh_client_cert_path(pki).exists());
        assert!(!utils::pki::has_mesh_ca_key(pki));

        // ...but the DB still records prior enrollment.
        let conn = test_db();
        seed_membership(&conn);
        assert_eq!(db::mesh::list_peers(&conn).unwrap().len(), 1);

        let outcome = reconcile_mesh_leaf_identity(pki, NEW_FULL_CN, &conn).unwrap();
        assert_eq!(
            outcome,
            LeafReconcileOutcome::ResetUnpaired,
            "enrolled-but-material-lost must reset, not silently no-op"
        );
        assert_eq!(
            db::mesh::list_peers(&conn).unwrap().len(),
            0,
            "stale membership is cleared so the daemon comes up ready to re-pair"
        );
    }

    /// Last resort only: a drifted leaf whose CA key is genuinely absent cannot
    /// be migrated, so it resets. This is the sole path allowed to drop
    /// membership — and even then it comes up ready to re-pair, not dead.
    #[test]
    fn drifted_leaf_without_ca_resets_as_last_resort() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        // Build an old-CN leaf, then remove the CA key so migration is
        // impossible (a joiner-only host that somehow lost its CA).
        utils::pki::init_mesh_ca(pki, OLD_SHORT_CN).unwrap();
        std::fs::remove_file(utils::pki::mesh_ca_key_path(pki)).unwrap();
        assert!(!utils::pki::has_mesh_ca_key(pki));

        let conn = test_db();
        seed_membership(&conn);

        let outcome = reconcile_mesh_leaf_identity(pki, NEW_FULL_CN, &conn).unwrap();
        assert_eq!(outcome, LeafReconcileOutcome::ResetUnpaired);
        assert_eq!(
            db::mesh::list_peers(&conn).unwrap().len(),
            0,
            "last-resort reset clears membership (re-pair follows)"
        );
    }

    /// A CA-holding host that has LOST its client leaf (file removed) but still
    /// holds the CA key must re-issue the leaf in place under the expected CN —
    /// the `LeafState::Absent && has_ca` migration branch — without touching
    /// membership. Distinct from the drifted-CN path: here there is no leaf to
    /// read at all.
    #[test]
    fn absent_leaf_with_ca_is_reissued_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        utils::pki::init_mesh_ca(pki, NEW_FULL_CN).unwrap();
        // Delete the client leaf so the on-disk state is Absent, but keep the
        // CA key (migration is possible).
        std::fs::remove_file(utils::pki::mesh_client_cert_path(pki)).unwrap();
        assert!(!utils::pki::mesh_client_cert_path(pki).exists());
        assert!(utils::pki::has_mesh_ca_key(pki));

        let conn = test_db();
        seed_membership(&conn);

        let outcome = reconcile_mesh_leaf_identity(pki, NEW_FULL_CN, &conn).unwrap();
        assert_eq!(outcome, LeafReconcileOutcome::Migrated);
        // The leaf was re-minted under the expected CN from the local CA...
        assert_eq!(leaf_cn(pki), NEW_FULL_CN);
        // ...and membership survived — a missing leaf is never a reason to wipe.
        assert_eq!(db::mesh::list_peers(&conn).unwrap().len(), 1);
    }

    /// An unreadable (corrupt) leaf on a CA-holding host is treated as drifted
    /// and re-issued in place — exercising the `None =>` (unparseable CN)
    /// classification branch, which is distinct from a readable-but-mismatched
    /// CN. Membership is preserved.
    #[test]
    fn unreadable_leaf_with_ca_is_migrated_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path();
        utils::pki::init_mesh_ca(pki, NEW_FULL_CN).unwrap();
        // Corrupt the client leaf so its CN cannot be parsed (not valid PEM).
        std::fs::write(
            utils::pki::mesh_client_cert_path(pki),
            b"not a certificate at all",
        )
        .unwrap();

        let conn = test_db();
        seed_membership(&conn);

        let outcome = reconcile_mesh_leaf_identity(pki, NEW_FULL_CN, &conn).unwrap();
        assert_eq!(outcome, LeafReconcileOutcome::Migrated);
        assert_eq!(
            leaf_cn(pki),
            NEW_FULL_CN,
            "corrupt leaf must be re-issued under the expected CN"
        );
        assert_eq!(db::mesh::list_peers(&conn).unwrap().len(), 1);
    }
}

// ── mesh networking: mTLS dials, PKI, bootstrap signing, mesh-wire methods ──
mod bootstrap;
pub mod caller_token;
pub mod cert_rotation;
pub(crate) mod clock_skew;
pub mod dialer;
pub mod dispatcher;
#[cfg(test)]
mod fresh_home;
pub(crate) mod listener;
pub mod mdns;
pub mod mesh_listener;
pub mod peer_info;
pub mod power_state;
pub mod refusal;
pub mod roster_sync;
pub mod route_health;
pub mod scheduler;
pub mod subscribe;
pub mod subscribe_demand;
pub mod subscribe_wire;
pub mod transport;
pub(crate) mod trust_registry;
pub mod wire_compat;

pub use bootstrap::handle_mesh_bootstrap_connection;
pub use listener::handle_mesh_connection;

use ::db::ports::mesh_port;
use anyhow::{Context, Result};
use contract::config::{APP_PKI_DIR, APP_STATE_DIR};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use utils::framing::{read_frame, write_frame};
use utils::jsonrpc::{Message, Request, Response};

pub const MESH_PING_METHOD: &str = "mesh/ping";
pub const MESH_DEV_SYNC_METHOD: &str = "mesh/dev-sync";
pub const MESH_DEV_ENABLE_METHOD: &str = "mesh/dev-enable";
pub const MESH_DEV_DISABLE_METHOD: &str = "mesh/dev-disable";
pub const MESH_EXEC_METHOD: &str = "mesh/exec";
pub const MESH_REPLICATE_EXPORT_METHOD: &str = "mesh/replicate-export";
pub const MESH_REPLICATE_PUSH_METHOD: &str = "mesh/replicate-push";
pub const MESH_REPLICATE_ROOTS_METHOD: &str = "mesh/replicate-roots";

mod replicate_wire {
    #![expect(
        clippy::disallowed_types,
        reason = "the replication bundle maps each entity to free-form JSON rows, typed inside each entity's merge"
    )]
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ReplicateBundle {
        pub peer_id: String,
        pub issued_at: i64,
        pub entities: std::collections::BTreeMap<String, serde_json::Value>,
    }
}

pub use replicate_wire::ReplicateBundle;

// The `mesh/ping` JSON-RPC result. Node-to-node wire, so snake_case: a node on
// the previous release fails to decode `peerId` and marks the peer
// unreachable. camelCase is accepted.
#[derive::camel_aliases]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshPingResult {
    pub peer_id: String,
    pub version: String,
    pub hostname: String,
    /// The responder reads camelCase tool args. Daemons that predate the
    /// camelCase wire omit it, so `false` means "would drop renamed args".
    #[serde(default)]
    pub camel_wire: bool,
    /// The responder signs and accepts bound envelopes. Once seen, unbound
    /// envelopes from that member are refused.
    #[serde(default)]
    pub bound_envelopes: bool,
    /// Addressing snapshot of the responding peer (rc.25+). Optional +
    /// `#[serde(default)]` so rc.≤24 daemons that omit the field still
    /// deserialize cleanly. Callers use this to refresh
    /// `mesh_peer_addresses` without requiring a re-pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addressing: Option<HostAddressingSnapshot>,
}

#[derive::camel_aliases]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostAddressingSnapshot {
    pub display_name: String,
    pub channels: Vec<AddressChannel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddressChannel {
    pub kind: String,
    /// Human-readable label for `kind`. Server-owned (see
    /// [`MeshPeerAddressDto::kind_label`]). `#[serde(default)]` for
    /// wire-tolerance against rc.≤25 peers.
    #[serde(default)]
    pub kind_label: String,
    pub value: String,
}

/// Result of `mesh/dev-sync`. `status` is one of:
/// - `"synced"` — `git pull` completed; cargo-watch will rebuild.
/// - `"skipped"` — peer is not in dev mode (intentional no-op).
/// - `"error"`  — pull failed; `detail` carries the message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshDevSyncResult {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits_pulled: Option<u32>,
}

#[must_use]
pub fn pki_dir() -> PathBuf {
    if let Ok(dir) = contract::config::paths::pki_dir() {
        return dir;
    }
    PathBuf::from(APP_STATE_DIR).join(APP_PKI_DIR)
}

/// Outcome of [`reconcile_mesh_leaf_identity`]. Distinguishes the paths so
/// callers (and tests) can assert on *how* identity was brought into line,
/// not merely that something changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafReconcileOutcome {
    /// On-disk leaf already matched the expected identity/format. No-op.
    AlreadyCurrent,
    /// No leaf and no CA — this host has never been part of a mesh. No-op.
    NotEnrolled,
    /// The leaf drifted from the expected identity/format but the host still
    /// holds its CA key, so a corrected leaf was re-issued **in place** and
    /// mesh membership + peer trust were fully preserved. No pairing loss.
    Migrated,
    /// Migration was genuinely impossible (CA key absent, so no way to
    /// re-issue a trusted leaf). Cert material was reset and membership wiped;
    /// the daemon will attempt to re-pair. This is the last resort and is
    /// logged loudly — it should never happen on a CA-holding host.
    ResetUnpaired,
}

/// Reconcile the on-disk mesh leaf to the expected identity/format —
/// **migrating in place, never wiping**, whenever migration is possible.
///
/// This is the single hook for mesh identity/format changes. The motivating
/// case: rc.20 changed the leaf CN from the 12-hex short machine-id to the
/// full 32-hex `machine_id`. Older behaviour *deleted* the leaf and wiped
/// `mesh_peers/mesh_pending_offers/mesh_discovery`, so the node came
/// up unpaired and unreachable over mTLS — even though the shared mesh CA and
/// the host keypair were intact the whole time, i.e. everything needed to
/// re-issue a correct leaf without losing pairing.
///
/// Policy — **migrate, never wipe**:
/// - Leaf CN matches `expected_cn` → [`LeafReconcileOutcome::AlreadyCurrent`].
/// - Leaf drifted (or is unreadable/missing) **and this host holds the CA
///   key** → re-issue client+server leaves under `expected_cn` from the
///   existing CA and **preserve mesh membership + trust**
///   → [`LeafReconcileOutcome::Migrated`]. This is the path every current
///   node hits on a format bump; no pairing is ever lost.
/// - No leaf and no CA **and no mesh membership** → genuinely pre-mesh host
///   → [`LeafReconcileOutcome::NotEnrolled`].
/// - No leaf and no CA **but mesh membership rows exist** → the host was
///   enrolled and lost its mesh material entirely (e.g. a reinstall displaced
///   `pki/mesh/`). Cannot re-mint without the CA key; reset stale membership
///   and come up ready to re-pair → [`LeafReconcileOutcome::ResetUnpaired`].
///   Logged loudly. Without this, the daemon comes up "paired but
///   identity-less" and every handshake fails `no server certificate chain
///   resolved`.
/// - Leaf drifted but the CA key is genuinely absent → migration is
///   impossible; reset cert material + membership and come up ready to
///   re-pair → [`LeafReconcileOutcome::ResetUnpaired`]. Logged loudly.
///
/// Future identity/format migrations extend this function (e.g. add cases to
/// the CN/format check) so the class stays "always migrate, never wipe".
///
/// `expected_cn` is the CN the leaf *should* carry (normally
/// `machine_id()`); `conn` is the membership DB. Split out from
/// [`reset_if_stale_mesh_identity`] so it is deterministic and unit-testable
/// against a tempdir CA + in-memory DB.
enum LeafState {
    Current,
    Drifted,
    Absent,
}

fn classify_leaf(cert_path: &std::path::Path, expected_cn: &str) -> LeafState {
    if !cert_path.exists() {
        return LeafState::Absent;
    }
    let cn = std::fs::read_to_string(cert_path)
        .ok()
        .and_then(|pem| {
            rustls_pemfile::certs(&mut pem.as_bytes())
                .next()
                .and_then(Result::ok)
        })
        .and_then(|der| utils::pki::peer_common_name(&der).ok());
    match cn {
        Some(cn) if cn == expected_cn => LeafState::Current,
        Some(cn) => {
            tracing::warn!(
                "[mesh] mesh leaf CN {cn:?} does not match expected {expected_cn:?} — \
                 migrating leaf in place (re-issuing under current format; \
                 mesh membership + peer trust preserved)."
            );
            LeafState::Drifted
        }
        None => {
            tracing::warn!(
                "[mesh] mesh leaf at {} is unreadable — treating as drifted and \
                 re-issuing in place",
                cert_path.display()
            );
            LeafState::Drifted
        }
    }
}

fn migrate_leaf_in_place(
    pki_dir: &std::path::Path,
    expected_cn: &str,
    leaf: &LeafState,
) -> Result<LeafReconcileOutcome> {
    if matches!(leaf, LeafState::Absent) {
        tracing::warn!(
            "[mesh] mesh leaf missing but this host holds the CA key — \
             re-issuing client+server leaves from the local CA \
             (mesh membership preserved)."
        );
    }
    utils::pki::reissue_mesh_server_cert(pki_dir, expected_cn)
        .context("migrate mesh leaf: re-issue server cert")?;
    utils::pki::reissue_mesh_client_cert(pki_dir, expected_cn)
        .context("migrate mesh leaf: re-issue client cert")?;
    tracing::info!(
        "[mesh] mesh leaf migrated in place under CN {expected_cn:?}; \
         mesh membership + peer trust preserved (no re-pair needed)."
    );
    Ok(LeafReconcileOutcome::Migrated)
}

fn reset_absent_identity(conn: &rusqlite::Connection) -> Result<LeafReconcileOutcome> {
    let was_enrolled = db::mesh::get_secure(conn).unwrap_or(false)
        || !db::mesh::list_peer_summaries(conn)?.is_empty();
    if !was_enrolled {
        return Ok(LeafReconcileOutcome::NotEnrolled);
    }
    tracing::error!(
        "[mesh] mesh material (CA + leaves) is ABSENT but mesh membership rows \
         exist — this host was enrolled and has lost its mesh identity (e.g. \
         a reinstall displaced pki/mesh/ into .orca-trash). The CA key is \
         gone, so a trusted leaf cannot be re-minted here; resetting stale \
         membership so the daemon comes up unpaired and can re-pair via \
         `orca mesh join <inviter> --token <t>` or an operator offer. This should never \
         happen while pki/mesh/ is intact."
    );
    db::mesh::wipe_mesh_membership(conn)?;
    Ok(LeafReconcileOutcome::ResetUnpaired)
}

fn reset_drifted_identity(
    pki_dir: &std::path::Path,
    conn: &rusqlite::Connection,
) -> Result<LeafReconcileOutcome> {
    tracing::error!(
        "[mesh] mesh leaf drifted from expected format but the mesh CA key is \
         ABSENT on this host — cannot migrate in place. Resetting mesh cert \
         material and mesh membership; daemon will come up unpaired and must \
         re-pair via `orca mesh join <inviter> --token <t>` or an operator offer. This is \
         a last-resort path and indicates the CA was not present when it \
         should have been."
    );
    let mesh = utils::pki::mesh_dir(pki_dir);
    for sub in ["client", "server"] {
        let d = mesh.join(sub);
        if d.exists() {
            drop(std::fs::remove_dir_all(&d));
        }
    }
    db::mesh::wipe_mesh_membership(conn)?;
    Ok(LeafReconcileOutcome::ResetUnpaired)
}

pub fn reconcile_mesh_leaf_identity(
    pki_dir: &std::path::Path,
    expected_cn: &str,
    conn: &rusqlite::Connection,
) -> Result<LeafReconcileOutcome> {
    let leaf = classify_leaf(&utils::pki::mesh_client_cert_path(pki_dir), expected_cn);
    match leaf {
        LeafState::Current => Ok(LeafReconcileOutcome::AlreadyCurrent),
        LeafState::Absent | LeafState::Drifted if utils::pki::has_mesh_ca_key(pki_dir) => {
            migrate_leaf_in_place(pki_dir, expected_cn, &leaf)
        }
        LeafState::Absent => reset_absent_identity(conn),
        LeafState::Drifted => reset_drifted_identity(pki_dir, conn),
    }
}

pub fn reset_if_stale_mesh_identity(pki_dir: &std::path::Path) -> Result<bool> {
    let expected = system::host_identity::machine_id().to_owned();
    let conn = ::db::open_default()?;
    let outcome = reconcile_mesh_leaf_identity(pki_dir, &expected, &conn)?;
    Ok(!matches!(
        outcome,
        LeafReconcileOutcome::AlreadyCurrent | LeafReconcileOutcome::NotEnrolled
    ))
}

pub(crate) fn ca_keys_need_purge(
    pki_dir: &std::path::Path,
    conn: &rusqlite::Connection,
) -> Result<bool> {
    Ok(!db::mesh::get_secure(conn)? && utils::pki::has_mesh_ca_key(pki_dir))
}

pub(crate) fn purge_ca_keys_if_insecure(
    pki_dir: &std::path::Path,
    conn: &rusqlite::Connection,
    holder_proved: bool,
) -> Result<bool> {
    if !ca_keys_need_purge(pki_dir, conn)? {
        return Ok(false);
    }
    if !holder_proved {
        tracing::warn!(
            "[mesh] insecure member holds the mesh CA key and no peer proved it holds one; \
             keeping it so the mesh CA is not lost — promote a member, then demote this one"
        );
        return Ok(false);
    }
    utils::pki::remove_mesh_ca_keys(pki_dir)?;
    Ok(true)
}

pub async fn ping(host: &str) -> Result<MeshPingResult> {
    let pong: MeshPingResult =
        call_typed(host, MESH_PING_METHOD, None::<()>, Duration::from_secs(5)).await?;
    if pong.bound_envelopes
        && let Ok(peer) = DIAL_PEER.try_with(Clone::clone)
        && let Err(e) = ::db::pool::Db::process()
            .write_async(move |c| ::db::mesh::mark_bound_envelopes(c, &peer))
            .await
    {
        tracing::warn!("record bound-envelope support: {e:#}");
    }
    Ok(pong)
}

/// Result of `mesh/dev-enable`. `status` is `"enabled"` on success, `"error"`
/// on failure (`detail` carries the message).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshDevEnableResult {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_parked: Option<bool>,
}

/// Result of `mesh/dev-disable`. `status` is `"disabled"` on success,
/// `"error"` on failure.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeshDevDisableResult {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev_process_stopped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_reclaimed: Option<bool>,
}

pub async fn dev_sync(host: &str) -> Result<MeshDevSyncResult> {
    // git pull + cargo-watch detect can run long on a slow LAN; allow more
    // headroom than `mesh/ping`.
    call_typed(
        host,
        MESH_DEV_SYNC_METHOD,
        None::<()>,
        Duration::from_secs(45),
    )
    .await
}

pub async fn dev_enable(host: &str) -> Result<MeshDevEnableResult> {
    call_typed(
        host,
        MESH_DEV_ENABLE_METHOD,
        None::<()>,
        Duration::from_mins(2),
    )
    .await
}

mod exec_wire {
    #![expect(
        clippy::disallowed_types,
        reason = "mesh/exec params and results carry free-form tool args and outputs"
    )]
    use serde::{Deserialize, Serialize};

    /// Parameters for `mesh/exec`. `tool` is a fully-qualified
    /// `<domain>.<verb>` name; `args` is the on-wire JSON args payload.
    ///
    /// `caller_token` is a bound envelope of [`crate::mesh::caller_token::CallerClaims`]
    /// signed by the calling peer's bootstrap key. The recipient verifies the
    /// signature, binds the signer fp to the authenticated peer, checks
    /// expiry/replay/args, and derives the effective role from its own
    /// replicated `users` table. Optional for back-compat with rc.≤11 peers.
    ///
    /// `caller_role` is the legacy unsigned role assertion, retained so newly
    /// updated peers can still drive rc.≤11 recipients that don't understand
    /// the token. New recipients prefer `caller_token` and ignore this when a
    /// valid token is present.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct MeshExecParams {
        pub tool: String,
        #[serde(default)]
        pub args: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub caller_role: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub caller_token: Option<utils::pki::SignedEnvelope>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub ca_proof: Option<String>,
        /// End-to-end trace id stamped by the originating REST/SDK request
        /// (or synthesized by the daemon middleware). The recipient sets it
        /// on its per-request ctx + tracing span so a single browser action
        /// shows up under one trace id across every host's logs. Optional
        /// for back-compat with older peers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub correlation_id: Option<String>,
    }

    /// Wire result of `mesh/exec` — `result` is the tool's serialized output.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct MeshExecResult {
        pub tool: String,
        pub result: serde_json::Value,
    }
}

pub use exec_wire::{MeshExecParams, MeshExecResult};

#[expect(
    clippy::disallowed_types,
    reason = "relays free-form tool args and results over mesh/exec"
)]
pub async fn exec(host: &str, tool: &str, args: serde_json::Value) -> Result<MeshExecResult> {
    exec_as(host, tool, args, CallOrigin::default(), None).await
}

#[expect(
    clippy::disallowed_types,
    reason = "relays free-form tool args and results over mesh/exec"
)]
pub async fn exec_peer(
    peer_id: &str,
    tool: &str,
    args: serde_json::Value,
) -> Result<MeshExecResult> {
    let conn = db::open_default()?;
    let peer = db::mesh::list_peers(&conn)?
        .into_iter()
        .find(|p| p.peer_id == peer_id)
        .ok_or_else(|| anyhow::anyhow!("no such peer: {peer_id}"))?;
    let targets = dialer::dial_targets_for_peer(&conn, peer_id, &peer.peer_addr)
        .unwrap_or_else(|_| vec![peer.peer_addr.clone()]);
    drop(conn);
    wire_compat::check(peer_id, peer_id, &targets, tool, &args).await?;
    dialer::try_targets_tracked(Some(peer_id), &targets, |t| {
        let tool = tool.to_owned();
        let args = args.clone();
        async move { exec(&t, &tool, args).await }
    })
    .await
}

#[expect(
    clippy::disallowed_types,
    reason = "relays free-form tool args and results over mesh/exec"
)]
pub async fn exec_as(
    host: &str,
    tool: &str,
    args: serde_json::Value,
    origin: CallOrigin,
    correlation_id: Option<String>,
) -> Result<MeshExecResult> {
    let route = ExecRoute {
        origin,
        correlation_id,
        attach_ca_proof: true,
    };
    exec_as_with(host, tool, args, route).await
}

/// Same as [`exec_as`] but lets a relay withhold its own CA proof
/// (`attach_ca_proof = false`) when forwarding a call it didn't originate.
#[expect(
    clippy::disallowed_types,
    reason = "relays free-form tool args and results over mesh/exec"
)]
pub async fn exec_as_with(
    host: &str,
    tool: &str,
    args: serde_json::Value,
    route: ExecRoute,
) -> Result<MeshExecResult> {
    let ExecRoute {
        origin,
        correlation_id,
        attach_ca_proof,
    } = route;
    let Some(id) = origin.signed_caller(tool)? else {
        return call_typed(
            host,
            MESH_EXEC_METHOD,
            Some(MeshExecParams {
                tool: tool.to_owned(),
                args,
                caller_role: None,
                caller_token: None,
                ca_proof: None,
                correlation_id,
            }),
            Duration::from_mins(2),
        )
        .await;
    };
    let pki = pki_dir();
    let receiver = DIAL_PEER
        .try_with(Clone::clone)
        .context("mesh/exec on behalf of a user needs the target member's id")?;
    clock_skew::with_clock_retry(&receiver, |now| {
        let minted = caller_token::mint(
            &pki,
            &id,
            caller_token::ExecCall { tool, args: &args },
            caller_token::TokenHop {
                sender: system::host_identity::machine_id(),
                receiver: &receiver,
            },
            caller_token::Lifetime {
                now,
                ttl_secs: caller_token::DEFAULT_TTL_SECS,
            },
        );
        let params = minted.and_then(|token| {
            let nonce = token
                .binding
                .as_ref()
                .map(|b| b.nonce.clone())
                .context("caller token is not bound")?;
            Ok(MeshExecParams {
                tool: tool.to_owned(),
                args: args.clone(),
                caller_role: Some(id.role.clone()),
                ca_proof: attach_ca_proof
                    .then(|| exec::outbound_ca_proof(&pki, &nonce))
                    .flatten(),
                caller_token: Some(token),
                correlation_id: correlation_id.clone(),
            })
        });
        async move {
            call_typed(
                host,
                MESH_EXEC_METHOD,
                Some(params?),
                Duration::from_mins(2),
            )
            .await
        }
    })
    .await
}

/// Pull a peer's signed bundle of all shared-state entities. The returned
/// envelope is verified + merged by [`replication_sync`]; this fn just dials.
pub async fn fetch_replicate_bundle(host: &str, nonce: &str) -> Result<utils::pki::SignedEnvelope> {
    call_typed(
        host,
        MESH_REPLICATE_EXPORT_METHOD,
        Some(serde_json::json!({ "nonce": nonce })),
        Duration::from_secs(30),
    )
    .await
}

/// Push our signed bundle to `host`. Recipient verifies sig + pinned bootstrap
/// fp before merging. Returns the count of rows merged on the recipient.
pub async fn push_replicate_bundle(
    host: &str,
    envelope: &utils::pki::SignedEnvelope,
) -> Result<usize> {
    let result: ReplicatePushResult = call_typed(
        host,
        MESH_REPLICATE_PUSH_METHOD,
        Some(envelope),
        Duration::from_secs(30),
    )
    .await?;
    Ok(result.merged)
}

#[derive(Copy, Debug, Clone, Serialize, Deserialize)]
pub struct ReplicatePushResult {
    pub merged: usize,
}

/// Cheap divergence-check response: per-entity content roots from the peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicateRootsResult {
    pub roots: std::collections::BTreeMap<String, String>,
}

/// Fetch a peer's per-entity content roots. Cheap (32 bytes/entity); the
/// engine uses this to skip the full bundle fetch when nothing diverged.
pub async fn fetch_replicate_roots(host: &str) -> Result<ReplicateRootsResult> {
    call_typed(
        host,
        MESH_REPLICATE_ROOTS_METHOD,
        None::<()>,
        Duration::from_secs(15),
    )
    .await
}

/// Ask `host` to drop dev mode and let the production daemon reclaim.
pub async fn dev_disable(host: &str) -> Result<MeshDevDisableResult> {
    call_typed(
        host,
        MESH_DEV_DISABLE_METHOD,
        None::<()>,
        Duration::from_secs(30),
    )
    .await
}

const MESH_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn mesh_client_tls(bundle: &utils::pki::NodeBundle) -> Result<ClientConfig> {
    let certified = utils::pki::certified_key(&bundle.cert_pem, &bundle.key_pem)
        .context("build mesh client TLS config")?;
    let roots = utils::pki::ca_root_store(&bundle.ca_cert_pem)?;
    Ok(utils::tls::client_config(utils::tls::TlsVersions::Tls13)?
        .with_root_certificates(roots)
        .with_client_cert_resolver(utils::pki::single_cert_resolver(certified)))
}

pub(crate) fn bootstrap_client_tls(
    verifier: Arc<dyn rustls::client::danger::ServerCertVerifier>,
) -> Result<ClientConfig> {
    Ok(utils::tls::client_config(utils::tls::TlsVersions::Tls13)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

async fn connect_tcp(addr: &str, limit: Duration) -> Result<TcpStream> {
    tokio::time::timeout(limit, TcpStream::connect(addr))
        .await
        .map_err(|_| anyhow::anyhow!("connect {addr} timed out after {}s", limit.as_secs()))?
        .with_context(|| format!("connect {addr}"))
}

/// Open a fresh mTLS client connection to a peer's mesh channel. Used by
/// both one-shot `call_typed` and long-lived streaming dials
/// (`subscribe_client`). The caller owns the returned stream.
pub(crate) async fn connect_mesh_tls(
    host: &str,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let pki = pki_dir();
    let bundle = utils::pki::load_mesh_client(&pki)
        .context("load mesh client bundle (run `orca mesh init`)")?;
    let connector = TlsConnector::from(Arc::new(mesh_client_tls(&bundle)?));
    let addr = format!("{host}:{}", mesh_port());

    let dial = |name: &'static str| {
        let connector = connector.clone();
        let addr = addr.clone();
        async move {
            let tcp = connect_tcp(&addr, MESH_CONNECT_TIMEOUT).await?;
            let sni = ServerName::try_from(name)
                .context("build SNI ServerName")?
                .to_owned();
            connector
                .connect(sni, tcp)
                .await
                .context("TLS handshake (is the peer's mesh CA the same as ours?)")
        }
    };

    let tls = match dial(utils::pki::MESH_SERVER_SAN).await {
        Ok(tls) => tls,
        // A peer that has not been upgraded yet answers only the pre-rename
        // SNI and refuses this one at the TLS layer. Retry under the old name
        // rather than reporting an unreachable host: without this an upgraded
        // controller cannot reach a pre-rename peer AT ALL, which is how the
        // fleet ended up split (see `utils::mesh_compat`). Only a name refusal
        // is retried — a host that is down must not be dialed twice.
        Err(e) if utils::mesh_compat::is_sni_refusal(&format!("{e:#}")) => {
            tracing::debug!(
                host,
                "current mesh SNI refused; retrying as a pre-rename peer"
            );
            dial(utils::mesh_compat::server_sni_fallback()).await?
        }
        Err(e) => return Err(e),
    };
    verify_dialled_peer(host, &tls).await?;
    Ok(tls)
}

tokio::task_local! {
    /// The peer id a dial is meant to reach. Set by
    /// [`dialer::try_targets_tracked`]; unset for pairing, bootstrap, and other
    /// dials made before the peer's id is known.
    pub(crate) static DIAL_PEER: String;
}

/// When the dial is for a known peer id, refuse a server cert bound to another
/// system and pin the peer once it presents its own name: any mesh member
/// chains to the CA, so the chain alone does not show which one answered.
pub(crate) async fn verify_dialled_peer(
    host: &str,
    tls: &tokio_rustls::client::TlsStream<TcpStream>,
) -> Result<()> {
    let Ok(expected) = DIAL_PEER.try_with(Clone::clone) else {
        return Ok(());
    };
    let leaf = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .context("peer presented no server cert")?
        .to_vec();
    let id = expected.clone();
    let pinned = ::db::pool::Db::process()
        .read_async(move |c| ::db::mesh::is_peer_identity_pinned(c, &id))
        .await?;
    if check_peer_identity(host, &expected, &leaf, pinned)? && !pinned {
        let id = expected.clone();
        if let Err(e) = ::db::pool::Db::process()
            .write_async(move |c| ::db::mesh::pin_peer_identity(c, &id))
            .await
        {
            tracing::warn!(host, expected, "pin peer identity: {e:#}");
        }
    }
    Ok(())
}

/// `Ok(true)` when the cert names `expected`. A cert without an identity name
/// is refused only for a peer already pinned; refusing it for every peer is a
/// later phase, once the whole fleet carries identity names.
fn check_peer_identity(host: &str, expected: &str, leaf_der: &[u8], pinned: bool) -> Result<bool> {
    match utils::pki::mesh_server_identity(leaf_der)? {
        Some(id) if id == expected => Ok(true),
        Some(id) => anyhow::bail!(
            "{host} answered as system {id}, but the roster expects {expected} there; \
             the roster id may be stale, or another system holds that address; refusing"
        ),
        None if pinned => anyhow::bail!(
            "{host} presented no identity name, but {expected} has presented one before; refusing"
        ),
        None => {
            tracing::debug!(host, expected, "peer cert carries no identity name");
            Ok(false)
        }
    }
}

/// Marks an error as the peer's answer rather than a failure to reach it, so
/// the dialer does not retry it on another address. `peer_id` is filled in by
/// the dialer when it knows which peer the address belongs to.
#[derive(Debug)]
pub(crate) struct PeerAnswered {
    pub(crate) peer_id: Option<String>,
    pub(crate) addr: String,
}

impl std::fmt::Display for PeerAnswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.peer_id {
            Some(id) => write!(f, "answered by peer {id} at {}", self.addr),
            None => write!(f, "answered by the peer at {}", self.addr),
        }
    }
}

impl std::error::Error for PeerAnswered {}

/// Longest peer error message relayed, in bytes.
const PEER_MESSAGE_MAX: usize = 4096;

/// A peer's JSON-RPC error, always marked [`PeerAnswered`]: the peer received
/// the call, so retrying another address could run a mutating tool twice. One
/// carrying an `OrcaError` kind is re-raised as that error so a remote 400
/// stays a 400 on this host's surface. The peer's text is untrusted, so
/// control characters are stripped and its length capped; a 401 is never
/// relayed, since it would read as this host refusing the caller's own
/// credentials.
fn peer_error(addr: &str, err: &utils::jsonrpc::ErrorObject) -> anyhow::Error {
    let answered = anyhow::Error::new(PeerAnswered {
        peer_id: None,
        addr: addr.to_owned(),
    });
    let message = sanitize_peer_message(&err.message);
    let data = err.data.as_ref();
    let kind = data
        .and_then(|d| d.get("kind"))
        .and_then(|k| serde_json::from_value::<contract::ErrorKind>(k.clone()).ok());
    let Some(kind) = kind else {
        return answered.context(format!("peer returned error: {message}"));
    };
    let kind = match kind {
        contract::ErrorKind::Unauthorized => contract::ErrorKind::Forbidden,
        k @ (contract::ErrorKind::NotFound
        | contract::ErrorKind::Invalid
        | contract::ErrorKind::Forbidden
        | contract::ErrorKind::Conflict
        | contract::ErrorKind::Unprocessable
        | contract::ErrorKind::Timeout
        | contract::ErrorKind::Unavailable
        | contract::ErrorKind::Internal) => k,
    };
    let mut oe = contract::OrcaError::new(kind, message);
    if let Some(code) = data
        .and_then(|d| d.get("code"))
        .and_then(|c| c.as_str())
        .filter(|c| is_relayable_code(c))
    {
        oe = oe.with_code(code);
    }
    answered.context(oe)
}

fn sanitize_peer_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(PEER_MESSAGE_MAX));
    for c in raw.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > PEER_MESSAGE_MAX {
            break;
        }
        out.push(c);
    }
    out
}

/// `^[a-z0-9_.]{1,64}$`: the shape of orca's own error codes.
fn is_relayable_code(code: &str) -> bool {
    (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
}

/// Generic mTLS JSON-RPC roundtrip to a peer over the mesh channel. One-shot:
/// connect → write one request → read one response → return. No pooling yet;
/// adopters call this directly per peer. Keeping the connection short-lived
/// matches how `mesh/ping` worked previously and avoids leaking sockets.
async fn call_typed<P, R>(
    host: &str,
    method: &str,
    params: Option<P>,
    timeout: Duration,
) -> Result<R>
where
    P: Serialize,
    R: for<'de> Deserialize<'de>,
{
    let mut tls = connect_mesh_tls(host).await?;

    let params_value = match params {
        Some(p) => Some(serde_json::to_value(p).context("serialize request params")?),
        None => None,
    };
    let req = Request::new(1, method, params_value);
    let envelope = serde_json::to_vec(&req).context("serialize request")?;
    write_frame(&mut tls, &envelope)
        .await
        .context("write request frame")?;

    let raw = tokio::time::timeout(timeout, read_frame(&mut tls))
        .await
        .with_context(|| format!("{method} read timed out"))?
        .context("read response")?;
    let msg: Message =
        serde_json::from_slice(&raw).context("parse response as JSON-RPC Message")?;
    let resp: Response = match msg {
        Message::Response(r) => r,
        Message::Request(_) | Message::Notification(_) => {
            anyhow::bail!("unexpected message type in response to {method}")
        }
    };
    if let Some(err) = resp.error {
        return Err(peer_error(host, &err));
    }
    let result = resp.result.context("peer response had no result")?;
    serde_json::from_value(result).with_context(|| format!("parse {method} result"))
}

#[cfg(test)]
mod mesh_tests {
    use super::*;

    #[tokio::test]
    async fn connect_tcp_reaches_a_listening_peer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        connect_tcp(&addr, Duration::from_secs(5)).await.unwrap();
    }

    #[tokio::test]
    async fn connect_tcp_names_the_address_and_os_cause_on_refusal() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        drop(listener);
        let err = connect_tcp(&addr, Duration::from_secs(5))
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.starts_with(&format!("connect {addr}: ")), "{msg}");
        assert!(msg.contains("os error"), "{msg}");
    }

    #[tokio::test]
    async fn connect_tcp_times_out_with_a_clear_error() {
        let err = connect_tcp("192.0.2.1:7443", Duration::ZERO)
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg == "connect 192.0.2.1:7443 timed out after 0s"
                || msg.starts_with("connect 192.0.2.1:7443: "),
            "{msg}"
        );
    }

    fn server_leaf_der(host_cn: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(dir.path(), "founder").unwrap();
        let (csr, _) = utils::pki::build_peer_csr(host_cn, utils::pki::PeerRole::Server).unwrap();
        let (pem, _) =
            utils::pki::sign_peer_csr(dir.path(), &csr, host_cn, utils::pki::PeerRole::Server)
                .unwrap();
        rustls_pemfile::certs(&mut pem.as_bytes())
            .next()
            .unwrap()
            .unwrap()
            .to_vec()
    }

    #[test]
    fn dialling_x_refuses_y_answering() {
        let y = server_leaf_der("system-y");
        let err = check_peer_identity("10.0.0.5", "system-x", &y, false).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("answered as system system-y"), "got: {msg}");
        assert!(msg.contains("expects system-x"), "got: {msg}");
        assert!(msg.contains("may be stale"), "got: {msg}");
    }

    #[test]
    fn dialling_x_accepts_x() {
        let x = server_leaf_der("system-x");
        assert!(check_peer_identity("10.0.0.5", "system-x", &x, false).unwrap());
        assert!(check_peer_identity("10.0.0.5", "system-x", &x, true).unwrap());
    }

    fn identityless_server_leaf_der() -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(dir.path(), "founder").unwrap();
        let key = utils::pki::KeyPair::generate_p256().unwrap();
        let csr = rcgen::CertificateParams::new(vec![utils::pki::MESH_SERVER_SAN.to_owned()])
            .unwrap()
            .serialize_request(&key)
            .unwrap()
            .pem()
            .unwrap();
        let (pem, _) =
            utils::pki::sign_peer_csr(dir.path(), &csr, "system-x", utils::pki::PeerRole::Server)
                .unwrap();
        rustls_pemfile::certs(&mut pem.as_bytes())
            .next()
            .unwrap()
            .unwrap()
            .to_vec()
    }

    #[test]
    fn pinned_peer_without_identity_name_is_refused() {
        let leaf = identityless_server_leaf_der();
        let err = check_peer_identity("10.0.0.5", "system-x", &leaf, true).unwrap_err();
        assert!(
            format!("{err}").contains("presented no identity name"),
            "got: {err}"
        );
    }

    #[test]
    fn unpinned_peer_without_identity_name_is_accepted() {
        let leaf = identityless_server_leaf_der();
        assert!(!check_peer_identity("10.0.0.5", "system-x", &leaf, false).unwrap());
    }

    #[tokio::test]
    async fn tracked_dial_scopes_the_expected_peer() {
        let targets = vec!["10.0.0.5".to_owned()];
        let seen = dialer::try_targets_tracked(Some("system-x"), &targets, |_| async {
            Ok(DIAL_PEER.try_with(Clone::clone).ok())
        })
        .await
        .unwrap();
        assert_eq!(seen.as_deref(), Some("system-x"));
        let unset = dialer::try_targets(&targets, |_| async {
            Ok(DIAL_PEER.try_with(Clone::clone).ok())
        })
        .await
        .unwrap();
        assert_eq!(unset, None);
    }

    fn classified(kind: &str, code: &str, message: &str) -> utils::jsonrpc::ErrorObject {
        utils::jsonrpc::ErrorObject {
            code: -32603,
            message: message.to_owned(),
            data: Some(serde_json::json!({ "kind": kind, "code": code })),
        }
    }

    #[test]
    fn a_peer_401_is_never_relayed() {
        let e = peer_error("10.0.0.1", &classified("unauthorized", "auth.denied", "no"));
        let oe = e.downcast_ref::<contract::OrcaError>().unwrap();
        assert_eq!(oe.kind, contract::ErrorKind::Forbidden);
        assert_eq!(oe.code.as_deref(), Some("auth.denied"));
    }

    #[test]
    fn a_peer_error_code_is_relayed_only_in_orca_code_shape() {
        let long = "a".repeat(65);
        for bad in [
            "",
            "Args.Invalid",
            "args invalid",
            "args-invalid",
            long.as_str(),
        ] {
            let e = peer_error("10.0.0.1", &classified("invalid", bad, "x"));
            let oe = e.downcast_ref::<contract::OrcaError>().unwrap();
            assert_eq!(oe.code, None, "{bad:?}");
        }
        let e = peer_error("10.0.0.1", &classified("invalid", "args.invalid_2", "x"));
        let oe = e.downcast_ref::<contract::OrcaError>().unwrap();
        assert_eq!(oe.code.as_deref(), Some("args.invalid_2"));
    }

    #[test]
    fn a_peer_message_is_stripped_of_control_characters_and_capped() {
        let e = peer_error(
            "10.0.0.1",
            &classified("invalid", "args.invalid", "bad\n\u{1b}[31mid\r"),
        );
        let oe = e.downcast_ref::<contract::OrcaError>().unwrap();
        assert_eq!(oe.message, "bad[31mid");

        let huge = "\u{e9}".repeat(PEER_MESSAGE_MAX);
        let e = peer_error("10.0.0.1", &utils::jsonrpc::ErrorObject::internal(&huge));
        let shown = format!("{e}");
        assert!(shown.len() <= "peer returned error: ".len() + PEER_MESSAGE_MAX);
        assert!(e.downcast_ref::<PeerAnswered>().is_some());
    }

    #[test]
    fn ping_result_deserializes_rc24_without_addressing() {
        let json = serde_json::json!({
            "peer_id": "abc",
            "version": "0.0.3",
            "hostname": "abc123",
        });
        let r: MeshPingResult = serde_json::from_value(json).unwrap();
        assert_eq!(r.peer_id, "abc");
        assert!(r.addressing.is_none());
    }

    #[test]
    fn ping_result_roundtrip_rc25_with_addressing() {
        let json = serde_json::json!({
            "peer_id": "abc",
            "version": "0.0.4",
            "hostname": "abc123",
            "addressing": {
                "display_name": "host-g",
                "channels": [
                    { "kind": "lan_v4", "value": "10.0.0.8" },
                    { "kind": "tailscale_v4", "value": "100.64.0.2" },
                ],
            },
        });
        let r: MeshPingResult = serde_json::from_value(json).unwrap();
        let a = r.addressing.expect("addressing populated");
        assert_eq!(a.display_name, "host-g");
        assert_eq!(a.channels.len(), 2);
        assert_eq!(a.channels[0].kind, "lan_v4");
        assert_eq!(a.channels[0].value, "10.0.0.8");
        assert_eq!(a.channels[1].kind, "tailscale_v4");
    }

    #[test]
    fn ping_result_serialize_omits_none_addressing() {
        let r = MeshPingResult {
            peer_id: "abc".into(),
            version: "0.0.4".into(),
            hostname: "abc123".into(),
            camel_wire: false,
            bound_envelopes: false,
            addressing: None,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert!(
            v.get("addressing").is_none(),
            "None must be skipped on wire"
        );
    }

    #[expect(
        clippy::disallowed_types,
        reason = "walks serialized wire output generically"
    )]
    fn keys(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, child) in m {
                    out.push(k.clone());
                    keys(child, out);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|c| keys(c, out)),
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }

    fn snake_case_roster() -> MeshListOutput {
        MeshListOutput {
            members: vec![
                MeshMember::Joined(Box::new(MeshPeerDto {
                    peer_id: "p1".into(),
                    hostname: "h".into(),
                    addr: String::new(),
                    port: 7777,
                    last_seen_at: 1,
                    trust_wire: None,
                    status: "active".into(),
                    routes: Routes::new(),
                    local: false,
                    reachable: Some(true),
                    latency_ms: Some(3),
                    probe_error: Some("e".into()),
                    version: Some("v".into()),
                    target: Some("t".into()),
                    frontend: Some("f".into()),
                    mode: Some("daemon".into()),
                    channel: Some("rc".into()),
                    pinned_to: Some("v".into()),
                    update_latest: Some("v".into()),
                    update_available: Some(false),
                    update_checked_secs: Some(1),
                    asleep: false,
                    system: Some(system::system_info_types::TopologyFacts {
                        system_type: Some("vm".into()),
                        parent_kind: Some("proxmox".into()),
                        primary_ipv4: Some("10.0.0.1".into()),
                        ..Default::default()
                    }),
                    pubkey_fp: Some("fp".into()),
                    plugin_tools: Vec::new(),
                })),
                MeshMember::Handshaking(MeshPendingOfferDto {
                    offer_id: "o".into(),
                    direction: "in".into(),
                    peer_pubkey_fp: "fp".into(),
                    peer_hostname: "h".into(),
                    peer_addr: "10.0.0.2".into(),
                    peer_port: 7777,
                    inviter_peer_id: Some("p".into()),
                    mesh_id: Some("m".into()),
                    expires_at: 1,
                    ttl_secs: 1,
                    created_at: 1,
                }),
                MeshMember::Discovered(MeshDiscoveryRowDto {
                    pubkey_fp: "fp".into(),
                    candidate_id: Some(utils::id::Id::mint()),
                    peer_id: Some("p".into()),
                    hostname: "h".into(),
                    addr: "10.0.0.3".into(),
                    port: 7777,
                    discovery_state: "seen".into(),
                    can_invite: true,
                    first_seen_at: 1,
                    last_seen_at: 1,
                }),
            ],
            next_cursor: Some("c".into()),
            total: Some(3),
        }
    }

    #[test]
    fn mesh_json_rpc_payloads_are_snake_case() {
        let ping = MeshPingResult {
            peer_id: "abc".into(),
            version: "0.0.4".into(),
            hostname: "h".into(),
            camel_wire: false,
            bound_envelopes: false,
            addressing: Some(HostAddressingSnapshot {
                display_name: "host-g".into(),
                channels: vec![AddressChannel {
                    kind: "lan_v4".into(),
                    kind_label: "LAN".into(),
                    value: "10.0.0.8".into(),
                }],
            }),
        };
        let bundle = ReplicateBundle {
            peer_id: "abc".into(),
            issued_at: 1,
            entities: std::collections::BTreeMap::new(),
        };
        let dev_sync = MeshDevSyncResult {
            status: "synced".into(),
            detail: None,
            commits_pulled: Some(1),
        };
        let roster = snake_case_roster();
        for v in [
            serde_json::to_value(&ping).unwrap(),
            serde_json::to_value(&bundle).unwrap(),
            serde_json::to_value(&dev_sync).unwrap(),
            serde_json::to_value(&roster).unwrap(),
        ] {
            let mut ks = Vec::new();
            keys(&v, &mut ks);
            let camel: Vec<_> = ks
                .iter()
                .filter(|k| k.chars().any(|c| c.is_ascii_uppercase()))
                .collect();
            assert!(
                camel.is_empty(),
                "camelCase keys on mesh wire: {camel:?} in {v}"
            );
        }
        let camel: MeshPingResult = serde_json::from_value(serde_json::json!({
            "peerId": "abc", "version": "1", "hostname": "h",
            "addressing": {"displayName": "d", "channels": []},
        }))
        .unwrap();
        assert_eq!(camel.peer_id, "abc");
        assert_eq!(camel.addressing.unwrap().display_name, "d");
    }

    #[test]
    fn ping_camel_wire_marker_is_independent_of_version_format() {
        for version in [
            "0.2.1-rc.12-dev+g1234abc",
            "0.2.1-rc.12-dev+g1234abc.dirty",
            "0.0.0",
        ] {
            let r: MeshPingResult = serde_json::from_value(serde_json::json!({
                "peer_id": "p", "version": version, "hostname": "h", "camel_wire": true,
            }))
            .unwrap();
            assert!(r.camel_wire, "{version}");
        }
        let rc11: MeshPingResult = serde_json::from_value(serde_json::json!({
            "peer_id": "p", "version": "0.2.1-rc.11", "hostname": "h",
        }))
        .unwrap();
        assert!(
            !rc11.camel_wire,
            "a peer that omits the marker predates the wire"
        );
    }
}

#[cfg(test)]
mod mesh_snapshot_tests {
    use super::*;

    fn joined(peer_id: &str, hostname: &str, status: &str, local: bool) -> MeshMember {
        MeshMember::Joined(Box::new(make_peer(peer_id, hostname, status, local)))
    }

    pub(super) fn make_peer(
        peer_id: &str,
        hostname: &str,
        status: &str,
        local: bool,
    ) -> MeshPeerDto {
        MeshPeerDto {
            peer_id: peer_id.into(),
            hostname: hostname.into(),
            addr: "10.0.0.1".into(),
            port: 7777,
            last_seen_at: 0,
            trust_wire: None,
            status: status.into(),
            routes: Routes::new(),
            local,
            reachable: None,
            latency_ms: None,
            probe_error: None,
            version: None,
            target: None,
            frontend: None,
            mode: None,
            channel: None,
            pinned_to: None,
            update_latest: None,
            update_available: None,
            update_checked_secs: None,
            asleep: false,
            system: None,
            pubkey_fp: None,
            plugin_tools: Vec::new(),
        }
    }

    #[test]
    fn joined_member_omits_top_level_addr() {
        // The collapse: `addr` is never serialized — every address is an equal
        // channel in `addresses`. Guards against a regression that reintroduces
        // a privileged top-level address on the roster row.
        let dto = make_peer("p1", "h", "active", false);
        let v = serde_json::to_value(&dto).unwrap();
        assert!(
            v.get("addr").is_none(),
            "roster row must not serialize a top-level addr, got: {v}"
        );
        // And it still round-trips a legacy inbound `addr` (serde default).
        let back: MeshPeerDto =
            serde_json::from_value(serde_json::json!({"peerId":"p1","hostname":"h","addr":"10.0.0.9","port":7777,"lastSeenAt":0,"localSecure":false,"peerSecure":false,"status":"active"})).unwrap();
        assert_eq!(back.addr, "10.0.0.9");
    }

    fn candidate_id(pubkey_fp: &str) -> String {
        thread_local! {
            static IDS: std::cell::RefCell<std::collections::HashMap<String, String>> =
                std::cell::RefCell::default();
        }
        IDS.with(|ids| {
            ids.borrow_mut()
                .entry(pubkey_fp.to_owned())
                .or_insert_with(utils::id::new)
                .clone()
        })
    }

    fn discovered(
        pubkey_fp: &str,
        peer_id: Option<&str>,
        hostname: &str,
        discovery_state: &str,
    ) -> MeshMember {
        MeshMember::Discovered(MeshDiscoveryRowDto {
            pubkey_fp: pubkey_fp.into(),
            candidate_id: candidate_id(pubkey_fp).parse().ok(),
            peer_id: peer_id.map(Into::into),
            hostname: hostname.into(),
            addr: "10.0.0.2".into(),
            port: 7777,
            discovery_state: discovery_state.into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 42,
        })
    }

    #[test]
    fn candidate_id_comes_from_the_row_and_empty_peer_id_is_refused() {
        let SnapshotParts {
            candidates, stale, ..
        } = classify_snapshot(
            vec![
                discovered("fp", Some(""), "h", "unclaimed"),
                discovered("fp2", None, "h2", "unclaimed"),
                discovered("fp3", Some(""), "h3", "seen"),
            ],
            0,
        );
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].id, candidate_id("fp"));
        assert!(candidates[0].peer_id.is_none());
        assert_eq!(candidates[1].id, candidate_id("fp2"));
        assert!(stale.is_empty());
    }

    fn disc_row(fp: &str, peer_id: Option<&str>, addr: &str) -> ::db::mesh::DiscoveryRow {
        ::db::mesh::DiscoveryRow {
            pubkey_fp: fp.into(),
            candidate_id: candidate_id(fp),
            peer_id: peer_id.map(Into::into),
            hostname: "h".into(),
            addr: addr.into(),
            port: 7777,
            state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        }
    }

    fn resolve(
        addr: Option<&str>,
        id: &str,
        port: Option<u16>,
        rows: &[::db::mesh::DiscoveryRow],
    ) -> Result<CandidateTarget> {
        resolve_target(
            TargetRequest {
                action: "join",
                addr: addr.map(Into::into),
                id: Some(id),
                port,
            },
            rows,
            0,
            |_| Ok(None),
        )
    }

    #[test]
    fn an_ingested_candidate_id_is_a_system_id_that_resolves_read_only() {
        let conn = ::db::testing::test_conn().unwrap();
        ::db::mesh::upsert_discovery(
            &conn,
            ::db::mesh::DiscoveredPeer {
                pubkey_fp: "fp-ingest",
                peer_id: None,
                hostname: "h-ingest",
                addr: "10.0.0.7",
                port: 7777,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        let rows = ::db::mesh::list_discovery(&conn).unwrap();
        let id = rows[0].candidate_id.clone();
        assert!(id.parse::<system::system_id::SystemId>().is_ok());
        assert_eq!(
            find_discovered(&rows, &id, |_| Ok(None)).unwrap().addr,
            "10.0.0.7"
        );
        let unknown = utils::id::new();
        assert_eq!(
            find_discovered(&rows, &unknown, |_| Ok(None))
                .unwrap_err()
                .to_string(),
            format!("no discovered candidate with id {unknown}")
        );
        assert_eq!(
            ::db::mesh::list_discovery(&conn).unwrap()[0].candidate_id,
            id
        );
        let claims: i64 = conn
            .query_row("SELECT COUNT(*) FROM claim_identity", [], |r| r.get(0))
            .unwrap();
        assert_eq!(claims, 0);
    }

    #[test]
    fn a_discovered_candidate_resolves_by_its_derived_or_announced_id() {
        let rows = vec![
            disc_row("fp", None, "10.0.0.2"),
            disc_row("fp2", Some(""), "10.0.0.3"),
            disc_row("fp3", Some("sys-3"), "10.0.0.4"),
        ];
        let none = |_: &str| Ok(None);
        assert_eq!(
            find_discovered(&rows, &candidate_id("fp"), none)
                .unwrap()
                .addr,
            "10.0.0.2"
        );
        assert_eq!(
            find_discovered(&rows, &candidate_id("fp2"), none)
                .unwrap()
                .addr,
            "10.0.0.3"
        );
        assert_eq!(
            find_discovered(&rows, "sys-3", none).unwrap().addr,
            "10.0.0.4"
        );
        assert!(find_discovered(&rows, "", none).is_err());
        assert!(find_discovered(&rows, "nope", none).is_err());
    }

    #[test]
    fn a_known_member_with_a_different_pinned_fp_is_refused() {
        let rows = vec![disc_row("fp3", Some("sys-3"), "10.0.0.4")];
        let err = find_discovered(&rows, "sys-3", |_| Ok(Some("other".into()))).unwrap_err();
        assert_eq!(
            err.to_string(),
            "discovered candidate sys-3 does not present its trusted pubkey"
        );
        assert!(find_discovered(&rows, "sys-3", |_| Ok(Some("fp3".into()))).is_ok());
    }

    #[test]
    fn a_pinned_fp_lookup_error_refuses_the_candidate() {
        let rows = vec![disc_row("fp3", Some("sys-3"), "10.0.0.4")];
        let err = find_discovered(&rows, "sys-3", |_| anyhow::bail!("db down")).unwrap_err();
        assert_eq!(err.to_string(), "db down");
    }

    #[test]
    fn candidate_target_accepts_a_matching_explicit_addr() {
        let rows = vec![disc_row("fp", None, "10.0.0.2")];
        let id = candidate_id("fp");
        let t = resolve(Some("10.0.0.2"), &id, None, &rows).unwrap();
        assert_eq!(t.addr, "10.0.0.2");
        assert_eq!(t.pubkey_fp.as_deref(), Some("fp"));
        let t = resolve(Some("10.0.0.2:7777"), &id, None, &rows).unwrap();
        assert_eq!(t.addr, "10.0.0.2");
    }

    #[test]
    fn candidate_target_refuses_a_mismatched_addr() {
        let rows = vec![disc_row("fp", None, "10.0.0.2")];
        let id = candidate_id("fp");
        let err = resolve(Some("10.0.0.9"), &id, None, &rows).err().unwrap();
        assert_eq!(
            err.to_string(),
            format!("addr 10.0.0.9 does not match discovered candidate {id} at 10.0.0.2")
        );
    }

    #[test]
    fn candidate_target_falls_back_to_the_discovered_port() {
        let rows = vec![disc_row("fp", None, "10.0.0.2")];
        let id = candidate_id("fp");
        assert_eq!(resolve(None, &id, None, &rows).unwrap().port, Some(7777));
        assert_eq!(
            resolve(None, &id, Some(9000), &rows).unwrap().port,
            Some(9000)
        );
    }

    #[test]
    fn candidate_target_refuses_an_unknown_id() {
        let rows = vec![disc_row("fp", None, "10.0.0.2")];
        let err = resolve(None, "nope", None, &rows).err().unwrap();
        assert_eq!(err.to_string(), "no discovered candidate with id nope");
    }

    #[test]
    fn candidate_target_refuses_a_duplicate_peer_id() {
        let rows = vec![
            disc_row("fp", Some("sys-1"), "10.0.0.2"),
            disc_row("fp2", Some("sys-1"), "10.0.0.3"),
        ];
        let err = resolve(None, "sys-1", None, &rows).err().unwrap();
        assert_eq!(
            err.to_string(),
            "id sys-1 is claimed by 2 discovered candidates; refusing to pick one"
        );
    }

    #[test]
    fn candidate_target_resolves_rows_sharing_an_addr_by_fp() {
        let rows = vec![
            disc_row("fp", None, "10.0.0.2"),
            disc_row("fp2", None, "10.0.0.2"),
        ];
        let t = resolve(None, &candidate_id("fp2"), None, &rows).unwrap();
        assert_eq!(t.pubkey_fp.as_deref(), Some("fp2"));
        let t = resolve(None, &candidate_id("fp"), None, &rows).unwrap();
        assert_eq!(t.pubkey_fp.as_deref(), Some("fp"));
    }

    #[test]
    fn candidate_target_refuses_a_stale_row() {
        let rows = vec![disc_row("fp", None, "10.0.0.2")];
        let id = candidate_id("fp");
        let err = resolve_target(
            TargetRequest {
                action: "join",
                addr: None,
                id: Some(&id),
                port: None,
            },
            &rows,
            DISCOVERY_TTL_SECS + 1,
            |_| Ok(None),
        )
        .err()
        .unwrap();
        assert_eq!(
            err.to_string(),
            format!(
                "discovered candidate {id} was last seen {}s ago; rediscover it first",
                DISCOVERY_TTL_SECS + 1
            )
        );
        assert!(
            resolve_target(
                TargetRequest {
                    action: "join",
                    addr: None,
                    id: Some(&id),
                    port: None
                },
                &rows,
                DISCOVERY_TTL_SECS,
                |_| Ok(None)
            )
            .is_ok()
        );
    }

    fn handshaking(offer_id: &str, expires_at: i64) -> MeshMember {
        MeshMember::Handshaking(MeshPendingOfferDto {
            offer_id: offer_id.into(),
            direction: "inbound".into(),
            peer_pubkey_fp: "fp".into(),
            peer_hostname: "h".into(),
            peer_addr: "10.0.0.3".into(),
            peer_port: 7777,
            inviter_peer_id: None,
            mesh_id: None,
            expires_at,
            ttl_secs: 60,
            created_at: 0,
        })
    }

    #[test]
    fn inbound_offers_keep_non_expired_drop_expired() {
        let members = vec![handshaking("fresh", 1000), handshaking("stale", 50)];
        let SnapshotParts {
            inbound_offers: offers,
            ..
        } = classify_snapshot(members, 500);
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].offer_id, "fresh");
    }

    #[test]
    fn candidates_drop_self_echo() {
        let members = vec![
            joined("self", "myhost", "active", true),
            discovered("fp1", Some("x"), "MyHost", "unclaimed"),
            discovered("fp2", Some("y"), "other", "unclaimed"),
        ];
        let SnapshotParts {
            candidates, stale, ..
        } = classify_snapshot(members, 0);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].hostname, "other");
        // self-echo lands in stale with the dedicated reason.
        assert!(stale.iter().any(|s| s.reason == "stale self identity"));
    }

    #[test]
    fn candidates_drop_already_joined() {
        let members = vec![
            joined("a", "ha", "active", false),
            discovered("fp", Some("a"), "ha", "unclaimed"),
        ];
        let SnapshotParts { candidates, .. } = classify_snapshot(members, 0);
        assert!(candidates.is_empty());
    }

    #[test]
    fn stale_includes_inactive_joined_as_departed() {
        let members = vec![joined("gone", "gone", "departed", false)];
        let SnapshotParts { stale, .. } = classify_snapshot(members, 0);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].reason, "departed");
        assert_eq!(stale[0].peer_id, "gone");
    }

    #[test]
    fn stale_includes_orphan_discovered_with_peer_id() {
        // Non-unclaimed discovery row with a peer_id but no matching joined.
        let members = vec![discovered("fp", Some("orph"), "host", "mesh:other")];
        let SnapshotParts {
            candidates, stale, ..
        } = classify_snapshot(members, 0);
        assert!(candidates.is_empty());
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].reason, "orphan");
    }

    #[test]
    fn match_clusters_ip_first_then_hostname() {
        let mut p_ip = make_peer("byip", "ignored", "active", false);
        p_ip.routes
            .push(labeled(Route::learned("lan_v4", "10.0.0.99", "test", 0)));
        let p_host = make_peer("byname", "node-b", "active", false);
        let members = vec![
            MeshMember::Joined(Box::new(p_ip)),
            MeshMember::Joined(Box::new(p_host)),
        ];

        let clusters = vec![contract::ClusterEntry {
            endpoint: "ep".into(),
            name: Some("alpha".into()),
            quorate: Some(true),
            nodes: vec![
                contract::ClusterNode {
                    name: "node-a".into(),
                    ip: Some("10.0.0.99".into()),
                    online: Some(true),
                },
                contract::ClusterNode {
                    name: "node-b".into(),
                    ip: None,
                    online: Some(true),
                },
            ],
        }];

        let m = match_clusters(&members, &clusters);
        assert_eq!(m.get("byip").map(String::as_str), Some("alpha"));
        assert_eq!(m.get("byname").map(String::as_str), Some("alpha"));
    }

    // ── system.list --instances helpers ────────────────────────────────────────────────

    #[test]
    fn update_state_is_shown_only_to_callers_the_update_verb_admits() {
        let as_role = |role: &str| {
            contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed())).with_auth(
                contract::CallerIdentity {
                    user_id: format!("u-{role}"),
                    username: role.into(),
                    role: role.into(),
                    can_mutate: false,
                },
            )
        };
        assert!(!may_see_update_state(&as_role("read-only")));
        assert!(!may_see_update_state(&as_role("user")));
        assert!(may_see_update_state(&as_role("admin")));
        let mut owner = contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
        owner.set_owner_cli(true);
        assert!(may_see_update_state(&owner));
        let mut peer = make_peer("p1", "h", "active", false);
        peer.update_latest = Some("v2".into());
        peer.update_available = Some(true);
        peer.update_checked_secs = Some(5);
        peer.hide_update_state();
        assert_eq!(
            (
                peer.update_latest,
                peer.update_available,
                peer.update_checked_secs
            ),
            (None, None, None)
        );
    }

    #[test]
    fn alerts_are_shown_only_to_callers_the_notify_list_verb_admits() {
        let as_role = |role: &str| {
            contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed())).with_auth(
                contract::CallerIdentity {
                    user_id: format!("u-{role}"),
                    username: role.into(),
                    role: role.into(),
                    can_mutate: false,
                },
            )
        };
        let required = dispatch::required_role("notify.list").unwrap_or("super-admin");
        for role in ["read-only", "user", "admin", "super-admin"] {
            let admitted = contract::CallerIdentity {
                user_id: format!("u-{role}"),
                username: role.into(),
                role: role.into(),
                can_mutate: false,
            }
            .satisfies(required);
            assert_eq!(may_read_alerts(&as_role(role)), admitted, "{role}");
        }
        assert!(!may_read_alerts(&as_role("read-only")));
        assert!(may_read_alerts(&as_role("super-admin")));
        let mut owner = contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
        owner.set_owner_cli(true);
        assert!(may_read_alerts(&owner));
        let mut inst = build_instance(&make_peer("p1", "h", "active", false), false, 0);
        inst.alerts = Some(3);
        inst.hide_alerts();
        assert_eq!(inst.alerts, None);
    }

    fn addr(kind: &str, value: &str) -> MeshInstanceAddress {
        MeshInstanceAddress {
            kind: kind.into(),
            kind_label: format!("k:{kind}"),
            value: value.into(),
        }
    }

    #[test]
    fn reachable_addrs_v4_only() {
        let a = vec![addr("lan_v4", "10.0.0.5")];
        let r = reachable_addrs(
            &AddrFallback {
                label: "host",
                role: "system",
                origin: "10.0.0.5:12000",
            },
            &a,
            None,
            12000,
        );
        assert_eq!(r, vec!["10.0.0.5:12000"]);
    }

    #[test]
    fn reachable_addrs_v6_only() {
        let a = vec![addr("lan_v6", "fe80::1")];
        let r = reachable_addrs(
            &AddrFallback {
                label: "host",
                role: "system",
                origin: "[fe80::1]:12000",
            },
            &a,
            None,
            12000,
        );
        assert_eq!(r, vec!["[fe80::1]:12000"]);
    }

    #[test]
    fn reachable_addrs_both_v4_and_v6() {
        let a = vec![addr("lan_v4", "10.0.0.5"), addr("lan_v6", "fe80::1")];
        let r = reachable_addrs(
            &AddrFallback {
                label: "host",
                role: "system",
                origin: "10.0.0.5:12000",
            },
            &a,
            None,
            12000,
        );
        assert_eq!(r, vec!["10.0.0.5:12000", "[fe80::1]:12000"]);
    }

    #[test]
    fn reachable_addrs_fqdn_fallback() {
        let sys = system::system_info_types::TopologyFacts {
            fqdn: Some("host.lan".into()),
            ..Default::default()
        };
        let r = reachable_addrs(
            &AddrFallback {
                label: "host",
                role: "system",
                origin: "",
            },
            &[],
            Some(&sys),
            12000,
        );
        assert_eq!(r, vec!["host.lan:12000"]);
    }

    #[test]
    fn reachable_addrs_hostname_fallback_when_label_not_ip() {
        let r = reachable_addrs(
            &AddrFallback {
                label: "myhost",
                role: "system",
                origin: "",
            },
            &[],
            None,
            12000,
        );
        assert_eq!(r, vec!["myhost:12000"]);
    }

    #[test]
    fn reachable_addrs_origin_fallback_when_label_is_ip() {
        let r = reachable_addrs(
            &AddrFallback {
                label: "10.0.0.5",
                role: "system",
                origin: "10.0.0.5:12000",
            },
            &[],
            None,
            12000,
        );
        assert_eq!(r, vec!["10.0.0.5:12000"]);
    }

    #[test]
    fn reachable_addrs_origin_fallback_for_local_role() {
        let r = reachable_addrs(
            &AddrFallback {
                label: "hostname",
                role: "local",
                origin: "http://x",
            },
            &[],
            None,
            12000,
        );
        assert_eq!(r, vec!["http://x"]);
    }

    #[test]
    fn build_instance_local_role_and_origin_empty() {
        let p = make_peer(
            "019e7105-0000-7000-8000-000000000001",
            "myhost",
            "active",
            true,
        );
        let inst = build_instance(&p, true, 1000);
        assert_eq!(inst.role, "local");
        // Hard rule: the id is the bare peer_id UUIDv7, never prefixed.
        // Locality lives in `role`, so `id` == `peer_id`.
        assert_eq!(inst.id, "019e7105-0000-7000-8000-000000000001");
        assert_eq!(inst.peer_id, "019e7105-0000-7000-8000-000000000001");
        assert_eq!(inst.id, inst.peer_id);
        assert_eq!(inst.origin, "");
        // Local health defaults to "unknown" — frontend overlays the real
        // value from /api/health.
        assert_eq!(inst.health, "unknown");
    }

    #[test]
    fn build_instance_system_role_health_from_status() {
        let p = make_peer(
            "019e7105-0000-7000-8000-00000000000a",
            "ha",
            "active",
            false,
        );
        let inst = build_instance(&p, false, 1000);
        assert_eq!(inst.role, "system");
        assert_eq!(inst.id, "019e7105-0000-7000-8000-00000000000a");
        assert_eq!(inst.peer_id, "019e7105-0000-7000-8000-00000000000a");
        assert_eq!(inst.health, "up");
        assert_eq!(inst.origin, "10.0.0.1:7777");
        assert_eq!(inst.status.as_deref(), Some("active"));
    }

    #[test]
    fn build_instance_addresses_projected_with_kind_label() {
        let mut p = make_peer("a", "ha", "active", false);
        p.routes
            .push(labeled(Route::learned("lan_v4", "10.0.0.7", "mdns", 0)));
        let inst = build_instance(&p, false, 1000);
        assert_eq!(inst.addresses.len(), 1);
        assert_eq!(inst.addresses[0].kind, "lan_v4");
        assert_eq!(inst.addresses[0].kind_label, "LAN IPv4");
        assert_eq!(inst.addresses[0].value, "10.0.0.7");
    }
}

#[cfg(test)]
mod added_coverage {
    //! Extra pure/deterministic coverage: serde shapes, dispatch enums,
    //! classification edge branches, cluster matching on the `MeshInstance`
    //! projection, and the DB→DTO conversion. No network / DB / subprocess.
    use super::*;

    // ── helpers (independent from the other test modules) ────────────────────

    fn peer(peer_id: &str, hostname: &str, status: &str, local: bool) -> MeshPeerDto {
        mesh_snapshot_tests::make_peer(peer_id, hostname, status, local)
    }

    fn stale_row(id: &str, last_seen_at: Option<i64>) -> MeshStaleRow {
        MeshStaleRow {
            id: id.into(),
            peer_id: id.into(),
            hostname: "h".into(),
            addr: "192.0.2.1".into(),
            port: 7777,
            reason: "departed".into(),
            last_seen_at,
        }
    }

    #[test]
    fn local_row_is_up() {
        let p = peer("019e7105-0000-7000-8000-0000000000a1", "me", "active", true);
        assert_eq!(build_instance(&p, true, 0).state, SystemState::Up);
    }

    #[test]
    fn asleep_is_distinct_from_unreachable() {
        let mut p = peer("019e7105-0000-7000-8000-0000000000a2", "h", "active", false);
        p.asleep = true;
        p.reachable = Some(false);
        assert_eq!(build_instance(&p, false, 0).state, SystemState::Asleep);
        p.asleep = false;
        assert_eq!(build_instance(&p, false, 0).state, SystemState::Unreachable);
    }

    #[test]
    fn reachability_maps_to_up_or_stale() {
        let mut p = peer("019e7105-0000-7000-8000-0000000000a3", "h", "active", false);
        p.reachable = Some(true);
        assert_eq!(build_instance(&p, false, 0).state, SystemState::Up);
        p.reachable = None;
        assert_eq!(build_instance(&p, false, 0).state, SystemState::Stale);
    }

    #[test]
    fn state_serializes_lowercase() {
        let wire = serde_json::to_string(&SystemState::Unreachable).unwrap();
        assert_eq!(wire, "\"unreachable\"");
    }

    #[test]
    fn route_prefers_last_reached_then_reachable_then_origin() {
        let mut p = peer("019e7105-0000-7000-8000-0000000000a4", "h", "active", false);
        p.routes
            .push(labeled(Route::learned("lan_v4", "192.0.2.7", "mdns", 0)));
        let mut inst = build_instance(&p, false, 0);
        resolve_route(&mut inst, Some("192.0.2.9:7777".into()));
        assert_eq!(inst.route, "192.0.2.9:7777");
        resolve_route(&mut inst, None);
        assert_eq!(inst.route, "192.0.2.7:7777");
        inst.reachable_addrs.clear();
        resolve_route(&mut inst, None);
        assert_eq!(inst.route, inst.origin);
    }

    #[test]
    fn stale_rows_drop_members_and_keep_the_newest_copy() {
        let member = build_instance(
            &peer("019e7105-0000-7000-8000-0000000000b1", "m", "active", false),
            false,
            0,
        );
        let rows = vec![
            stale_row("019e7105-0000-7000-8000-0000000000b1", Some(9)),
            stale_row("019e7105-0000-7000-8000-0000000000b2", Some(5)),
            stale_row("019e7105-0000-7000-8000-0000000000b2", Some(8)),
            stale_row("019e7105-0000-7000-8000-0000000000b2", None),
        ];
        let kept = newest_stale_per_id(rows, &[member]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "019e7105-0000-7000-8000-0000000000b2");
        assert_eq!(kept[0].last_seen_at, Some(8));
    }

    // ── labeled() over more kinds ────────────────────────────────────────────

    #[test]
    fn labeled_stamps_known_and_unknown_kinds() {
        let ts = labeled(Route::learned("tailscale_v4", "100.64.0.1", "test", 0));
        assert_eq!(ts.kind_label.as_deref(), Some("Tailscale IPv4"));
        let fq = labeled(Route::learned("fqdn", "host.lan", "test", 0));
        assert_eq!(fq.kind_label.as_deref(), Some("FQDN"));
        // Unknown kinds pass through untranslated but are still stamped Some.
        let wg = labeled(Route::learned("wireguard_v4", "10.0.9.9", "test", 0));
        assert_eq!(wg.kind_label.as_deref(), Some("wireguard_v4"));
    }

    // ── dto From<PeerSummary> — legacy addr fold + dedup ─────────────────────

    fn summary(addr: &str, routes: Routes) -> db::mesh::PeerSummary {
        db::mesh::PeerSummary {
            peer_id: "p".into(),
            hostname: "h".into(),
            addr: addr.into(),
            port: 12002,
            last_seen_at: 7,
            status: "active".into(),
            routes,
            pubkey_fp: Some("fp".into()),
        }
    }

    #[test]
    fn from_summary_folds_legacy_addr_into_routes_as_channel() {
        let dto: MeshPeerDto = summary("1.2.3.4", Routes::new()).into();
        // The legacy single addr becomes a "legacy" channel so it isn't lost
        // now that `addr` is no longer serialized.
        assert!(dto.routes.iter().any(|r| r.value == "1.2.3.4"));
        let legacy = dto.routes.iter().find(|r| r.value == "1.2.3.4").unwrap();
        assert_eq!(legacy.kind, "legacy");
        assert!(legacy.kind_label.is_some(), "folded route must be stamped");
        assert_eq!(dto.pubkey_fp.as_deref(), Some("fp"));
    }

    #[test]
    fn from_summary_skips_legacy_fold_when_value_already_present() {
        let mut routes = Routes::new();
        routes.push(labeled(Route::learned("lan_v4", "1.2.3.4", "mdns", 0)));
        let dto: MeshPeerDto = summary("1.2.3.4", routes).into();
        // No duplicate "legacy" channel for a value an existing route carries.
        assert_eq!(
            dto.routes.iter().filter(|r| r.value == "1.2.3.4").count(),
            1
        );
        assert!(!dto.routes.iter().any(|r| r.kind == "legacy"));
    }

    #[test]
    fn from_summary_empty_addr_adds_no_legacy_route() {
        let dto: MeshPeerDto = summary("", Routes::new()).into();
        assert!(dto.routes.is_empty());
        assert_eq!(dto.addr, "");
    }

    // ── member_sort_key — state ordinal + identity ordering ───────────────────

    #[test]
    fn member_sort_key_orders_by_state_then_identity() {
        let j = MeshMember::Joined(Box::new(peer("z", "h", "active", false)));
        let h = MeshMember::Handshaking(MeshPendingOfferDto {
            offer_id: "off".into(),
            direction: "inbound".into(),
            peer_pubkey_fp: "fp".into(),
            peer_hostname: "h".into(),
            peer_addr: "10.0.0.3".into(),
            peer_port: 7777,
            inviter_peer_id: None,
            mesh_id: None,
            expires_at: 0,
            ttl_secs: 0,
            created_at: 0,
        });
        let d = MeshMember::Discovered(MeshDiscoveryRowDto {
            pubkey_fp: "fpd".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: None,
            hostname: "h".into(),
            addr: "10.0.0.4".into(),
            port: 7777,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        });
        assert_eq!(member_sort_key(&j), (0, "z".to_owned()));
        assert_eq!(member_sort_key(&h), (1, "off".to_owned()));
        // Discovered with no peer_id falls back to the pubkey fingerprint.
        assert_eq!(member_sort_key(&d), (2, "fpd".to_owned()));
    }

    // ── classify_snapshot — additional branches ──────────────────────────────

    #[test]
    fn classify_no_local_row_treats_unclaimed_as_candidate() {
        // With no local joined row, own_hostname is empty so nothing is a
        // self-echo — an unclaimed discovery becomes a candidate.
        let members = vec![MeshMember::Discovered(MeshDiscoveryRowDto {
            pubkey_fp: "fp".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: Some("x".into()),
            hostname: "anyhost".into(),
            addr: "10.0.0.2".into(),
            port: 7777,
            discovery_state: "unclaimed".into(),
            can_invite: false,
            first_seen_at: 0,
            last_seen_at: 9,
        })];
        let SnapshotParts {
            candidates, stale, ..
        } = classify_snapshot(members, 0);
        assert_eq!(candidates.len(), 1);
        assert!(!candidates[0].can_invite);
        assert!(stale.is_empty());
    }

    #[test]
    fn classify_non_unclaimed_discovery_without_peer_id_is_skipped() {
        // Claimed (mesh:*) discovery row with NO peer_id is neither a candidate
        // nor a stale row — it silently drops.
        let members = vec![MeshMember::Discovered(MeshDiscoveryRowDto {
            pubkey_fp: "fp".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: None,
            hostname: "host".into(),
            addr: "10.0.0.2".into(),
            port: 7777,
            discovery_state: "mesh:other".into(),
            can_invite: false,
            first_seen_at: 0,
            last_seen_at: 0,
        })];
        let SnapshotParts {
            candidates, stale, ..
        } = classify_snapshot(members, 0);
        assert!(candidates.is_empty());
        assert!(stale.is_empty());
    }

    #[test]
    fn classify_departed_uses_peer_id_when_hostname_empty() {
        let members = vec![MeshMember::Joined(Box::new(peer(
            "pid", "", "departed", false,
        )))];
        let SnapshotParts { stale, .. } = classify_snapshot(members, 0);
        assert_eq!(stale.len(), 1);
        // Empty hostname falls back to the peer_id for the display label.
        assert_eq!(stale[0].hostname, "pid");
    }

    #[test]
    fn classify_local_departed_row_is_not_stale() {
        // The local row is never classified as departed even when inactive.
        let members = vec![MeshMember::Joined(Box::new(peer(
            "me", "myhost", "departed", true,
        )))];
        let SnapshotParts { stale, .. } = classify_snapshot(members, 0);
        assert!(stale.is_empty());
    }

    // ── build_instance — down health + update flags ──────────────────────────

    #[test]
    fn instance_last_checked_shares_the_last_seen_unit() {
        let now = utils::time::now().unix_seconds();
        let mut p = peer("p", "h", "active", false);
        p.last_seen_at = now;
        let inst = build_instance(&p, false, now);
        let checked = inst.last_checked.unwrap();
        assert!(
            (checked - p.last_seen_at).abs() < 60,
            "{checked} vs {}",
            p.last_seen_at
        );
        let mut q = peer("q", "h2", "departed", false);
        q.last_seen_at = now;
        let SnapshotParts { stale, .. } =
            classify_snapshot(vec![MeshMember::Joined(Box::new(q))], now);
        assert!(!stale.is_empty());
        for s in &stale {
            let t = s.last_seen_at.expect("stale row carries last_seen_at");
            assert!((t - now).abs() < 60, "{t} vs {now}");
        }
    }

    #[test]
    fn build_instance_down_health_for_inactive_remote() {
        let inst = build_instance(&peer("p", "h", "departed", false), false, 5);
        assert_eq!(inst.health, "down");
        assert_eq!(inst.last_checked, Some(5));
        assert!(!inst.update_available);
    }

    #[test]
    fn build_instance_carries_update_and_meta_fields() {
        let mut p = peer("p", "h", "active", false);
        p.update_available = Some(true);
        p.update_latest = Some("0.9.0".into());
        p.version = Some("0.8.0".into());
        p.channel = Some("beta".into());
        p.update_checked_secs = Some(120);
        let inst = build_instance(&p, false, 0);
        assert!(inst.update_available);
        assert_eq!(inst.update_latest.as_deref(), Some("0.9.0"));
        assert_eq!(inst.version.as_deref(), Some("0.8.0"));
        assert_eq!(inst.channel.as_deref(), Some("beta"));
        assert_eq!(inst.update_checked_secs, Some(120));
        assert!(inst.available_versions.is_empty());
    }

    // ── reachable_addrs — system primary_ipv4 fallback ───────────────────────

    #[test]
    fn reachable_addrs_uses_system_primary_ipv4_when_no_lan_address() {
        let sys = system::system_info_types::TopologyFacts {
            primary_ipv4: Some("10.0.1.9".into()),
            ..Default::default()
        };
        let r = reachable_addrs(
            &AddrFallback {
                label: "host",
                role: "system",
                origin: "",
            },
            &[],
            Some(&sys),
            12000,
        );
        assert_eq!(r, vec!["10.0.1.9:12000"]);
    }

    // ── match_clusters_instances — parity resolver on MeshInstance ─────────────

    fn instance_with_routes(peer_id: &str, hostname: &str, ip: Option<&str>) -> MeshInstance {
        let mut p = peer(peer_id, hostname, "active", false);
        if let Some(ip) = ip {
            p.routes
                .push(labeled(Route::learned("lan_v4", ip, "test", 0)));
        }
        build_instance(&p, false, 0)
    }

    fn cluster(name: &str, node: &str, ip: Option<&str>) -> contract::ClusterEntry {
        contract::ClusterEntry {
            endpoint: "ep".into(),
            name: Some(name.into()),
            quorate: Some(true),
            nodes: vec![contract::ClusterNode {
                name: node.into(),
                ip: ip.map(Into::into),
                online: Some(true),
            }],
        }
    }

    #[test]
    fn match_clusters_instances_ip_first() {
        let instances = vec![instance_with_routes("byip", "ignored", Some("10.0.0.50"))];
        let clusters = vec![cluster("alpha", "node-a", Some("10.0.0.50"))];
        let m = match_clusters_instances(&instances, &clusters);
        assert_eq!(m.get("byip").map(String::as_str), Some("alpha"));
    }

    #[test]
    fn match_clusters_instances_hostname_fallback_via_label() {
        // No address hit, no system facts: fall back to lowercased label.
        let instances = vec![instance_with_routes("byname", "Node-B", None)];
        let clusters = vec![cluster("beta", "node-b", None)];
        let m = match_clusters_instances(&instances, &clusters);
        assert_eq!(m.get("byname").map(String::as_str), Some("beta"));
    }

    #[test]
    fn match_clusters_instances_no_match_is_absent() {
        let instances = vec![instance_with_routes("lonely", "nowhere", Some("10.0.0.1"))];
        let clusters = vec![cluster("gamma", "node-z", Some("10.0.0.99"))];
        let m = match_clusters_instances(&instances, &clusters);
        assert!(m.is_empty());
    }

    #[test]
    fn match_clusters_instances_skips_unnamed_cluster() {
        let instances = vec![instance_with_routes("byip", "h", Some("10.0.0.50"))];
        let clusters = vec![contract::ClusterEntry {
            endpoint: "ep".into(),
            name: None,
            quorate: None,
            nodes: vec![contract::ClusterNode {
                name: "node-a".into(),
                ip: Some("10.0.0.50".into()),
                online: None,
            }],
        }];
        let m = match_clusters_instances(&instances, &clusters);
        assert!(m.is_empty(), "unnamed clusters contribute no membership");
    }

    // ── serde: MeshMember state tag ───────────────────────────────────────────

    #[test]
    fn mesh_member_serializes_state_discriminant() {
        let j = serde_json::to_string(&MeshMember::Joined(Box::new(peer(
            "p", "h", "active", false,
        ))))
        .unwrap();
        assert!(j.contains("\"state\":\"joined\""), "got: {j}");
        let d = serde_json::to_string(&MeshMember::Discovered(MeshDiscoveryRowDto {
            pubkey_fp: "fp".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: None,
            hostname: "h".into(),
            addr: "10.0.0.2".into(),
            port: 1,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        }))
        .unwrap();
        assert!(d.contains("\"state\":\"discovered\""), "got: {d}");
        // `discovery_state` must NOT be renamed to the reserved `state` key.
        assert!(d.contains("\"discovery_state\":\"unclaimed\""), "got: {d}");
    }

    // ── serde: dispatch action enums (snake_case) ────────────────────────────

    #[test]
    fn action_enums_serialize_snake_case() {
        assert_eq!(
            serde_json::to_string(&MeshCreateAction::Join).unwrap(),
            "\"join\""
        );
        assert_eq!(
            serde_json::to_string(&MeshCreateAction::Offer).unwrap(),
            "\"offer\""
        );
        assert_eq!(
            serde_json::to_string(&MeshCreateAction::Accept).unwrap(),
            "\"accept\""
        );
        assert_eq!(
            serde_json::to_string(&MeshDeleteAction::Kick).unwrap(),
            "\"kick\""
        );
        assert_eq!(
            serde_json::to_string(&MeshDeleteAction::Leave).unwrap(),
            "\"leave\""
        );
        assert_eq!(
            serde_json::to_string(&MeshDeleteAction::Forget).unwrap(),
            "\"forget\""
        );
        assert_eq!(
            serde_json::to_string(&MeshUpdateAction::Settings).unwrap(),
            "\"settings\""
        );
        assert_eq!(
            serde_json::to_string(&MeshUpdateAction::CancelOffer).unwrap(),
            "\"cancel_offer\""
        );
    }

    #[test]
    fn action_enums_default_and_roundtrip() {
        assert_eq!(MeshCreateAction::default(), MeshCreateAction::Join);
        assert_eq!(MeshDeleteAction::default(), MeshDeleteAction::Kick);
        assert_eq!(MeshUpdateAction::default(), MeshUpdateAction::Settings);
        let a: MeshUpdateAction = serde_json::from_str("\"cancel_offer\"").unwrap();
        assert_eq!(a, MeshUpdateAction::CancelOffer);
    }

    // ── serde: args defaults + camelCase ─────────────────────────────────────

    #[test]
    fn mesh_list_args_default_and_camel_case() {
        let d = MeshListArgs::default();
        assert!(d.limit.is_none() && d.cursor.is_none() && !d.snapshot && !d.instances);
        let a: MeshListArgs =
            serde_json::from_str(r#"{"limit":10,"cursor":"c1","snapshot":true}"#).unwrap();
        assert_eq!(a.limit, Some(10));
        assert_eq!(a.cursor.as_deref(), Some("c1"));
        assert!(a.snapshot && !a.instances);
    }

    #[test]
    fn mesh_tier_args_deserializes_camel_case_peer_id() {
        let a: MeshTierArgs = serde_json::from_str(
            r#"{"action":"promote","peerId":"019f0000-0000-7000-8000-000000000000"}"#,
        )
        .unwrap();
        assert_eq!(a.action, MeshTierAction::Promote);
        assert_eq!(
            a.id.as_deref(),
            Some("019f0000-0000-7000-8000-000000000000")
        );
    }

    #[test]
    fn mesh_target_args_take_id_and_accept_legacy_peer_id() {
        let id = "019f0000-0000-7000-8000-000000000000";
        for key in ["id", "peerId", "peer_id"] {
            let u: MeshUpdateArgs =
                serde_json::from_value(serde_json::json!({ "action": "unpin", key: id })).unwrap();
            assert_eq!(u.id.as_deref(), Some(id), "update via {key}");
            let d: MeshDeleteArgs =
                serde_json::from_value(serde_json::json!({ "action": "forget", key: id })).unwrap();
            assert_eq!(d.id.as_deref(), Some(id), "delete via {key}");
        }
        let legacy = "f47ac10b-58cc-4372-a567-0e02b2c3d479";
        let d: MeshDeleteArgs =
            serde_json::from_value(serde_json::json!({ "action": "forget", "id": legacy }))
                .unwrap();
        assert_eq!(d.id.as_deref(), Some(legacy));
        let braced = format!("{{{legacy}}}");
        let d: MeshDeleteArgs =
            serde_json::from_value(serde_json::json!({ "action": "forget", "storedId": braced }))
                .unwrap();
        assert_eq!(d.stored_id.as_deref(), Some(braced.as_str()));
        assert!(
            serde_json::from_value::<MeshDeleteArgs>(
                serde_json::json!({ "action": "forget", "id": braced })
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<MeshUpdateArgs>(
                serde_json::json!({ "action": "unpin", "id": legacy })
            )
            .is_err()
        );
    }

    // ── serde: skip_serializing_if on rollup rows ────────────────────────────

    #[test]
    fn mesh_candidate_omits_none_peer_id() {
        let c = MeshCandidate {
            pubkey_fp: "fp".into(),
            id: utils::id::new(),
            peer_id: None,
            hostname: "h".into(),
            addr: "1.2.3.4".into(),
            port: 1,
            can_invite: true,
        };
        let s = serde_json::to_string(&c).unwrap();
        assert!(!s.contains("peerId"), "None peerId must be skipped: {s}");
    }

    #[test]
    fn candidate_and_stale_rows_carry_the_system_id_as_id() {
        let id = "0b8c7f2e-1111-7222-8333-444455556666";
        let c = serde_json::to_value(MeshCandidate {
            pubkey_fp: "fp".into(),
            id: id.into(),
            peer_id: Some(id.into()),
            hostname: "h".into(),
            addr: "10.0.0.5".into(),
            port: 1,
            can_invite: true,
        })
        .unwrap();
        assert_eq!(c["id"], id);
        assert_eq!(c["peer_id"], id);
        let s = serde_json::to_value(MeshStaleRow {
            id: id.into(),
            peer_id: id.into(),
            hostname: "h".into(),
            addr: "10.0.0.5".into(),
            port: 1,
            reason: "orphan".into(),
            last_seen_at: None,
        })
        .unwrap();
        assert_eq!(s["id"], id);
        assert_eq!(s["peer_id"], id);
    }

    #[test]
    fn mesh_stale_row_omits_none_last_seen() {
        let s = serde_json::to_string(&MeshStaleRow {
            id: "p".into(),
            peer_id: "p".into(),
            hostname: "h".into(),
            addr: "1.2.3.4".into(),
            port: 1,
            reason: "orphan".into(),
            last_seen_at: None,
        })
        .unwrap();
        assert!(!s.contains("lastSeenAt"), "got: {s}");
    }

    #[test]
    fn mesh_inbound_offer_omits_none_inviter() {
        let s = serde_json::to_string(&MeshInboundOffer {
            offer_id: "o".into(),
            peer_hostname: "h".into(),
            peer_addr: "1.2.3.4".into(),
            peer_port: 1,
            inviter_id: None,
            inviter_peer_id: None,
            expires_at: 10,
            ttl_secs: 5,
        })
        .unwrap();
        assert!(!s.contains("inviterPeerId"), "got: {s}");
        assert!(!s.contains("inviterId"), "got: {s}");
    }

    // ── serde: transparent newtype wrappers ──────────────────────────────────

    #[test]
    fn discovery_list_output_is_transparent_array() {
        let out = MeshDiscoveryListOutput(vec![MeshDiscoveryRowDto {
            pubkey_fp: "fp".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: None,
            hostname: "h".into(),
            addr: "1.2.3.4".into(),
            port: 1,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        }]);
        let s = serde_json::to_string(&out).unwrap();
        assert!(
            s.starts_with('['),
            "transparent wrapper serializes as array: {s}"
        );
    }

    #[test]
    fn pending_list_output_is_transparent_array() {
        let out = MeshPendingListOutput(Vec::new());
        assert_eq!(serde_json::to_string(&out).unwrap(), "[]");
    }

    // ── serde: untagged result enums pick the inner shape ────────────────────

    #[test]
    fn mesh_create_output_untagged_offer_and_accept() {
        let offer = MeshCreateOutput::Offer(MeshOfferOutput {
            code: "ABC123".into(),
            joiner_hostname: "h".into(),
            joiner_addr: "1.2.3.4".into(),
            joiner_port: 1,
            joiner_pubkey_fp: "fp".into(),
            offer_id: "o".into(),
            expires_at: 99,
        });
        let s = serde_json::to_string(&offer).unwrap();
        assert!(s.contains("\"code\":\"ABC123\""), "got: {s}");
        // Untagged: no variant discriminant leaks onto the wire.
        assert!(
            !s.contains("Offer"),
            "untagged must not emit variant name: {s}"
        );
    }

    #[test]
    fn mesh_delete_output_untagged_leave() {
        let out = MeshDeleteOutput::Leave(MeshLeaveSelfOutput {
            rows_removed: 3,
            peers: vec![MeshLeaveSelfResult {
                peer_id: "p".into(),
                notify_result: "notified".into(),
            }],
        });
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains("\"rowsRemoved\":3"), "got: {s}");
    }

    #[test]
    fn mesh_update_output_untagged_settings() {
        let out = MeshUpdateOutput::Settings(MeshSettingsOutput { secure: true });
        assert_eq!(serde_json::to_string(&out).unwrap(), r#"{"secure":true}"#);
    }

    // ── serde: cert-status defaults + skip ───────────────────────────────────

    #[test]
    fn cert_status_defaults_version_and_secure() {
        let out: MeshCertStatusOutput =
            serde_json::from_str(r#"{"founder":true,"member":false}"#).unwrap();
        assert!(out.membership.founder && !out.membership.member);
        assert_eq!(out.version, "");
        assert!(!out.secure);
        assert!(out.mesh_ca.is_none() && out.bootstrap.is_none());
    }

    #[test]
    fn cert_info_roundtrips() {
        let ci = CertInfo {
            cn: "host".into(),
            fingerprint: "ab:cd".into(),
            issued_at: 1,
            expires_at: 2,
            days_remaining: 30,
        };
        let s = serde_json::to_string(&ci).unwrap();
        let back: CertInfo = serde_json::from_str(&s).unwrap();
        assert_eq!(back.cn, "host");
        assert_eq!(back.days_remaining, 30);
    }

    // ── serde: mesh wire result tolerance ────────────────────────────────────

    #[test]
    fn address_channel_defaults_kind_label() {
        let c: AddressChannel =
            serde_json::from_str(r#"{"kind":"lan_v4","value":"10.0.0.1"}"#).unwrap();
        assert_eq!(c.kind, "lan_v4");
        assert_eq!(c.kind_label, "", "missing label defaults to empty");
    }

    #[test]
    fn dev_sync_result_defaults_optional_fields() {
        let r: MeshDevSyncResult = serde_json::from_str(r#"{"status":"skipped"}"#).unwrap();
        assert_eq!(r.status, "skipped");
        assert!(r.detail.is_none() && r.commits_pulled.is_none());
    }

    #[test]
    fn dev_enable_and_disable_results_default_fields() {
        let e: MeshDevEnableResult = serde_json::from_str(r#"{"status":"enabled"}"#).unwrap();
        assert_eq!(e.status, "enabled");
        assert!(e.repo_path.is_none() && e.cloned.is_none() && e.daemon_parked.is_none());
        let d: MeshDevDisableResult = serde_json::from_str(r#"{"status":"disabled"}"#).unwrap();
        assert_eq!(d.status, "disabled");
        assert!(d.dev_process_stopped.is_none() && d.daemon_reclaimed.is_none());
    }

    #[test]
    fn exec_params_default_optional_fields() {
        let p: MeshExecParams = serde_json::from_str(r#"{"tool":"system.list"}"#).unwrap();
        assert_eq!(p.tool, "system.list");
        assert!(p.caller_role.is_none() && p.caller_token.is_none());
        assert!(p.correlation_id.is_none());
    }

    #[test]
    fn replicate_push_and_roots_results_roundtrip() {
        let pr: ReplicatePushResult = serde_json::from_str(r#"{"merged":7}"#).unwrap();
        assert_eq!(pr.merged, 7);
        let rr: ReplicateRootsResult =
            serde_json::from_str(r#"{"roots":{"users":"deadbeef"}}"#).unwrap();
        assert_eq!(rr.roots.get("users").map(String::as_str), Some("deadbeef"));
    }

    // ── outcome enum semantics used by reset_if_stale wrapper ────────────────

    #[test]
    fn leaf_reconcile_outcome_equality() {
        assert_eq!(
            LeafReconcileOutcome::Migrated,
            LeafReconcileOutcome::Migrated
        );
        assert_ne!(
            LeafReconcileOutcome::AlreadyCurrent,
            LeafReconcileOutcome::NotEnrolled
        );
    }

    // ── pki_dir composition ──────────────────────────────────────────────────

    #[serial_test::serial(env)]
    #[test]
    fn pki_dir_is_the_state_dir_pki_child() {
        let home = system::test_env::fresh_home();
        assert_eq!(pki_dir(), home.join(APP_PKI_DIR));
    }

    // ── build_instance: empty-hostname label fallback ────────────────────────

    #[test]
    fn build_instance_empty_hostname_falls_back_to_peer_id_label() {
        let p = peer("019e7105-0000-7000-8000-0000000000ff", "", "active", false);
        let inst = build_instance(&p, false, 0);
        assert_eq!(inst.label, "019e7105-0000-7000-8000-0000000000ff");
    }

    // ── match_clusters: system.primary_ipv4 fallback (no route hit) ───────────

    #[test]
    fn match_clusters_falls_back_to_system_primary_ipv4() {
        let mut p = peer("bysys", "unmatched-host", "active", false);
        p.system = Some(system::system_info_types::TopologyFacts {
            primary_ipv4: Some("10.0.7.7".into()),
            ..Default::default()
        });
        let members = vec![MeshMember::Joined(Box::new(p))];
        let clusters = vec![contract::ClusterEntry {
            endpoint: "ep".into(),
            name: Some("alpha".into()),
            quorate: Some(true),
            nodes: vec![contract::ClusterNode {
                name: "node-a".into(),
                ip: Some("10.0.7.7".into()),
                online: Some(true),
            }],
        }];
        let m = match_clusters(&members, &clusters);
        assert_eq!(m.get("bysys").map(String::as_str), Some("alpha"));
    }

    // ── match_clusters: unnamed clusters contribute nothing ──────────────────

    #[test]
    fn match_clusters_skips_unnamed_cluster() {
        let mut p = peer("byip", "h", "active", false);
        p.routes
            .push(labeled(Route::learned("lan_v4", "10.0.0.50", "test", 0)));
        let members = vec![MeshMember::Joined(Box::new(p))];
        let clusters = vec![contract::ClusterEntry {
            endpoint: "ep".into(),
            name: None,
            quorate: None,
            nodes: vec![contract::ClusterNode {
                name: "node-a".into(),
                ip: Some("10.0.0.50".into()),
                online: None,
            }],
        }];
        let m = match_clusters(&members, &clusters);
        assert!(m.is_empty(), "unnamed clusters yield no membership");
    }

    // ── match_clusters_instances: system.primary_ipv4 fallback ───────────────

    #[test]
    fn match_clusters_instances_falls_back_to_system_primary_ipv4() {
        let mut p = peer("bysys", "unmatched-host", "active", false);
        p.system = Some(system::system_info_types::TopologyFacts {
            primary_ipv4: Some("10.0.8.8".into()),
            ..Default::default()
        });
        let instances = vec![build_instance(&p, false, 0)];
        let clusters = vec![cluster("beta", "node-b", Some("10.0.8.8"))];
        let m = match_clusters_instances(&instances, &clusters);
        assert_eq!(m.get("bysys").map(String::as_str), Some("beta"));
    }

    // ── reachable_addrs: v6 via system.primary_ipv6 fallback ─────────────────

    #[test]
    fn reachable_addrs_uses_system_primary_ipv6_when_no_lan_address() {
        // No lan_v4/lan_v6 channels and no primary_ipv4 — the only reachable
        // channel is the system-reported primary_ipv6, bracketed per URL rules.
        let sys = system::system_info_types::TopologyFacts {
            primary_ipv6: Some("fd00::9".into()),
            ..Default::default()
        };
        let r = reachable_addrs(
            &AddrFallback {
                label: "host",
                role: "system",
                origin: "",
            },
            &[],
            Some(&sys),
            12000,
        );
        assert_eq!(r, vec!["[fd00::9]:12000"]);
    }

    #[test]
    fn reachable_addrs_v4_and_v6_both_from_system() {
        let sys = system::system_info_types::TopologyFacts {
            primary_ipv4: Some("10.0.1.1".into()),
            primary_ipv6: Some("fd00::1".into()),
            ..Default::default()
        };
        let r = reachable_addrs(
            &AddrFallback {
                label: "host",
                role: "system",
                origin: "",
            },
            &[],
            Some(&sys),
            8080,
        );
        assert_eq!(r, vec!["10.0.1.1:8080", "[fd00::1]:8080"]);
    }

    // ── reachable_addrs: empty fqdn is skipped, falls through to label ────────

    #[test]
    fn reachable_addrs_empty_fqdn_is_skipped_falls_to_label() {
        // fqdn present but empty must NOT produce a ":port" address — the code
        // guards `!fqdn.is_empty()`, so a non-IP label wins next.
        let sys = system::system_info_types::TopologyFacts {
            fqdn: Some(String::new()),
            ..Default::default()
        };
        let r = reachable_addrs(
            &AddrFallback {
                label: "namedhost",
                role: "system",
                origin: "orig",
            },
            &[],
            Some(&sys),
            12000,
        );
        assert_eq!(r, vec!["namedhost:12000"]);
    }

    #[test]
    fn reachable_addrs_empty_label_falls_to_origin() {
        // Non-local role but an empty label: the `!label.is_empty()` guard fails
        // so we fall through to the origin fallback.
        let r = reachable_addrs(
            &AddrFallback {
                label: "",
                role: "system",
                origin: "the-origin",
            },
            &[],
            None,
            12000,
        );
        assert_eq!(r, vec!["the-origin"]);
    }

    // ── match_clusters: system.hostname wins over the peer's own hostname ─────

    #[test]
    fn match_clusters_uses_system_hostname_over_peer_hostname() {
        // No route/IP hit; the system-reported hostname (not the peer row's
        // hostname) is what resolves the cluster node.
        let mut p = peer("byhost", "wrong-hostname", "active", false);
        p.system = Some(system::system_info_types::TopologyFacts {
            hostname: Some("Real-Node".into()),
            ..Default::default()
        });
        let members = vec![MeshMember::Joined(Box::new(p))];
        let clusters = vec![contract::ClusterEntry {
            endpoint: "ep".into(),
            name: Some("alpha".into()),
            quorate: Some(true),
            nodes: vec![contract::ClusterNode {
                name: "real-node".into(),
                ip: None,
                online: Some(true),
            }],
        }];
        let m = match_clusters(&members, &clusters);
        assert_eq!(m.get("byhost").map(String::as_str), Some("alpha"));
    }

    #[test]
    fn match_clusters_instances_uses_system_hostname_over_label() {
        let mut p = peer("byhost", "wrong-hostname", "active", false);
        p.system = Some(system::system_info_types::TopologyFacts {
            hostname: Some("Real-Node".into()),
            ..Default::default()
        });
        let instances = vec![build_instance(&p, false, 0)];
        let clusters = vec![cluster("beta", "real-node", None)];
        let m = match_clusters_instances(&instances, &clusters);
        assert_eq!(m.get("byhost").map(String::as_str), Some("beta"));
    }

    // ── build_instance: reachable_addrs is derived from the lan_v4 route ──────

    #[test]
    fn build_instance_populates_reachable_addrs_from_route() {
        let mut p = peer("p", "h", "active", false);
        p.port = 9000;
        p.routes
            .push(labeled(Route::learned("lan_v4", "10.0.2.2", "mdns", 0)));
        let inst = build_instance(&p, false, 0);
        assert_eq!(inst.reachable_addrs, vec!["10.0.2.2:9000"]);
    }

    // ── serde: HostAddressingSnapshot / AddressChannel round-trip ─────────────

    #[test]
    fn host_addressing_snapshot_roundtrips_channels() {
        let snap = HostAddressingSnapshot {
            display_name: "greg".into(),
            channels: vec![AddressChannel {
                kind: "lan_v4".into(),
                kind_label: "LAN IPv4".into(),
                value: "10.0.0.3".into(),
            }],
        };
        let json = serde_json::to_string(&snap).unwrap();
        let back: HostAddressingSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(back.display_name, "greg");
        assert_eq!(back.channels.len(), 1);
        assert_eq!(back.channels[0].kind, "lan_v4");
        assert_eq!(back.channels[0].value, "10.0.0.3");
    }

    #[test]
    fn address_channel_kind_label_defaults_when_absent() {
        // rc.≤25 peers omit `kind_label`; the `#[serde(default)]` fills "".
        let ch: AddressChannel =
            serde_json::from_str(r#"{"kind":"fqdn","value":"host.lan"}"#).unwrap();
        assert_eq!(ch.kind, "fqdn");
        assert_eq!(ch.value, "host.lan");
        assert_eq!(ch.kind_label, "");
    }

    // ── serde: MeshPeerDto never serializes the legacy top-level addr ──────────

    #[test]
    fn mesh_peer_dto_skips_top_level_addr_on_serialize() {
        let p = peer("p", "h", "active", false);
        let json = serde_json::to_string(&p).unwrap();
        assert!(
            !json.contains("\"addr\""),
            "legacy addr must not serialize: {json}"
        );
    }

    // ── serde: MeshListResult untagged List variant is the thin roster ─────────

    #[test]
    fn mesh_list_result_untagged_list_is_wire_identical_to_output() {
        let out = MeshListOutput {
            members: vec![MeshMember::Joined(Box::new(peer(
                "p", "h", "active", false,
            )))],
            next_cursor: Some("cur".into()),
            total: Some(1),
        };
        let direct = serde_json::to_value(&out).unwrap();
        let wrapped = serde_json::to_value(MeshListResult::List(out)).unwrap();
        assert_eq!(direct, wrapped);
    }
}

#[cfg(test)]
mod handler_dispatch_tests {
    use super::*;
    use contract::ToolCtx;
    use contract::config::{Config, Model};
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A well-formed system id that no test seeds as a peer.
    const GHOST: &str = "019f0000-0000-7000-8000-000000000000";

    fn empty_ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/orca-mesh-handler-test.db"),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }))
    }

    fn tmp_db() -> tempfile::NamedTempFile {
        tempfile::NamedTempFile::new().unwrap()
    }

    /// Extract the error from a `Result` whose `Ok` variant does not implement
    /// `Debug` (the tagged output enums are serde-only), so guard tests can
    /// assert on the message without an `unwrap_err` Debug bound.
    fn expect_err<T>(r: Result<T>) -> anyhow::Error {
        match r {
            Ok(_) => panic!("expected an error, got Ok"),
            Err(e) => e,
        }
    }

    // ── member_sort_key: one tuple per MeshMember variant ─────────────────────

    #[test]
    fn member_sort_key_orders_variants_and_carries_identity() {
        let j = MeshMember::Joined(Box::new(MeshPeerDto {
            peer_id: "peer-j".into(),
            hostname: "hj".into(),
            addr: "10.0.0.1".into(),
            port: 7777,
            last_seen_at: 0,
            trust_wire: None,
            status: "active".into(),
            routes: Routes::new(),
            local: false,
            reachable: None,
            latency_ms: None,
            probe_error: None,
            version: None,
            target: None,
            frontend: None,
            mode: None,
            channel: None,
            pinned_to: None,
            update_latest: None,
            update_available: None,
            update_checked_secs: None,
            asleep: false,
            system: None,
            pubkey_fp: None,
            plugin_tools: Vec::new(),
        }));
        assert_eq!(member_sort_key(&j), (0, "peer-j".to_owned()));

        let h = MeshMember::Handshaking(MeshPendingOfferDto {
            offer_id: "off-h".into(),
            direction: "in".into(),
            peer_pubkey_fp: "fp".into(),
            peer_hostname: "hh".into(),
            peer_addr: "10.0.0.2".into(),
            peer_port: 7777,
            inviter_peer_id: None,
            mesh_id: None,
            expires_at: 0,
            ttl_secs: 0,
            created_at: 0,
        });
        assert_eq!(member_sort_key(&h), (1, "off-h".to_owned()));
    }

    #[test]
    fn member_sort_key_discovered_prefers_peer_id_then_falls_back_to_fp() {
        let with_id = MeshMember::Discovered(MeshDiscoveryRowDto {
            pubkey_fp: "fp-x".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: Some("disc-id".into()),
            hostname: "hd".into(),
            addr: "10.0.0.3".into(),
            port: 7777,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        });
        assert_eq!(member_sort_key(&with_id), (2, "disc-id".to_owned()));

        let no_id = MeshMember::Discovered(MeshDiscoveryRowDto {
            pubkey_fp: "fp-y".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: None,
            hostname: "hd".into(),
            addr: "10.0.0.4".into(),
            port: 7777,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        });
        // No peer_id → the pubkey_fp is used as the stable sort discriminator.
        assert_eq!(member_sort_key(&no_id), (2, "fp-y".to_owned()));
    }

    #[test]
    fn a_discovered_row_with_no_id_is_left_out_of_the_candidates() {
        let row = |candidate_id: Option<utils::id::Id>| MeshDiscoveryRowDto {
            pubkey_fp: "fp-z".into(),
            candidate_id,
            peer_id: None,
            hostname: "hz".into(),
            addr: "10.0.0.5".into(),
            port: 7777,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        };
        let mut parts = SnapshotParts {
            members: Vec::new(),
            candidates: Vec::new(),
            stale: Vec::new(),
            inbound_offers: Vec::new(),
        };
        let active = std::collections::HashSet::new();
        classify_discovered(&row(None), &active, "", &mut parts);
        assert!(parts.candidates.is_empty(), "no blank id reaches the wire");
        let minted = utils::id::Id::mint();
        classify_discovered(&row(Some(minted.clone())), &active, "", &mut parts);
        assert_eq!(parts.candidates[0].id, minted.as_str());
    }

    // ── mesh_create: per-action required-argument guards (pre-I/O) ─────────────

    #[tokio::test]
    async fn mesh_create_join_requires_addr_or_id() {
        let ctx = empty_ctx();
        let err = expect_err(
            mesh_create(
                MeshCreateArgs {
                    action: MeshCreateAction::Join,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert_eq!(
            format!("{err:#}"),
            "system.join action=join requires `addr` or `id`"
        );
    }

    #[tokio::test]
    async fn mesh_create_offer_requires_addr_or_id() {
        let ctx = empty_ctx();
        let err = expect_err(
            mesh_create(
                MeshCreateArgs {
                    action: MeshCreateAction::Offer,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert_eq!(
            format!("{err:#}"),
            "system.join action=offer requires `addr` or `id`"
        );
    }

    #[tokio::test]
    async fn mesh_create_accept_requires_code() {
        let ctx = empty_ctx();
        let err = expect_err(
            mesh_create(
                MeshCreateArgs {
                    action: MeshCreateAction::Accept,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert!(
            format!("{err:#}").contains("action=accept requires `code`"),
            "got: {err:#}"
        );
    }

    // ── mesh_update: required-argument guards (pre-I/O) ────────────────────────

    #[tokio::test]
    async fn mesh_update_recover_requires_peer_id() {
        let ctx = empty_ctx();
        let err = expect_err(
            mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::Recover,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert!(
            format!("{err:#}").contains("action=recover requires `id`"),
            "got: {err:#}"
        );
    }

    #[tokio::test]
    async fn mesh_update_cancel_offer_requires_addr() {
        let ctx = empty_ctx();
        let err = expect_err(
            mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::CancelOffer,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert!(
            format!("{err:#}").contains("action=cancel_offer requires `addr`"),
            "got: {err:#}"
        );
    }

    // ── mesh_update: DB-backed arms ────────────────────────────────────────────

    #[test]
    fn two_tier_promotion_needs_a_mesh_ca_signed_grant() {
        const OWN: &str = "019e7105-0000-7000-8000-0000000abc0b";
        const TARGET: &str = "019e7105-0000-7000-8000-0000000abc0a";
        const RELAY: &str = "019e7105-0000-7000-8000-0000000abc09";
        let now = 1_000_000;
        let mesh = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(mesh.path(), "founder").unwrap();
        let rogue = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(rogue.path(), "rogue").unwrap();
        let insecure = tempfile::tempdir().unwrap();
        let verify = |own: &str, relay: &str, g: &PromotionGrant, at: i64| {
            exec::verify_promotion_grant(mesh.path(), own, Some(relay), Some(g), at).is_ok()
        };

        assert!(exec::issue_promotion_grant(insecure.path(), true, OWN, TARGET, now).is_err());
        assert!(
            exec::issue_promotion_grant(mesh.path(), false, OWN, TARGET, now).is_err(),
            "an insecure CA-key holder cannot issue a grant"
        );
        assert!(
            exec::issue_promotion_grant(mesh.path(), true, OWN, OWN, now).is_err(),
            "a member cannot promote itself"
        );
        assert!(
            exec::verify_promotion_grant(mesh.path(), TARGET, Some(RELAY), None, now).is_err(),
            "a locally trusted relaying peer without a grant cannot promote"
        );
        let grant = exec::issue_promotion_grant(mesh.path(), true, OWN, TARGET, now).unwrap();
        let forged = exec::issue_promotion_grant(rogue.path(), true, OWN, TARGET, now).unwrap();
        let no_ca = tempfile::tempdir().unwrap();
        let issue_errs = [
            exec::issue_promotion_grant(insecure.path(), true, OWN, TARGET, now),
            exec::issue_promotion_grant(mesh.path(), false, OWN, TARGET, now),
            exec::issue_promotion_grant(mesh.path(), true, OWN, OWN, now),
        ]
        .map(|r| r.unwrap_err());
        let verify_errs = [
            exec::verify_promotion_grant(mesh.path(), TARGET, None, Some(&grant), now),
            exec::verify_promotion_grant(mesh.path(), TARGET, Some(TARGET), Some(&grant), now),
            exec::verify_promotion_grant(mesh.path(), TARGET, Some(RELAY), None, now),
            exec::verify_promotion_grant(
                mesh.path(),
                TARGET,
                Some(RELAY),
                Some(&grant),
                grant.expires_at,
            ),
            exec::verify_promotion_grant(no_ca.path(), TARGET, Some(RELAY), Some(&grant), now),
            exec::verify_promotion_grant(mesh.path(), TARGET, Some(RELAY), Some(&forged), now),
        ]
        .map(|r| r.unwrap_err());
        for err in issue_errs.into_iter().chain(verify_errs) {
            let oe = err
                .downcast_ref::<contract::OrcaError>()
                .expect("typed refusal");
            assert_eq!(oe.kind, contract::ErrorKind::Forbidden);
            let text = format!("{err:#}");
            assert!(!text.contains("grant") && !text.contains("admin"), "{text}");
        }
        let grant = exec::issue_promotion_grant(mesh.path(), true, OWN, TARGET, now).unwrap();
        assert!(verify(TARGET, RELAY, &grant, now));
        assert!(
            !verify(RELAY, TARGET, &grant, now),
            "a grant names exactly one member"
        );
        assert!(
            !verify(TARGET, RELAY, &grant, grant.expires_at),
            "expired grant"
        );
        assert!(
            !verify(TARGET, TARGET, &grant, now),
            "self-relayed promotion"
        );
        let mut tampered = grant;
        tampered.nonce = "other".into();
        assert!(!verify(TARGET, RELAY, &tampered, now), "nonce is signed");
        let forged = exec::issue_promotion_grant(rogue.path(), true, OWN, TARGET, now).unwrap();
        assert!(
            !verify(TARGET, RELAY, &forged, now),
            "a grant from another CA is refused"
        );
    }

    #[test]
    fn two_tier_promotion_grants_are_single_use_and_die_on_demotion() {
        let dir = tempfile::tempdir().unwrap();
        let conn = ::db::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        let (n1, n2) = (utils::id::new(), utils::id::new());
        let consume = |nonce: &str, issued: i64, now: i64| {
            db::mesh::consume_promotion_grant(
                &conn,
                db::mesh::NewPromotionGrant {
                    issuer: "relay",
                    nonce,
                    issued_at: issued,
                    expires_at: issued + 600,
                },
                now,
            )
        };
        consume(&n1, 100, 200).unwrap();
        assert!(db::mesh::get_secure(&conn).unwrap());
        assert!(
            consume(&n1, 100, 300).is_err(),
            "a replayed grant is refused"
        );
        db::mesh::set_secure(&conn, false).unwrap();
        let demoted_at: i64 = conn
            .query_row(
                "SELECT demoted_at FROM mesh_demotion WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            consume(&n2, demoted_at, demoted_at + 1).is_err(),
            "a grant issued at or before the last demotion is refused"
        );
        assert!(
            consume(&utils::id::new(), demoted_at + 1, demoted_at + 599).is_err(),
            "a grant consumed within one grant lifetime of the demotion is refused"
        );
        assert!(!db::mesh::get_secure(&conn).unwrap());
        consume(&utils::id::new(), demoted_at + 600, demoted_at + 600).unwrap();
        assert!(db::mesh::get_secure(&conn).unwrap());
    }

    #[tokio::test]
    async fn two_tier_demotion_removes_the_mesh_ca_key() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pki = tempfile::tempdir().unwrap();
            utils::pki::init_mesh_ca(pki.path(), "founder").unwrap();
            assert!(utils::pki::has_mesh_ca_key(pki.path()));
            db::pool::with_pooled_or_open(|c| db::mesh::set_secure(c, true)).unwrap();
            assert!(
                exec::set_secure_at(pki.path(), false, || async { false })
                    .await
                    .is_err(),
                "the last secure CA holder cannot be demoted"
            );
            assert!(utils::pki::has_mesh_ca_key(pki.path()));
            assert!(exec::get_secure().unwrap());
            let calls = std::cell::Cell::new(0);
            let vanishing = || {
                calls.set(calls.get() + 1);
                std::future::ready(calls.get() == 1)
            };
            assert!(
                exec::set_secure_at(pki.path(), false, vanishing)
                    .await
                    .is_err(),
                "a holder that vanishes mid-demotion rolls the tier back"
            );
            assert!(exec::get_secure().unwrap());
            assert!(utils::pki::has_mesh_ca_key(pki.path()));
            exec::set_secure_at(pki.path(), false, || async { true })
                .await
                .unwrap();
            assert!(!exec::get_secure().unwrap());
            assert!(!utils::pki::has_mesh_ca_key(pki.path()));
            assert!(utils::pki::mesh_ca_cert_path(pki.path()).exists());
        })
        .await;
    }

    #[test]
    fn two_tier_startup_purges_an_insecure_members_ca_key() {
        let dir = tempfile::tempdir().unwrap();
        let conn = ::db::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        let pki = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(pki.path(), "founder").unwrap();
        db::mesh::set_secure(&conn, true).unwrap();
        assert!(!purge_ca_keys_if_insecure(pki.path(), &conn, true).unwrap());
        db::mesh::set_secure(&conn, false).unwrap();
        assert!(!purge_ca_keys_if_insecure(pki.path(), &conn, false).unwrap());
        assert!(
            utils::pki::has_mesh_ca_key(pki.path()),
            "kept until a peer proves it holds the CA"
        );
        assert!(purge_ca_keys_if_insecure(pki.path(), &conn, true).unwrap());
        assert!(!utils::pki::has_mesh_ca_key(pki.path()));
    }

    #[tokio::test]
    async fn two_tier_promote_refuses_a_relaying_peer_promoting_itself() {
        const TARGET: &str = "019e7105-0000-7000-8000-0000000abc10";
        let mut ctx = empty_ctx();
        ctx.register_service(RelayingPeer(TARGET.into()));
        let Err(err) = mesh_tier_update(
            serde_json::from_value(serde_json::json!({ "action": "promote", "id": TARGET }))
                .unwrap(),
            &ctx,
        )
        .await
        else {
            panic!("a self-relayed promotion must be refused");
        };
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .expect("typed refusal");
        assert_eq!(oe.kind, contract::ErrorKind::Forbidden);
        let text = format!("{err:#}");
        assert!(
            !text.contains("promotion") && !text.contains("relay"),
            "{text}"
        );
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn mesh_update_settings_reads_then_writes_secure() {
        let _home = system::test_env::fresh_home();
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // secure = None → read current (default false) without mutating.
            let out = mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::Settings,
                    secure: None,
                    ..Default::default()
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshUpdateOutput::Settings(s) = out else {
                panic!("expected Settings variant");
            };
            assert!(!s.secure);
            db::mesh::set_secure(&db::open_default().unwrap(), true).unwrap();
            let Err(err) = mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::Settings,
                    secure: Some(false),
                    ..Default::default()
                },
                &ctx,
            )
            .await
            else {
                panic!("settings must not demote");
            };
            assert!(
                err.to_string().contains("tier update --action demote"),
                "{err}"
            );
            assert!(db::mesh::get_secure(&db::open_default().unwrap()).unwrap());
            let out = mesh_tier_update(
                MeshTierArgs {
                    action: MeshTierAction::Demote,
                    ..Default::default()
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshTierOutput::Settings(s) = out;
            assert!(!s.secure);
            assert!(!db::mesh::get_secure(&db::open_default().unwrap()).unwrap());
        })
        .await;
    }

    #[tokio::test]
    async fn mesh_update_recover_clears_departed_flag() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pid = utils::id::new();
            let conn = db::open_default().unwrap();
            db::mesh::upsert_peer(
                &conn,
                db::mesh::PeerEndpoint {
                    peer_id: &pid,
                    hostname: "host-r",
                    addr: "10.0.0.1",
                    port: 12002,
                },
                Some("fp"),
                "ca",
            )
            .unwrap();
            db::mesh::mark_peer_departed(&conn, &pid).unwrap();
            drop(conn);
            let out = mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::Recover,
                    id: Some(pid.parse().unwrap()),
                    ..Default::default()
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshUpdateOutput::Recover(r) = out else {
                panic!("expected Recover variant");
            };
            assert_eq!(r.peer_id, pid);
            assert!(r.cleared);
        })
        .await;
    }

    #[tokio::test]
    async fn mesh_update_unpin_clears_identity_pin() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pid = utils::id::new();
            let conn = db::open_default().unwrap();
            db::mesh::upsert_peer(
                &conn,
                db::mesh::PeerEndpoint {
                    peer_id: &pid,
                    hostname: "host-u",
                    addr: "10.0.0.1",
                    port: 12002,
                },
                Some("fp"),
                "ca",
            )
            .unwrap();
            db::mesh::pin_peer_identity(&conn, &pid).unwrap();
            drop(conn);
            let out = mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::Unpin,
                    id: Some(pid.parse().unwrap()),
                    ..Default::default()
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshUpdateOutput::Unpin(u) = out else {
                panic!("expected Unpin variant");
            };
            assert!(u.cleared);
            let conn = db::open_default().unwrap();
            assert!(!db::mesh::is_peer_identity_pinned(&conn, &pid).unwrap());
        })
        .await;
    }

    #[tokio::test]
    async fn mesh_update_cancel_offer_removes_outbound_rows() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            db::mesh::insert_pending_offer(
                &conn,
                db::mesh::NewPendingOffer {
                    offer_id: "off-1",
                    direction: "out",
                    peer_pubkey_fp: "fp",
                    peer_hostname: "host",
                    peer_addr: "10.0.9.9",
                    peer_port: 12002,
                    code_hash: "h",
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: None,
                    mesh_id: None,
                    ttl_secs: 3600,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
            drop(conn);
            let out = mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::CancelOffer,
                    addr: Some("10.0.9.9".into()),
                    ..Default::default()
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshUpdateOutput::CancelOffer(c) = out else {
                panic!("expected CancelOffer variant");
            };
            assert_eq!(c.addr, "10.0.9.9");
            assert_eq!(c.rows_removed, 1);
        })
        .await;
    }

    // ── mesh_delete: guards + DB-backed arms ───────────────────────────────────

    #[tokio::test]
    async fn mesh_delete_kick_requires_peer_id() {
        let ctx = empty_ctx();
        let err = expect_err(
            mesh_delete(
                MeshDeleteArgs {
                    action: MeshDeleteAction::Kick,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert!(
            format!("{err:#}").contains("action=kick requires `id`"),
            "got: {err:#}"
        );
    }

    #[tokio::test]
    async fn mesh_delete_forget_requires_peer_id() {
        let ctx = empty_ctx();
        let err = expect_err(
            mesh_delete(
                MeshDeleteArgs {
                    action: MeshDeleteAction::Forget,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert!(
            format!("{err:#}").contains("action=forget requires `id`"),
            "got: {err:#}"
        );
    }

    #[tokio::test]
    async fn mesh_delete_forget_unknown_peer_removes_zero_rows() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let out = mesh_delete(
                MeshDeleteArgs {
                    action: MeshDeleteAction::Forget,
                    id: Some(GHOST.parse().unwrap()),
                    stored_id: None,
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshDeleteOutput::Forget(f) = out else {
                panic!("expected Forget variant");
            };
            assert_eq!(f.peer_id, GHOST);
            assert_eq!(f.rows_removed, 0);
            assert!(f.notified.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn mesh_delete_forget_removes_a_malformed_row_by_its_stored_spelling() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        let braced = format!("{{{GHOST}}}");
        db::with_db_path(tmp.path().to_path_buf(), async move {
            ::db::pool::with_pooled_or_open(|conn| {
                conn.execute(
                    "INSERT INTO mesh_peers (peer_id, peer_hostname, ca_cert_pem, first_seen_at, last_seen_at)
                     VALUES (?1, 'braced', '', 0, 0)",
                    [&braced],
                )?;
                Ok(())
            })
            .unwrap();
            let out = mesh_delete(
                MeshDeleteArgs {
                    action: MeshDeleteAction::Forget,
                    id: None,
                    stored_id: Some(braced.parse().unwrap()),
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshDeleteOutput::Forget(f) = out else {
                panic!("expected Forget variant");
            };
            assert_eq!(f.peer_id, braced);
            assert_eq!(f.rows_removed, 1);
        })
        .await;
    }

    #[tokio::test]
    async fn mesh_delete_leave_on_empty_db_removes_nothing() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let out = mesh_delete(
                MeshDeleteArgs {
                    action: MeshDeleteAction::Leave,
                    ..Default::default()
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshDeleteOutput::Leave(l) = out else {
                panic!("expected Leave variant");
            };
            assert_eq!(l.rows_removed, 0);
            assert!(l.peers.is_empty());
        })
        .await;
    }

    // ── reset_if_stale_mesh_identity: outcome → bool mapping ──────────────────

    #[tokio::test]
    async fn reset_if_stale_returns_false_for_unenrolled_host() {
        // A pki dir with neither leaf nor CA is a pre-mesh host: the reconcile
        // returns NotEnrolled, and the wrapper reports "nothing changed".
        let app = tempfile::tempdir().unwrap();
        system::host_identity::init(app.path()).unwrap();
        let pki = tempfile::tempdir().unwrap();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let changed = reset_if_stale_mesh_identity(pki.path()).unwrap();
            assert!(!changed, "unenrolled host must report no on-disk change");
        })
        .await;
    }

    #[tokio::test]
    async fn reset_if_stale_reports_change_when_leaf_migrated() {
        // A CA-holding host whose leaf carries a CN that cannot match this
        // machine's real machine_id() is drifted → migrated in place, so the
        // wrapper reports `true` (on-disk state changed).
        let app = tempfile::tempdir().unwrap();
        system::host_identity::init(app.path()).unwrap();
        let pki = tempfile::tempdir().unwrap();
        // Some CN guaranteed != machine_id() (a 32-hex string), forcing drift.
        utils::pki::init_mesh_ca(pki.path(), "not-the-real-machine-id").unwrap();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let changed = reset_if_stale_mesh_identity(pki.path()).unwrap();
            assert!(changed, "a drifted leaf that migrates must report a change");
            // The leaf was re-issued under the real machine_id().
            let pem =
                std::fs::read_to_string(utils::pki::mesh_client_cert_path(pki.path())).unwrap();
            let cn = utils::pki::cert_summary(&pem).unwrap().cn;
            assert_eq!(cn, system::host_identity::machine_id().to_owned());
        })
        .await;
    }

    // ── mesh_update: Trust DB-backed arm (non-push) ────────────────────────────

    // ── mesh_update: Sync arm requires a registered replication transport ───────

    #[tokio::test]
    async fn mesh_update_sync_without_transport_bails() {
        let ctx = empty_ctx();
        // No daemon has registered a replication transport in this unit-test
        // process, so the Sync arm surfaces the "pair this host first" error.
        let err = expect_err(
            mesh_update(
                MeshUpdateArgs {
                    action: MeshUpdateAction::Sync,
                    ..Default::default()
                },
                &ctx,
            )
            .await,
        );
        assert!(
            format!("{err:#}").contains("no replication transport registered"),
            "got: {err:#}"
        );
    }

    // ── mesh_delete: Kick DB-backed arm ────────────────────────────────────────

    #[tokio::test]
    async fn mesh_delete_kick_removes_seeded_peer_rows() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pid = utils::id::new();
            let conn = db::open_default().unwrap();
            db::mesh::upsert_peer(
                &conn,
                db::mesh::PeerEndpoint {
                    peer_id: &pid,
                    hostname: "host-k",
                    addr: "127.0.0.1",
                    port: 1,
                },
                Some("fp"),
                "ca",
            )
            .unwrap();
            assert_eq!(db::mesh::list_peers(&conn).unwrap().len(), 1);
            drop(conn);
            let out = mesh_delete(
                MeshDeleteArgs {
                    action: MeshDeleteAction::Kick,
                    id: Some(pid.parse().unwrap()),
                    stored_id: None,
                },
                &ctx,
            )
            .await
            .unwrap();
            let MeshDeleteOutput::Kick(l) = out else {
                panic!("expected Kick variant");
            };
            assert_eq!(l.peer_id, pid);
            assert_eq!(l.rows_removed, 1, "kick drops the mesh_peers row");
            // The peer row is actually gone from the DB after the kick.
            let conn = db::open_default().unwrap();
            assert!(db::mesh::list_peers(&conn).unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn mesh_delete_kick_unknown_peer_errors() {
        let tmp = tmp_db();
        let ctx = empty_ctx();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let err = expect_err(
                mesh_delete(
                    MeshDeleteArgs {
                        action: MeshDeleteAction::Kick,
                        id: Some(GHOST.parse().unwrap()),
                        stored_id: None,
                    },
                    &ctx,
                )
                .await,
            );
            assert!(
                format!("{err:#}").contains(&format!("no such peer: {GHOST}")),
                "got: {err:#}"
            );
        })
        .await;
    }

    // ── exec_peer: peer-identity resolution failure (pre-network) ──────────────

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn exec_peer_unknown_peer_id_errors_before_dial() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let err = expect_err(exec_peer("ghost", "system.list", serde_json::json!({})).await);
            assert!(
                format!("{err:#}").contains("no such peer: ghost"),
                "got: {err:#}"
            );
        })
        .await;
    }

    use crate::fresh_home::with_fresh_home;

    #[serial_test::serial(env)]
    #[test]
    fn exec_without_mesh_client_bundle_errors_on_load() {
        with_fresh_home(|rt| {
            let err =
                expect_err(rt.block_on(exec("10.0.255.1", "system.list", serde_json::json!({}))));
            // connect_mesh_tls loads the mesh client bundle first, so an
            // un-initialised host fails there — never reaching a socket.
            assert!(
                format!("{err:#}").contains("load mesh client bundle"),
                "got: {err:#}"
            );
        });
    }

    #[serial_test::serial(env)]
    #[test]
    fn ping_without_mesh_client_bundle_errors_on_load() {
        with_fresh_home(|rt| {
            let err = expect_err(rt.block_on(ping("10.0.255.1")));
            assert!(
                format!("{err:#}").contains("load mesh client bundle"),
                "got: {err:#}"
            );
        });
    }

    // NOTE: `collect_mesh_instances` / `collect_mesh_snapshot` are intentionally
    // NOT exercised here. Their shared `assemble_members` → `list_enriched`
    // path performs a live self-probe over the loopback runtime socket (and
    // remote-peer enrichment), so on an ephemeral DB it blocks on real network
    // timeouts and its member set depends on the ambient daemon rather than the
    // seeded rows. That is the "async network / live daemon" class the task
    // scopes out; covering it would require injecting a probe seam into
    // production code. The pure classification/projection helpers they call
    // (`classify_snapshot`, `match_clusters`, `build_instance`) are already
    // covered directly in `mesh_snapshot_tests` / `added_coverage`.
}

#[cfg(test)]
mod rc14_roster_compat_tests {
    use super::*;

    #[expect(
        dead_code,
        clippy::struct_excessive_bools,
        reason = "frozen rc.14 decode shapes mirror that wire, keeping unread fields so decoding fails where rc.14 would"
    )]
    mod rc14 {
        use serde::Deserialize;

        #[derive::camel_aliases]
        #[derive(Deserialize)]
        pub(super) struct MeshPeerDto {
            pub peer_id: String,
            pub hostname: String,
            #[serde(default)]
            pub addr: String,
            pub port: u16,
            pub last_seen_at: i64,
            pub local_secure: bool,
            pub peer_secure: bool,
            pub status: String,
            #[serde(default)]
            pub routes: crate::Routes,
            #[serde(default)]
            pub local: bool,
            #[serde(default)]
            pub reachable: Option<bool>,
            #[serde(default)]
            pub latency_ms: Option<u32>,
            #[serde(default)]
            pub probe_error: Option<String>,
            #[serde(default)]
            pub version: Option<String>,
            #[serde(default)]
            pub target: Option<String>,
            #[serde(default)]
            pub frontend: Option<String>,
            #[serde(default)]
            pub mode: Option<String>,
            #[serde(default)]
            pub channel: Option<String>,
            #[serde(default)]
            pub pinned_to: Option<String>,
            #[serde(default)]
            pub update_latest: Option<String>,
            #[serde(default)]
            pub update_available: Option<bool>,
            #[serde(default)]
            pub update_checked_secs: Option<u64>,
            #[serde(default)]
            pub system: Option<system::system_info_types::TopologyFacts>,
            #[serde(default)]
            pub pubkey_fp: Option<String>,
        }

        #[derive(Deserialize)]
        #[serde(tag = "state", rename_all = "lowercase")]
        pub(super) enum MeshMember {
            Joined(Box<MeshPeerDto>),
            Handshaking(MeshPendingOfferDto),
            Discovered(MeshDiscoveryRowDto),
        }

        #[derive::camel_aliases]
        #[derive(Deserialize)]
        pub(super) struct MeshListOutput {
            pub members: Vec<MeshMember>,
            pub next_cursor: Option<String>,
            pub total: Option<u64>,
        }

        #[derive::camel_aliases]
        #[derive(Deserialize)]
        pub(super) struct MeshDiscoveryRowDto {
            pub pubkey_fp: String,
            pub peer_id: Option<String>,
            pub hostname: String,
            pub addr: String,
            pub port: u16,
            pub discovery_state: String,
            pub can_invite: bool,
            pub first_seen_at: i64,
            pub last_seen_at: i64,
        }

        #[derive::camel_aliases]
        #[derive(Deserialize)]
        pub(super) struct MeshPendingOfferDto {
            pub offer_id: String,
            pub direction: String,
            pub peer_pubkey_fp: String,
            pub peer_hostname: String,
            pub peer_addr: String,
            pub peer_port: u16,
            pub inviter_peer_id: Option<String>,
            pub mesh_id: Option<String>,
            pub expires_at: i64,
            pub ttl_secs: i64,
            pub created_at: i64,
        }
    }

    const JOINED: &str = "019f9f7b-1176-7e40-9e30-4987d8d12dcb";
    const DISCOVERED: &str = "019f9f7b-2222-7e40-9e30-4987d8d12dcb";

    fn roster() -> MeshListOutput {
        roster_with(true)
    }

    fn roster_with(legacy: bool) -> MeshListOutput {
        let joined: MeshPeerDto = serde_json::from_value(serde_json::json!({
            "id": JOINED,
            "hostname": "harlo",
            "port": 7777,
            "last_seen_at": 1,
            "local_secure": true,
            "peer_secure": true,
            "status": "active",
        }))
        .unwrap();
        let joined = with_trust_wire(vec![joined], legacy).remove(0);
        let discovered = |id: Option<&str>| MeshDiscoveryRowDto {
            pubkey_fp: "fp".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: id.map(str::to_owned),
            hostname: "corvo".into(),
            addr: "10.0.0.15".into(),
            port: 7777,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 1,
            last_seen_at: 2,
        };
        MeshListOutput {
            members: vec![
                MeshMember::Joined(Box::new(joined)),
                MeshMember::Discovered(discovered(Some(DISCOVERED))),
                MeshMember::Discovered(discovered(None)),
            ],
            next_cursor: None,
            total: Some(3),
        }
    }

    #[test]
    fn the_legacy_trust_keys_are_emitted_only_while_unbound_peers_are_allowed() {
        let joined =
            |legacy: bool| serde_json::to_value(roster_with(legacy)).unwrap()["members"][0].clone();
        assert_eq!(joined(true)["local_secure"], true);
        assert_eq!(joined(true)["peer_secure"], true);
        assert!(joined(false).get("local_secure").is_none());
        assert!(joined(false).get("peer_secure").is_none());
    }

    #[test]
    fn rc14_decodes_the_current_roster() {
        let wire = serde_json::to_value(roster()).unwrap();
        let old: rc14::MeshListOutput = serde_json::from_value(wire).unwrap();
        let ids: Vec<Option<String>> = old
            .members
            .into_iter()
            .map(|m| match m {
                rc14::MeshMember::Joined(p) => Some(p.peer_id),
                rc14::MeshMember::Discovered(d) => d.peer_id,
                rc14::MeshMember::Handshaking(_) => panic!("roster carries no handshaking rows"),
            })
            .collect();
        assert_eq!(
            ids,
            vec![Some(JOINED.to_owned()), Some(DISCOVERED.to_owned()), None]
        );
    }

    #[test]
    fn roster_rows_carry_the_id_under_both_keys() {
        let wire = serde_json::to_value(roster()).unwrap();
        let members = wire["members"].as_array().unwrap();
        assert_eq!(members[0]["state"], "joined");
        assert_eq!(members[0]["id"], JOINED);
        assert_eq!(members[0]["peer_id"], JOINED);
        assert_eq!(members[1]["state"], "discovered");
        assert_eq!(members[1]["id"], DISCOVERED);
        assert_eq!(members[1]["peer_id"], DISCOVERED);
        assert!(members[2].get("id").is_none());
        assert!(members[2].get("peer_id").is_none());
    }

    #[test]
    fn current_roster_round_trips() {
        let wire = serde_json::to_value(roster()).unwrap();
        let back: MeshListOutput = serde_json::from_value(wire).unwrap();
        let MeshMember::Joined(p) = &back.members[0] else {
            panic!("expected joined");
        };
        assert_eq!(p.peer_id, JOINED);
        let MeshMember::Discovered(d) = &back.members[1] else {
            panic!("expected discovered");
        };
        assert_eq!(d.peer_id.as_deref(), Some(DISCOVERED));
    }

    #[expect(
        clippy::disallowed_types,
        reason = "a raw rc.14 wire row is the thing under test"
    )]
    fn rc14_discovered(key: &str) -> serde_json::Value {
        serde_json::json!({
            "members": [{
                "state": "discovered",
                key: DISCOVERED,
                "pubkey_fp": "fp",
                "hostname": "corvo",
                "addr": "10.0.0.15",
                "port": 7777,
                "discovery_state": "unclaimed",
                "can_invite": true,
                "first_seen_at": 1,
                "last_seen_at": 2,
            }],
        })
    }

    #[test]
    fn rc14_discovered_rows_with_peer_id_or_peer_id_camel_decode() {
        for key in ["peer_id", "peerId"] {
            let list: MeshListOutput = serde_json::from_value(rc14_discovered(key)).unwrap();
            let MeshMember::Discovered(d) = &list.members[0] else {
                panic!("expected discovered");
            };
            assert_eq!(d.peer_id.as_deref(), Some(DISCOVERED), "{key}");
        }
    }

    #[test]
    fn a_row_whose_id_and_peer_id_differ_is_refused() {
        for key in ["peer_id", "peerId"] {
            let mut wire = rc14_discovered(key);
            wire["members"][0]["id"] = serde_json::json!(JOINED);
            let err = serde_json::from_value::<MeshListOutput>(wire)
                .expect_err("conflicting ids must not decode");
            assert!(err.to_string().contains("name different systems"), "{err}");

            let mut wire = rc14_discovered(key);
            wire["members"][0]["id"] = serde_json::json!(DISCOVERED);
            serde_json::from_value::<MeshListOutput>(wire).unwrap();
        }
    }

    #[test]
    fn rc14_roster_with_only_peer_id_decodes() {
        let wire = serde_json::json!({
            "members": [{
                "state": "joined",
                "peer_id": JOINED,
                "hostname": "harlo",
                "port": 7777,
                "last_seen_at": 1,
                "local_secure": true,
                "peer_secure": true,
                "status": "active",
            }],
        });
        let list: MeshListOutput = serde_json::from_value(wire).unwrap();
        let MeshMember::Joined(p) = &list.members[0] else {
            panic!("expected joined");
        };
        assert_eq!(p.peer_id, JOINED);
    }
}

pub mod power;
pub mod power_inspect_tools;
