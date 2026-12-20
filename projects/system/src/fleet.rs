//! Fleet-update seam: result types + the hook `system.update` with no `--id`
//! drives.
//!
//! The fan-out itself lives in the `mesh` crate (it needs the peer roster and
//! the mesh transport). This crate owns only the TYPES and the trait, so
//! `system.update` can expose the fleet scope without depending on `mesh` —
//! the same seam shape as [`crate::host::HostRefreshHook`]. The server wires
//! mesh's implementation in at startup.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Outcome of one fleet-update row, daemon or plugin.")]
pub enum UpdateRowStatus {
    UpToDate,
    #[schemars(description = "A newer version exists and this host can obtain it.")]
    UpdateAvailable,
    #[schemars(description = "This run applied a new version (execute only).")]
    Updated,
    #[schemars(description = "A newer version exists but this host cannot fetch it.")]
    Blocked,
    Failed,
    #[schemars(description = "The host announced it is asleep; it was not contacted.")]
    Asleep,
    #[default]
    #[schemars(
        description = "The host gave no comparable versions, or a record predates `status`."
    )]
    Unknown,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FleetSystemResult {
    #[schemars(description = "Display hostname of the host.")]
    pub host: String,
    #[schemars(
        description = "The system's id; empty for the local host.\n\nSystems are addressed by this id, and orca resolves routes to reach them. It is the same value `system.health` reports as `machineId`, and it is stored in `mesh_peers.peer_id` pending that table's rename to `systems`."
    )]
    pub id: String,
    #[schemars(description = "Current daemon version probed on the host.")]
    pub current: Option<String>,
    #[schemars(description = "Channel-latest the host would move to.")]
    pub target: Option<String>,
    #[schemars(
        description = "Version the host reports applying; set on any execute run where the host applied one, whatever `status` says (a failed health gate keeps it)."
    )]
    pub applied: Option<String>,
    #[serde(default)]
    pub status: UpdateRowStatus,
    #[schemars(description = "Why the row is `blocked`, `failed` or `unknown`.")]
    pub reason: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FleetPluginResult {
    #[schemars(description = "Display hostname of the host.")]
    pub host: String,
    #[schemars(description = "Plugin / target-software name.")]
    pub name: String,
    #[schemars(description = "Installed version on the host, or `None` when not installed.")]
    pub installed: Option<String>,
    #[schemars(description = "Newest version resolved for the plugin.")]
    pub target: Option<String>,
    #[schemars(
        description = "Version installed by this run; set only when `status` is `updated`."
    )]
    pub applied: Option<String>,
    #[serde(default)]
    pub status: UpdateRowStatus,
    #[schemars(
        description = "Why the row is `blocked`, `failed` or `unknown`, or why an `up_to_date` row was left alone (e.g. installed newer than the catalog)."
    )]
    pub reason: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FleetUpdateOutput {
    #[schemars(description = "True when nothing was applied (a `dryRun`/`--dry-run` preview).")]
    pub dry_run: bool,
    #[schemars(description = "Per-host daemon update plan/results, in apply order (local last).")]
    pub systems: Vec<FleetSystemResult>,
    #[schemars(description = "Per-host, per-plugin update plan/results.")]
    pub plugins: Vec<FleetPluginResult>,
    #[schemars(description = "Human-readable progress/summary notes.")]
    pub notes: Vec<String>,
    #[schemars(
        description = "Fan-out-level errors (peer enumeration, etc.), distinct from per-host ones."
    )]
    pub errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Absolute path of the run record this fan-out writes after every host. Surfaced as a field, not only as a note, because it is the ONLY way a caller recovers the outcome of an `execute` roll: the last act of the roll restarts the local daemon and severs the caller's connection (#625). `None` when no orca home was resolvable."
    )]
    pub run_record: Option<String>,
}

/// What an operator asked a fleet roll to do. A struct rather than a widening
/// argument list so adding a knob does not churn every implementor of
/// [`FleetUpdateHook`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FleetUpdateRequest {
    /// Apply. Without it the fan-out only probes (and takes no fleet lock:
    /// a read-only probe is not a roll and must never block one).
    pub execute: bool,
    /// Resolve plugins to their newest prerelease rather than newest stable.
    pub prerelease: bool,
    /// Take the fleet lock even though another roll holds it. For a genuinely
    /// stuck lock only — it defeats the single-flight guarantee (#616).
    pub break_lock: bool,
    /// Skip the plugin phase: daemon versions only. Makes the commonest
    /// question of this verb cheap (#626).
    pub daemons_only: bool,
}

/// Hook the server registers at startup so a fleet-wide `system.update` can
/// drive mesh's fleet fan-out without this domain crate depending on `mesh`.
#[async_trait::async_trait]
pub trait FleetUpdateHook: Send + Sync {
    async fn fleet_update(
        &self,
        req: FleetUpdateRequest,
        ctx: &contract::ToolCtx,
    ) -> anyhow::Result<FleetUpdateOutput>;
}

pub trait ProvideFleetUpdate {
    fn fleet_update(&self) -> std::sync::Arc<dyn FleetUpdateHook + Send + Sync>;
}

pub fn register_fleet_update(ctx: &mut contract::ToolCtx, p: &impl ProvideFleetUpdate) {
    ctx.register_service(p.fleet_update());
}

#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(default)]
#[schemars(
    description = "Result of a `system.update` call.\n\nEvery field carries `#[serde(default)]` so a controller running rc.N can decode a response from a peer running rc.N-1 even when the older peer omits a field that was added later. Without this, a single missing field would fail the entire decode and the controller would report failure for a call that actually applied successfully on the peer. See [[project-update-path-fix-plan-2026-06-01]] fix #1."
)]
pub struct SystemUpdateOutput {
    pub current_version: String,
    pub channel: String,
    #[schemars(
        description = "Every selectable update channel (stable, beta). Lets callers render a channel picker without hard-coding the set."
    )]
    pub channels: Vec<String>,
    pub pinned_to: Option<String>,
    #[schemars(
        description = "One page of the channel-scoped version list, ordered most-recent-first. The page is selected by `versions_page`/`versions_per_page`; the entries no longer carry `is_current` (compare `tag` to `current_version`)."
    )]
    pub available_versions: Vec<crate::update::VersionEntry>,
    #[schemars(
        description = "Total number of releases visible on this channel (the full list length, not the returned page) — drives a pager alongside `available_versions`."
    )]
    pub versions_total: usize,
    #[schemars(description = "Zero-based page index echoed back (defaults resolved server-side).")]
    pub versions_page: usize,
    #[schemars(description = "Page size echoed back (defaults resolved server-side).")]
    pub versions_per_page: usize,
    pub latest: Option<String>,
    pub applied: Option<String>,
    pub hostname: Option<String>,
    pub fqdn: Option<String>,
    pub addressing_set: Vec<String>,
    pub os_package_result: Option<String>,
    pub notes: Vec<String>,
    pub errors: Vec<String>,
    #[schemars(
        description = "Present when a binary swap landed but the daemon has not yet been observed running the new version. Cleared on daemon startup once `current_version` matches `target`. Lets remote callers distinguish \"apply succeeded and restarted\" from \"apply succeeded but supervisor never restarted us\" — the latter previously returned identical success."
    )]
    pub pending_restart: Option<PendingRestart>,
    #[schemars(
        description = "True when `latest` is strictly newer than `current_version` under semver, ignoring dev-build suffixes (`-dev+g<sha>`, `-dev+local`, and the trailing `.dirty` older peers still report). Computed server-side so REST/MCP/CLI callers and the web UI all agree without re-implementing the comparator. `None` when either side is missing or unparseable."
    )]
    pub update_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "True when this host structurally cannot obtain a release asset: it holds no local `github_token` and has no paired member to delegate the fetch to (#652). Reported on a DRY RUN preview so an operator sees \"this host cannot update\" before committing to a real run, instead of discovering it per-host mid-fan-out.\n\n`None` from a peer too old to compute it — absence is \"unknown\", never \"not blocked\"."
    )]
    pub fetch_blocked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Why [`Self::fetch_blocked`] is true, naming the same two remedies the runtime delegate failure names. `None` when not blocked or unknown."
    )]
    pub fetch_blocked_reason: Option<String>,
}

#[derive::camel_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone)]
#[serde(default)]
pub struct PendingRestart {
    pub target: String,
    pub age_secs: u64,
}
