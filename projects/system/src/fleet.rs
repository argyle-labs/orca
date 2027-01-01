#[orca::object(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Outcome of one fleet-update row, daemon or plugin."
)]
pub enum UpdateRowStatus {
    UpToDate,
    #[orca(description = "A newer version exists and this host can obtain it.")]
    UpdateAvailable,
    #[orca(description = "This run applied a new version (execute only).")]
    Updated,
    #[orca(description = "A newer version exists but this host cannot fetch it.")]
    Blocked,
    Failed,
    #[orca(description = "The host announced it is asleep; it was not contacted.")]
    Asleep,
    #[orca(description = "The system is pinned; an unpinned roll leaves it at its pin.")]
    Pinned,
    #[default]
    #[orca(description = "The host gave no comparable versions, or a record predates `status`.")]
    Unknown,
}

#[orca::object(default)]
pub struct FleetSystemResult {
    #[orca(description = "Display hostname of the host.")]
    pub host: String,
    #[orca(
        description = "The system's id; empty for the local host.\n\nSystems are addressed by this id, and orca resolves routes to reach them. It is stored in `mesh_peers.peer_id` pending that table's rename to `systems`."
    )]
    pub id: String,
    #[orca(description = "Current daemon version probed on the host.")]
    pub current: Option<String>,
    #[orca(description = "Channel-latest the host would move to.")]
    pub target: Option<String>,
    #[orca(
        description = "Version the host reports applying; set on any execute run where the host applied one, whatever `status` says (a failed health gate keeps it)."
    )]
    pub applied: Option<String>,
    #[orca(default)]
    pub status: UpdateRowStatus,
    #[orca(description = "Why the row is `blocked`, `failed` or `unknown`.")]
    pub reason: Option<String>,
}

#[orca::object(default)]
pub struct FleetPluginResult {
    #[orca(description = "Display hostname of the host.")]
    pub host: String,
    #[orca(default, description = "The system's id.")]
    pub id: String,
    #[orca(description = "Plugin / target-software name.")]
    pub name: String,
    #[orca(description = "Installed version on the host, or `None` when not installed.")]
    pub installed: Option<String>,
    #[orca(description = "Newest version resolved for the plugin.")]
    pub target: Option<String>,
    #[orca(description = "Version installed by this run; set only when `status` is `updated`.")]
    pub applied: Option<String>,
    #[orca(default)]
    pub status: UpdateRowStatus,
    #[orca(
        description = "Why the row is `blocked`, `failed` or `unknown`, or why an `up_to_date` row was left alone (e.g. installed newer than the catalog)."
    )]
    pub reason: Option<String>,
}

#[orca::object(default, no_clone)]
pub struct FleetUpdateOutput {
    #[orca(description = "True when nothing was applied (a `dryRun`/`--dry-run` preview).")]
    pub dry_run: bool,
    #[orca(description = "Per-host daemon update plan/results, in apply order (local last).")]
    pub systems: Vec<FleetSystemResult>,
    #[orca(description = "Per-host, per-plugin update plan/results.")]
    pub plugins: Vec<FleetPluginResult>,
    #[orca(description = "Human-readable progress/summary notes.")]
    pub notes: Vec<String>,
    #[orca(
        description = "Fan-out-level errors (peer enumeration, etc.), distinct from per-host ones."
    )]
    pub errors: Vec<String>,
    #[orca(
        skip_if_none,
        description = "Absolute path of the run record this fan-out writes after every host. Surfaced as a field, not only as a note, because it is the ONLY way a caller recovers the outcome of an applying roll: the last act of the roll restarts the local daemon and severs the caller's connection (#625). `None` when no orca home was resolvable."
    )]
    pub run_record: Option<String>,
}

#[orca::object(
    eq,
    description = "The last fleet roll this system ran, read from its run record."
)]
pub struct RollStatus {
    #[orca(description = "Absolute path of the run record.")]
    pub record: String,
    #[orca(
        description = "Seconds since the record was last written; a roll rewrites it after every host, so a small age means one is probably still running."
    )]
    pub age_secs: u64,
    pub dry_run: bool,
    pub updated: u32,
    pub failed: u32,
    #[orca(description = "Systems the roll left alone because they are pinned or asleep.")]
    pub skipped: u32,
}

fn newest_record_in(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| {
            n.starts_with("fleet-update-")
                && std::path::Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    names.sort();
    names.pop().map(|n| dir.join(n))
}

fn count(run: &FleetUpdateOutput, wanted: &[UpdateRowStatus]) -> u32 {
    u32::try_from(
        run.systems
            .iter()
            .filter(|s| wanted.contains(&s.status))
            .count(),
    )
    .unwrap_or(u32::MAX)
}

#[must_use]
pub fn last_roll() -> Option<RollStatus> {
    let dir = contract::config::paths::orca_home()?.join(contract::config::APP_LOGS_SUBDIR);
    let path = newest_record_in(&dir)?;
    let run: FleetUpdateOutput =
        serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    let age_secs = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map_or(0, |d| d.as_secs());
    Some(RollStatus {
        record: path.display().to_string(),
        age_secs,
        dry_run: run.dry_run,
        updated: count(&run, &[UpdateRowStatus::Updated]),
        failed: count(&run, &[UpdateRowStatus::Failed, UpdateRowStatus::Blocked]),
        skipped: count(&run, &[UpdateRowStatus::Pinned, UpdateRowStatus::Asleep]),
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FleetLockPolicy {
    #[default]
    Respect,
    Break,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FleetUpdateScope {
    #[default]
    DaemonsAndPlugins,
    DaemonsOnly,
}

#[derive(Debug, Clone, Default)]
pub struct FleetUpdateRequest {
    pub execute: bool,
    pub version: Option<String>,
    pub prerelease: bool,
    pub lock: FleetLockPolicy,
    pub scope: FleetUpdateScope,
}

#[async_trait::async_trait]
pub trait FleetUpdateHook: Send + Sync {
    async fn fleet_update(
        &self,
        req: FleetUpdateRequest,
        ctx: &contract::ToolCtx,
    ) -> anyhow::Result<FleetUpdateOutput>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PluginFleetScope {
    #[default]
    Local,
    System(String),
    AllSystems,
}

#[derive(Debug, Clone, Default)]
pub struct PluginFleetRequest {
    pub name: Option<String>,
    pub version: Option<String>,
    pub scope: PluginFleetScope,
    pub execute: bool,
    pub prerelease: bool,
}

#[orca::object(default, no_clone)]
pub struct PluginFleetOutput {
    #[orca(description = "One row per (system, plugin), in the order the systems were visited.")]
    pub rows: Vec<FleetPluginResult>,
    #[orca(description = "Systems whose plugins could not be listed, with the reason.")]
    pub errors: Vec<String>,
}

#[async_trait::async_trait]
pub trait PluginFleetUpdateHook: Send + Sync {
    async fn plugin_update(
        &self,
        req: PluginFleetRequest,
        ctx: &contract::ToolCtx,
    ) -> anyhow::Result<PluginFleetOutput>;

    fn fleet_pin(&self, plugin: &str) -> anyhow::Result<Option<String>>;

    async fn set_fleet_pin(
        &self,
        plugin: &str,
        version: Option<&str>,
        ctx: &contract::ToolCtx,
    ) -> anyhow::Result<()>;
}

pub trait ProvideFleetUpdate {
    fn fleet_update(&self) -> std::sync::Arc<dyn FleetUpdateHook + Send + Sync>;
}

pub fn register_fleet_update(ctx: &mut contract::ToolCtx, p: &impl ProvideFleetUpdate) {
    ctx.register_service(p.fleet_update());
}

#[orca::object(
    aliases = camel,
    default,
    verbatim,
    no_clone,
    description = "Result of a `system.update` call.\n\nEvery field carries `#[serde(default)]` so a controller running rc.N can decode a response from a peer running rc.N-1 even when the older peer omits a field that was added later. Without this, a single missing field would fail the entire decode and the controller would report failure for a call that actually applied successfully on the peer. See [[project-update-path-fix-plan-2026-06-01]] fix #1.",
)]
#[orca(default)]
pub struct SystemUpdateOutput {
    pub current_version: String,
    pub channel: String,
    #[orca(
        description = "Every selectable update channel (stable, beta). Lets callers render a channel picker without hard-coding the set."
    )]
    pub channels: Vec<String>,
    pub pinned_to: Option<String>,
    #[orca(
        description = "One page of the channel-scoped version list, ordered most-recent-first. The page is selected by `versions_page`/`versions_per_page`; the entries no longer carry `is_current` (compare `tag` to `current_version`)."
    )]
    pub available_versions: Vec<crate::update::VersionEntry>,
    #[orca(
        description = "Total number of releases visible on this channel (the full list length, not the returned page) — drives a pager alongside `available_versions`."
    )]
    pub versions_total: usize,
    #[orca(description = "Zero-based page index echoed back (defaults resolved server-side).")]
    pub versions_page: usize,
    #[orca(description = "Page size echoed back (defaults resolved server-side).")]
    pub versions_per_page: usize,
    pub latest: Option<String>,
    pub applied: Option<String>,
    pub hostname: Option<String>,
    pub fqdn: Option<String>,
    pub addressing_set: Vec<String>,
    pub os_package_result: Option<String>,
    pub notes: Vec<String>,
    pub errors: Vec<String>,
    #[orca(
        description = "Present when a binary swap landed but the daemon has not yet been observed running the new version. Cleared on daemon startup once `current_version` matches `target`. Lets remote callers distinguish \"apply succeeded and restarted\" from \"apply succeeded but supervisor never restarted us\" — the latter previously returned identical success."
    )]
    pub pending_restart: Option<PendingRestart>,
    #[orca(
        description = "True when `latest` is strictly newer than `current_version` under semver. Always false for a dev build (`-dev+g<sha>`, `-dev+local`). Computed server-side so REST/MCP/CLI callers and the web UI all agree without re-implementing the comparator. `None` when either side is missing or unparseable."
    )]
    pub update_available: Option<bool>,
    #[orca(
        optional,
        description = "True when this host structurally cannot obtain a release asset: it holds no local `github_token` and has no paired member to delegate the fetch to (#652). Reported on a DRY RUN preview so an operator sees \"this host cannot update\" before committing to a real run, instead of discovering it per-host mid-fan-out.\n\n`None` from a peer too old to compute it — absence is \"unknown\", never \"not blocked\"."
    )]
    pub fetch_blocked: Option<bool>,
    #[orca(
        optional,
        description = "Why [`Self::fetch_blocked`] is true, naming the same two remedies the runtime delegate failure names. `None` when not blocked or unknown."
    )]
    pub fetch_blocked_reason: Option<String>,
}

#[orca::object(aliases = camel, default, verbatim)]
#[orca(default)]
pub struct PendingRestart {
    pub target: String,
    pub age_secs: u64,
}
