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
