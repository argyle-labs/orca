use std::collections::BTreeMap;

use contract::{ErrorKind, OrcaError, ToolCtx};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const ISSUES: &str = "https://gitea.scottkey.me/argyle-labs/orca/issues/";

pub(crate) async fn fetch<A: Serialize + Sync, O: DeserializeOwned>(
    verb: &str,
    args: &A,
    ctx: &ToolCtx,
) -> anyhow::Result<O> {
    let answer = dispatch::dispatch(verb, serde_json::to_value(args)?, ctx).await?;
    serde_json::from_value(answer).map_err(|e| {
        OrcaError::internal(format!(
            "{verb} answered a shape the view does not read: {e}"
        ))
        .into()
    })
}

#[must_use]
pub(crate) fn is_admin(ctx: &ToolCtx) -> bool {
    may(ctx, "admin")
}

#[must_use]
pub(crate) fn may(ctx: &ToolCtx, role: &str) -> bool {
    ctx.caller()
        .is_some_and(|c| contract::roles::satisfies(&c.role, role))
}

pub(crate) fn not_built<T>(operation: &str, issue: u32, why: &str) -> anyhow::Result<T> {
    Err(OrcaError::new(
        ErrorKind::Unavailable,
        format!("{operation} is not built yet: {why} Tracked in {ISSUES}{issue}"),
    )
    .with_code("view.not_implemented")
    .into())
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct Nothing {}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Instances {
    pub(crate) instances: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Roster {
    #[serde(default)]
    pub(crate) members: Vec<Member>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Member {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) role: String,
    #[serde(default)]
    pub(crate) disk: Option<Disk>,
}

impl Member {
    #[must_use]
    pub(crate) fn is_local(&self) -> bool {
        self.role == "local"
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Disk {
    pub(crate) path: String,
    #[serde(alias = "usedPct")]
    pub(crate) used_pct: u8,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Topology {
    #[serde(default)]
    pub(crate) clusters: Vec<Cluster>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Cluster {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) roots: Vec<Node>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Node {
    pub(crate) source: TreeSource,
    #[serde(default)]
    pub(crate) children: Vec<Self>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "nodeType", rename_all = "snake_case")]
pub(crate) enum TreeSource {
    Peer(PeerNode),
    Claim(ClaimSource),
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PeerNode {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) version: Option<String>,
    #[serde(default)]
    pub(crate) health: Option<String>,
    #[serde(default)]
    pub(crate) system: Option<PeerSystem>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PeerSystem {
    #[serde(default)]
    pub(crate) system_type_label: Option<String>,
    #[serde(default)]
    pub(crate) cluster: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClaimSource {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) kind: String,
    pub(crate) provider: String,
    #[serde(default)]
    pub(crate) image: Option<String>,
    #[serde(default)]
    pub(crate) state: Option<String>,
    #[serde(default)]
    pub(crate) labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TailLines {
    #[serde(default)]
    pub(crate) lines: Vec<TailLine>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TailLine {
    #[serde(default)]
    pub(crate) level: Option<String>,
    pub(crate) message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LogQuery {
    pub(crate) tail: usize,
    pub(crate) system_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ServiceInstances {
    #[serde(default)]
    pub(crate) endpoints: Vec<ServiceInstance>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ServiceInstance {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) runtime: String,
    #[serde(default)]
    pub(crate) routes: Vec<SourceRoute>,
    #[serde(default)]
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct SourceRoute {
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) scheme: Option<String>,
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) port: Option<u16>,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Backups {
    #[serde(default)]
    pub(crate) backups: Vec<Backup>,
    #[serde(default)]
    pub(crate) system_errors: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Backup {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) instance: String,
    pub(crate) created_ms: i64,
    #[serde(default)]
    pub(crate) size_bytes: u64,
    #[serde(default)]
    pub(crate) checksum: Option<String>,
    #[serde(default)]
    pub(crate) system: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Accounts {
    #[serde(default)]
    pub(crate) accounts: Vec<AccountRow>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct AccountRow {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) provider: String,
    #[serde(default)]
    pub(crate) roles: Vec<String>,
    #[serde(default)]
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MediaProviders {
    #[serde(default)]
    pub(crate) providers: Vec<MediaApp>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MediaApp {
    pub(crate) name: String,
    pub(crate) media_type: String,
    #[serde(default)]
    pub(crate) roles: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Notifications {
    #[serde(default)]
    pub(crate) notifications: Vec<NoticeRow>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NoticeRow {
    pub(crate) key: String,
    pub(crate) source: String,
    pub(crate) severity: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) body: Option<String>,
    pub(crate) state: String,
    pub(crate) created_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Secrets {
    #[serde(default)]
    pub(crate) secrets: Vec<SecretRow>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SecretRow {
    pub(crate) name: String,
    pub(crate) backend: String,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Plugins {
    #[serde(default)]
    pub(crate) plugins: Vec<InstalledPlugin>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledPlugin {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) installed_version: Option<String>,
    #[serde(default)]
    pub(crate) tool_count: usize,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) sideloaded: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfigStatus {
    #[serde(default)]
    pub(crate) daemon_live: bool,
    #[serde(default)]
    pub(crate) liveness: String,
    #[serde(default)]
    pub(crate) repo: Option<RepoSetting>,
    #[serde(default)]
    pub(crate) checkout_present: bool,
    #[serde(default)]
    pub(crate) head: Option<String>,
    #[serde(default)]
    pub(crate) applied_commit: Option<String>,
    #[serde(default)]
    pub(crate) held: Option<HeldCommit>,
    #[serde(default)]
    pub(crate) live_config_rows: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RepoSetting {
    pub(crate) url: String,
    pub(crate) branch: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct HeldCommit {
    pub(crate) plan: HeldSourcePlan,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct HeldSourcePlan {
    pub(crate) commit: String,
    #[serde(default)]
    pub(crate) changes: Vec<HeldChange>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct HeldChange {}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RolloutQuery {
    pub(crate) scope: &'static str,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Rollouts {
    #[serde(default)]
    pub(crate) plans: Vec<RolloutRow>,
    #[serde(default)]
    pub(crate) releases: Vec<WatchedRelease>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum RolloutArtifact {
    Orca,
    Plugin { name: String },
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RolloutRow {
    pub(crate) id: String,
    pub(crate) artifact: RolloutArtifact,
    pub(crate) channel: String,
    pub(crate) version: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) current_ring: Option<String>,
    #[serde(default)]
    pub(crate) targets: usize,
    #[serde(default)]
    pub(crate) healthy: usize,
    #[serde(default)]
    pub(crate) failed: usize,
    #[serde(default)]
    pub(crate) held: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WatchedRelease {
    pub(crate) artifact: RolloutArtifact,
    pub(crate) channel: String,
    #[serde(default)]
    pub(crate) latest: Option<String>,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MountRow {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) share: IdRef,
    pub(crate) host: IdRef,
    pub(crate) target: String,
    pub(crate) health: String,
    #[serde(default)]
    pub(crate) routes: Vec<MountPath>,
    #[serde(default)]
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct IdRef {
    pub(crate) id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MountPath {
    pub(crate) kind: String,
    pub(crate) value: String,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) active: Option<ActiveRoute>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct ActiveRoute {
    #[serde(default)]
    pub(crate) drift: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Shares {
    #[serde(default)]
    pub(crate) shares: Vec<ShareName>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ShareName {
    pub(crate) id: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) fstype: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct OwnedCredentials {
    #[serde(default)]
    pub(crate) credentials: Vec<OwnedApp>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OwnedApp {
    pub(crate) account_id: String,
    pub(crate) unit_id: String,
    pub(crate) username: String,
    pub(crate) provider: String,
    #[serde(default)]
    pub(crate) managed: bool,
    #[serde(default)]
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ActionItems {
    #[serde(default)]
    pub(crate) items: Vec<PendingAction>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingAction {
    pub(crate) id: String,
    pub(crate) tool: String,
    pub(crate) detail: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Replications {
    #[serde(default)]
    pub(crate) endpoints: Vec<ReplicationRow>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ReplicationRow {
    pub(crate) name: String,
    pub(crate) id: String,
    pub(crate) provider: String,
    pub(crate) folder: String,
    #[serde(default)]
    pub(crate) routes: Vec<SourceRoute>,
    #[serde(default)]
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct History {
    #[serde(default)]
    pub(crate) points: Vec<HistoryPoint>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct HistoryPoint {
    pub(crate) ts: i64,
    #[serde(default)]
    pub(crate) fs_total_gb: Option<u64>,
    #[serde(default)]
    pub(crate) fs_used_gb: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct HistoryQuery {
    pub(crate) limit: usize,
}
