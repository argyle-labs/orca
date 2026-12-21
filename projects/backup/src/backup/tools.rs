//! Generic backup/restore tool surface — a single `backup` domain, parameterized
//! by `--kind` (mirroring how `service.*` is generic-over-service):
//!
//! * `backup.detail{view=providers}` — every registered backup kind + its instances.
//! * `backup.detail{view=targets}`   — registered target kinds, placement fit, and
//!   the concrete locations each exposes for selection.
//! * `backup.list`      — dated backups (all, or narrowed by kind/instance).
//! * `backup.run`       — run one `--kind`, or every kind with `--all` (opt-in;
//!   neither refuses and lists the kinds). This is `orca backup`. Fans out
//!   log-and-skip, per [[fail-loud-logging-levels]]. Writes each backup under a
//!   provider-declared `category/class/name` layout beneath every configured
//!   target root, then checks the fleet for collisions.
//! * `backup.restore`   — date-selected restore with surface-safe gating.
//! * `backup.check`     — fleet-wide same-folder collision detection; raises a
//!   dismissable notification per collision ([[dismissable-notifications-subsystem]]).
//! * `backup.sync`      — for one opted-in kind on THIS host: pull the newest
//!   backup another host wrote to the kind's targets, then back up and push.
//!
//! Targets come only from config rows this host owns (`backup`/`targets`), never
//! from another host's replica; with none, the built-in `local` target is used.
//! Each target receives the kinds [`BackupTargetRef::accepts`] allows.
//!
//! Kinds are entries in the [`provider`] registry (host, service, …) — there is
//! ONE backup system, not a per-kind verb surface. The store owns dating,
//! listing, selection, and retention.
//!
//! Restore is destructive and gated by an explicit arg: it runs only when given
//! `--id <id>` (a specific backup) or `--approve-all` (the latest). Given
//! neither, it returns the available backups and asks for a selection, which
//! requires MCP/REST callers to name an id and lets them list first.
//!
//! Dispatched through the single daemon handler so CLI / REST / MCP / UI share
//! one path ([[feedback-cli-api-mcp-one-path]]).

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use contract::ToolCtx;
use contract::backup::{
    BackupRecord, BackupSelector, BackupTargetRef, BackupWriter, Placement, Retention,
};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::collision::{self, Destination, OwnedDestination};
use super::host::HostBackupProvider;
use super::local::LocalTarget;
use super::provider::{self, BackupProvider};
use super::service_kind::ServiceKindProvider;
use super::store::{self, BackupStore};
use super::target::{self, TargetLocation};

const DEFAULT_INSTANCE: &str = "default";

/// Run a synchronous call that may block on a plugin round-trip off the async
/// worker threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| anyhow::anyhow!("blocking backup call panicked: {e}"))
}

/// A provider's instances, enumerated off the async workers.
async fn instances_of(p: &Arc<dyn BackupProvider>) -> anyhow::Result<Vec<String>> {
    let p = Arc::clone(p);
    blocking(move || p.instances()).await?
}

/// A provider's layout for `instance`, computed off the async workers.
async fn layout_of(p: &Arc<dyn BackupProvider>, instance: &str) -> Vec<String> {
    let (p2, i) = (Arc::clone(p), instance.to_owned());
    blocking(move || p2.layout(&i)).await.unwrap_or_else(|e| {
        tracing::warn!("[backup] {}: layout: {e:#}; using flat layout", p.kind());
        vec![p.kind().to_owned(), instance.to_owned()]
    })
}

// ── providers ─────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    #[schemars(description = "The `--kind` selector (`host`, `service`, …).")]
    pub kind: String,
    pub title: String,
    pub instances: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(
        description = "Which system advertises this provider. Empty = this one.\n\nThe surface is the FLEET's, not this host's: a provider is only actionable if you know where it lives, and the operator must never have to name a host to find out."
    )]
    pub system: String,
}

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which facet `backup.detail` reports. `providers` = registered backup kinds + instances; `targets` = registered target kinds, placement fit, locations."
)]
pub enum BackupDetailView {
    #[default]
    Providers,
    Targets,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone, Copy)]
pub struct BackupDetailArgs {
    #[arg(long, value_enum, default_value = "providers")]
    #[serde(default)]
    #[orca(description = "Which facet to report. Defaults to `providers`.")]
    pub view: BackupDetailView,
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[orca(
        description = "INTERNAL. Answer for this system only, skipping the mesh fan-out.\n\nNot a CLI flag and not something an operator selects — `#[arg(skip)]` keeps it off the surface entirely, which is the point: `peer` and \"which host\" are transport concerns that must stay under the hood.\n\nIt exists because the fan-out dispatches `backup.detail` to each system, and without it every recipient would fan out in turn — an exponential storm across the mesh instead of one round of calls."
    )]
    pub local_only: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersOutput {
    pub providers: Vec<ProviderInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Systems that could not be asked. Non-empty means this listing is INCOMPLETE — \"no such provider\" means something different when part of the fleet was never reached."
    )]
    pub system_errors: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(untagged)]
#[schemars(description = "`backup.detail` payload — one variant per `view`.")]
pub enum BackupDetailOutput {
    Providers(ProvidersOutput),
    Targets(TargetsOutput),
}

#[orca_tool(
    domain = "backup",
    verb = "detail",
    description = "Read-only backup detail. `view=providers` lists every backup kind registered with this daemon and the instances each advertises (empty before any provider registers); `view=targets` lists every registered target kind, which fit the current placement, and the targets backups currently fan out to."
)]
async fn backup_detail(
    args: BackupDetailArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<BackupDetailOutput> {
    match args.view {
        BackupDetailView::Providers if args.local_only => {
            Ok(BackupDetailOutput::Providers(backup_providers().await))
        }
        BackupDetailView::Providers => Ok(BackupDetailOutput::Providers(
            backup_providers_fleetwide(ctx).await,
        )),
        BackupDetailView::Targets if args.local_only => {
            Ok(BackupDetailOutput::Targets(backup_targets(ctx).await?))
        }
        BackupDetailView::Targets => Ok(BackupDetailOutput::Targets(
            backup_targets_fleetwide(ctx).await?,
        )),
    }
}

use contract::fanout::gather_cached;

static LOCAL_PROVIDERS: std::sync::LazyLock<contract::swr::Swr<Vec<ProviderInfo>>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::new(std::time::Duration::from_secs(30)));

static FLEET_PROVIDERS: std::sync::LazyLock<contract::swr::Swr<Vec<ProviderInfo>>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::per_system(std::time::Duration::from_secs(30)));

static FLEET_TARGETS: std::sync::LazyLock<contract::swr::Swr<Vec<TargetInfo>>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::per_system(std::time::Duration::from_secs(30)));

static LOCAL_BACKUPS: std::sync::LazyLock<contract::swr::Swr<Vec<BackupRecord>>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::new(std::time::Duration::from_secs(30)));

static FLEET_BACKUPS: std::sync::LazyLock<contract::swr::Swr<Vec<BackupRecord>>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::per_system(std::time::Duration::from_secs(30)));

fn forget_listed_backups() {
    LOCAL_BACKUPS.clear();
    FLEET_BACKUPS.clear();
}

async fn backup_providers() -> ProvidersOutput {
    let cached = LOCAL_PROVIDERS
        .read_filling("local", || async {
            Ok(backup_providers_live().await.providers)
        })
        .await;
    let not_ready = cached
        .value
        .is_none()
        .then(|| format!("backup providers: {}", cached.missing_reason()));
    ProvidersOutput {
        providers: cached.value.map(|v| v.as_ref().clone()).unwrap_or_default(),
        system_errors: cached.error.or(not_ready).into_iter().collect(),
    }
}

async fn backup_providers_live() -> ProvidersOutput {
    let mut providers = Vec::new();
    for p in provider::providers() {
        // Listing is tolerant: a provider whose enumeration momentarily
        // fails shows no instances rather than failing the whole surface.
        let instances = instances_of(&p).await.unwrap_or_else(|e| {
            tracing::warn!("[backup] providers: enumerate {}: {e:#}", p.kind());
            Vec::new()
        });
        providers.push(ProviderInfo {
            kind: p.kind().to_owned(),
            title: p.title().to_owned(),
            instances,
            // Local rows carry an empty system — answered in process.
            system: String::new(),
        });
    }
    ProvidersOutput {
        providers,
        system_errors: Vec::new(),
    }
}

/// Every provider in the MESH, not just this host's.
///
/// A backup surface that reports only the local registry forces the operator
/// to name a host to see anything else, which is the addressing #647 removes.
/// Each remote row is tagged with the system that advertises it, so the answer
/// stays actionable without the caller ever selecting one.
async fn backup_providers_fleetwide(ctx: &ToolCtx) -> ProvidersOutput {
    let local = backup_providers().await;
    let cache = &FLEET_PROVIDERS;
    let gathered = gather_cached(ctx, cache, "", local.providers, |id, ctx| async move {
        let mut rows = exec_providers_at(&id, &ctx).await?.providers;
        // Stamp the owner on arrival: the remote reports its own rows with an
        // empty system (it is local to itself), which would read as ours.
        for r in &mut rows {
            r.system.clone_from(&id);
        }
        Ok(rows)
    })
    .await;
    let mut providers = gathered.rows;
    providers.sort_by(|a, b| a.system.cmp(&b.system).then_with(|| a.kind.cmp(&b.kind)));
    ProvidersOutput {
        providers,
        system_errors: gathered.system_errors,
    }
}

/// Ask one system for its backup providers, over the shared dispatch helper
/// so a fan-out and any future owner search cannot disagree about what a
/// system reported.
async fn exec_providers_at(peer: &str, ctx: &ToolCtx) -> anyhow::Result<ProvidersOutput> {
    let out = contract::fanout::exec_at::<BackupDetail>(
        peer,
        &BackupDetailArgs {
            view: BackupDetailView::Providers,
            // Terminates the fan-out at one hop.
            local_only: true,
        },
        ctx,
    )
    .await?;
    match out {
        BackupDetailOutput::Providers(p) => Ok(p),
        BackupDetailOutput::Targets(_) => {
            anyhow::bail!("asked for providers, system answered with targets")
        }
    }
}

// ── targets ───────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo {
    #[schemars(description = "The target KIND (`local`, or a plugin's `nfs`/`s3`/…).")]
    pub kind: String,
    pub title: String,
    #[schemars(
        description = "Whether this kind is eligible for the detected placement (Proxmox → PBS)."
    )]
    pub fits_here: bool,
    #[schemars(description = "True for the core-owned built-in `local` target.")]
    pub builtin: bool,
    #[schemars(
        description = "The concrete storage locations this kind exposes for selection (mounts, buckets). Empty if the kind advertises none."
    )]
    pub locations: Vec<TargetLocation>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(
        description = "The system this target is registered on. Empty = this one.\n\n`fits_here` is computed against THAT system's placement, so a row is meaningless without knowing which host it describes — a PBS target fits on a Proxmox node and not on a Mac."
    )]
    pub system: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TargetsOutput {
    #[schemars(
        description = "Every registered target kind across the fleet, with placement eligibility as computed on its own system."
    )]
    pub registered: Vec<TargetInfo>,
    #[schemars(
        description = "The targets `backup.run` currently fans out to (this host's own `backup`/`targets` config, or the built-in `local` fallback)."
    )]
    pub configured: Vec<BackupTargetRef>,
    #[schemars(
        description = "THIS system's detected placement. Remote rows carry their own eligibility in `fits_here`; placement itself is per-host and is not merged, because there is no such thing as the fleet's placement."
    )]
    pub placement: Placement,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Systems that could not be asked — this listing is INCOMPLETE when non-empty."
    )]
    pub system_errors: Vec<String>,
}

static LOCAL_TARGETS: std::sync::LazyLock<contract::swr::Swr<TargetsOutput>> =
    std::sync::LazyLock::new(|| contract::swr::Swr::new(std::time::Duration::from_secs(30)));

async fn backup_targets(ctx: &ToolCtx) -> anyhow::Result<TargetsOutput> {
    let key = contract::swr::caller_scoped_key("", ctx, "targets");
    let ctx = ctx.for_shared_fetch();
    let cached = LOCAL_TARGETS
        .read_filling(&key, move || {
            let ctx = ctx.clone();
            async move { backup_targets_live(&ctx).await }
        })
        .await;
    let targets = cached
        .value
        .as_deref()
        .ok_or_else(|| cached.missing("backup targets"))?;
    Ok(targets.clone())
}

async fn backup_targets_live(ctx: &ToolCtx) -> anyhow::Result<TargetsOutput> {
    let placement = target::placement();
    let mut registered = Vec::new();
    for t in target::targets() {
        let locations = t.available(ctx).await.unwrap_or_else(|e| {
            tracing::warn!("[backup] target {} available() failed: {e:#}", t.kind());
            Vec::new()
        });
        let fits_here = {
            let (t, placement) = (Arc::clone(&t), placement.clone());
            blocking(move || t.fits(&placement)).await?
        };
        registered.push(TargetInfo {
            kind: t.kind().to_owned(),
            title: t.title().to_owned(),
            fits_here,
            builtin: t.kind() == "local",
            locations,
            system: String::new(),
        });
    }
    Ok(TargetsOutput {
        registered,
        configured: configured_target_refs(),
        placement,
        system_errors: Vec::new(),
    })
}

/// Every backup target in the MESH.
///
/// This is the read that answers "where can backups actually go?" — and the
/// answer is fleet-shaped: PBS lives on the Proxmox nodes, the Unraid boxes
/// hold the shares, and a Mac has neither. Reporting only the local host made
/// that question unanswerable without naming a host.
async fn backup_targets_fleetwide(ctx: &ToolCtx) -> anyhow::Result<TargetsOutput> {
    let local = backup_targets(ctx).await?;
    let cache = &FLEET_TARGETS;
    let gathered = gather_cached(ctx, cache, "", local.registered, |id, ctx| async move {
        let mut rows = exec_targets_at(&id, &ctx).await?.registered;
        for r in &mut rows {
            r.system.clone_from(&id);
        }
        Ok(rows)
    })
    .await;
    let mut registered = gathered.rows;
    registered.sort_by(|a, b| a.system.cmp(&b.system).then_with(|| a.kind.cmp(&b.kind)));
    Ok(TargetsOutput {
        registered,
        configured: local.configured,
        placement: local.placement,
        system_errors: gathered.system_errors,
    })
}

async fn exec_targets_at(peer: &str, ctx: &ToolCtx) -> anyhow::Result<TargetsOutput> {
    let out = contract::fanout::exec_at::<BackupDetail>(
        peer,
        &BackupDetailArgs {
            view: BackupDetailView::Targets,
            local_only: true,
        },
        ctx,
    )
    .await?;
    match out {
        BackupDetailOutput::Targets(t) => Ok(t),
        BackupDetailOutput::Providers(_) => {
            anyhow::bail!("asked for targets, system answered with providers")
        }
    }
}

// ── list ──────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct BackupListArgs {
    #[arg(long)]
    #[orca(description = "Restrict to one kind (e.g. `host`). Omit for every kind.")]
    pub kind: Option<String>,
    #[arg(long)]
    #[orca(description = "Restrict to one instance within the kind. Omit for every instance.")]
    pub instance: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[orca(
        description = "INTERNAL. Answer for this system only. Not an operator-facing flag — see `BackupDetailArgs::local_only`; it terminates the fan-out at one hop so one `backup list` does not storm the mesh."
    )]
    pub local_only: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupListOutput {
    #[schemars(description = "Matching backups, newest first.")]
    pub backups: Vec<BackupRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Systems that could not be asked. Non-empty means a restore is choosing from an INCOMPLETE set — the backup you want may exist on a host that was never reached."
    )]
    pub system_errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total backups across all pages.")]
    pub total: Option<u64>,
}

#[orca_tool(
    domain = "backup",
    verb = "list",
    description = "List available backups, newest first — the set a restore selects from. Aggregates across every configured target (refreshing each first)."
)]
async fn backup_list(args: BackupListArgs, ctx: &ToolCtx) -> anyhow::Result<BackupListOutput> {
    let local = list_locally(&args, ctx).await;
    if args.local_only {
        return Ok(finish_list(local, Vec::new(), &args));
    }
    // Every system's backups, so a restore chooses from the FLEET's set. A
    // backup is only restorable on the host holding it, so each record is
    // stamped with its system on arrival — without that, `path` names a
    // directory on an unidentified machine.
    // Forward the caller's filters: a `--kind`/`--instance` the caller asked
    // for must survive the hop, or each system answers a different question.
    let (kind, instance) = (args.kind.clone(), args.instance.clone());
    let view = format!("{kind:?}|{instance:?}");
    let gathered = gather_cached(ctx, &FLEET_BACKUPS, &view, local, move |id, ctx| {
        let args = BackupListArgs {
            kind: kind.clone(),
            instance: instance.clone(),
            // Page the merged set, not each system's slice.
            limit: None,
            cursor: None,
            local_only: true,
        };
        async move {
            let mut rows = contract::fanout::exec_at::<BackupList>(&id, &args, &ctx)
                .await?
                .backups;
            for r in &mut rows {
                r.system.clone_from(&id);
            }
            Ok(rows)
        }
    })
    .await;
    Ok(finish_list(gathered.rows, gathered.system_errors, &args))
}

/// This host's backups across every configured target.
async fn list_locally(args: &BackupListArgs, ctx: &ToolCtx) -> Vec<BackupRecord> {
    let (kind, instance) = (args.kind.clone(), args.instance.clone());
    let key = contract::swr::caller_scoped_key("", ctx, &format!("{kind:?}|{instance:?}"));
    let shared = ctx.for_shared_fetch();
    let cached = LOCAL_BACKUPS
        .read_filling(&key, move || {
            let (kind, instance, shared) = (kind.clone(), instance.clone(), shared.clone());
            async move { Ok(list_locally_live(kind.as_deref(), instance.as_deref(), &shared).await) }
        })
        .await;
    cached.value.as_deref().cloned().unwrap_or_default()
}

async fn list_locally_live(
    kind: Option<&str>,
    instance: Option<&str>,
    ctx: &ToolCtx,
) -> Vec<BackupRecord> {
    let mut backups = Vec::new();
    for (r, store) in open_targets(&configured_target_refs(), ctx, true).await {
        match store.list(kind, instance) {
            Ok(mut recs) => backups.append(&mut recs),
            Err(e) => tracing::warn!("[backup] list on target {}/{}: {e:#}", r.kind, r.name),
        }
    }
    backups
}

/// Sort newest-first and page ONCE over the merged set, so a page is a page of
/// the fleet rather than of whichever system answered first.
fn finish_list(
    mut backups: Vec<BackupRecord>,
    system_errors: Vec<String>,
    args: &BackupListArgs,
) -> BackupListOutput {
    // The id stamp sorts chronologically; tie-break on system so a merged
    // listing is stable rather than ordered by which host replied first.
    backups.sort_by(|a, b| b.id.cmp(&a.id).then_with(|| a.system.cmp(&b.system)));
    let page = contract::paging::Page::from_slice(
        backups,
        &contract::paging::PageParams {
            limit: args.limit,
            cursor: args.cursor.clone(),
        },
    );
    BackupListOutput {
        backups: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
        system_errors,
    }
}

// ── run ───────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupError {
    pub kind: String,
    pub instance: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(
        description = "The system the failure happened on. Empty = this one. A fleet-wide run that reported a failure without naming its host would be unactionable."
    )]
    pub system: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The target the failure occurred against (`<kind>/<name>`), if known."
    )]
    pub target: Option<String>,
    pub error: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A `(kind, instance)` whose backup reported nothing new, so no slot was committed."
)]
pub struct UnchangedBackup {
    pub kind: String,
    pub instance: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schemars(description = "The system it ran on. Empty = this one.")]
    pub system: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The target it would have been written to (`<kind>/<name>`).")]
    pub target: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackupRunOutput {
    #[schemars(description = "Records produced this run (across every target fanned out to).")]
    pub produced: Vec<BackupRecord>,
    #[schemars(description = "Targets this run wrote to (`<kind>/<name>`).")]
    pub targets: Vec<String>,
    #[schemars(
        description = "Per-(target,kind,instance) failures — the run does not abort on one."
    )]
    pub errors: Vec<BackupError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Backups the kind skipped because nothing changed since the latest one."
    )]
    pub unchanged: Vec<UnchangedBackup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Systems that could not be asked to run. Distinct from `errors`: those are backups that were ATTEMPTED and failed, these were never started at all, and an operator must be able to tell those apart."
    )]
    pub system_errors: Vec<String>,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct BackupRunArgs {
    #[arg(long)]
    #[orca(description = "Kind to back up (e.g. `host`).")]
    pub kind: Option<String>,
    #[arg(long)]
    #[orca(description = "Instance to back up. Omit for every instance the kind advertises.")]
    pub instance: Option<String>,
    #[arg(long)]
    #[serde(default)]
    #[orca(
        description = "Back up EVERY registered kind. Opt-in: with neither `--kind` nor `--all`, the run refuses and lists the kinds so a caller chooses explicitly."
    )]
    pub all: bool,
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[orca(
        description = "INTERNAL. Run on this system only. Not an operator-facing flag — see `BackupDetailArgs::local_only`. It terminates the fan-out at one hop."
    )]
    pub local_only: bool,
}

#[orca_tool(
    domain = "backup",
    verb = "run",
    data_mutation = true,
    role = "admin",
    execute_gated = true,
    description = "[MUTATES STATE] Run backups. `--kind` backs up that kind; `--all` fans out over every registered kind (log-and-skip on failure). All-kinds is opt-in: with neither, the run refuses and lists the kinds so the caller chooses explicitly. Each kind is written to every configured target that accepts it (this host's `backup`/`targets` config, or the built-in `local` fallback); old backups beyond the retention policy are pruned per instance, per target."
)]
async fn backup_run(args: BackupRunArgs, ctx: &ToolCtx) -> anyhow::Result<BackupRunOutput> {
    let mut args = args;
    if ctx.service::<mesh::RelayingPeer>().is_ok() {
        args.local_only = true;
    }
    let ran = if args.local_only {
        run_here(args, ctx).await
    } else {
        backup_run_fleetwide(args, ctx).await
    };
    forget_listed_backups();
    ran
}

async fn backup_run_fleetwide(
    args: BackupRunArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<BackupRunOutput> {
    // Local first and unconditionally: this host's own backup must not be
    // contingent on the mesh being healthy.
    let mut out = run_here(
        BackupRunArgs {
            local_only: true,
            ..clone_run_args(&args)
        },
        ctx,
    )
    .await?;

    let remote = clone_run_args(&args);
    let gathered = contract::fanout::gather(ctx, Vec::new(), move |id, ctx| {
        let args = BackupRunArgs {
            local_only: true,
            ..clone_run_args(&remote)
        };
        async move {
            let got = contract::fanout::exec_at::<BackupRun>(&id, &args, &ctx).await?;
            // One row per system, carrying that system's whole outcome, so the
            // merge below can attribute produced records AND failures.
            Ok(vec![(id, got)])
        }
    })
    .await;

    for (system, mut got) in gathered.rows {
        for r in &mut got.produced {
            r.system.clone_from(&system);
        }
        for e in &mut got.errors {
            e.system.clone_from(&system);
        }
        for u in &mut got.unchanged {
            u.system.clone_from(&system);
        }
        out.produced.append(&mut got.produced);
        out.errors.append(&mut got.errors);
        out.unchanged.append(&mut got.unchanged);
        for t in got.targets {
            // Targets are `<kind>/<name>` and collide across systems; qualify
            // them so "wrote to local/default" says WHOSE local.
            out.targets.push(format!("{system}:{t}"));
        }
    }
    out.system_errors = gathered.system_errors;
    Ok(out)
}

/// `BackupRunArgs` is not `Clone` (it derives `clap::Args`), and the fan-out
/// needs one copy per system.
fn clone_run_args(a: &BackupRunArgs) -> BackupRunArgs {
    BackupRunArgs {
        kind: a.kind.clone(),
        instance: a.instance.clone(),
        all: a.all,
        local_only: a.local_only,
    }
}

async fn run_here(args: BackupRunArgs, ctx: &ToolCtx) -> anyhow::Result<BackupRunOutput> {
    let providers = resolve_run_providers(args.kind.as_deref(), args.all)?;
    if args.kind.is_none() && args.all {
        tracing::warn!("[backup] --all: backing up every registered kind");
    }
    let mut out = BackupRunOutput::default();
    let refs = configured_target_refs();
    let mut placed: HashSet<String> = HashSet::new();

    for (r, store) in open_targets(&refs, ctx, false).await {
        let label = format!("{}/{}", r.kind, r.name);
        let bound: Vec<Arc<dyn BackupProvider>> = providers
            .iter()
            .filter(|p| r.accepts(p.kind(), &refs))
            .cloned()
            .collect();
        if bound.is_empty() {
            continue;
        }
        placed.extend(bound.iter().map(|p| p.kind().to_owned()));
        let retention = target_retention(&r).await;
        let mut sub = match store.lock_async().await {
            Ok(_lock) => run_bound(&store, &bound, &args, &retention, ctx).await,
            Err(e) => {
                tracing::warn!("[backup] target {label}: {e:#}");
                out.errors
                    .push(target_error(&r.kind, &label, format!("{e:#}")));
                continue;
            }
        };
        tag_with_target(&mut sub, &label);
        let wrote_something = !sub.produced.is_empty();
        out.produced.append(&mut sub.produced);
        out.errors.append(&mut sub.errors);
        out.unchanged.append(&mut sub.unchanged);

        if wrote_something {
            sync_target(&r, &label, ctx, &mut out).await;
        }
        out.targets.push(label);
    }

    report_unplaced(&providers, &placed, args.kind.is_some(), &mut out);

    if let Err(e) = refresh_and_check_collisions(ctx).await {
        tracing::warn!("[backup] collision check failed: {e:#}");
    }
    Ok(out)
}

async fn run_bound(
    store: &BackupStore,
    bound: &[Arc<dyn BackupProvider>],
    args: &BackupRunArgs,
    retention: &Retention,
    ctx: &ToolCtx,
) -> BackupRunOutput {
    let run = run_backups(store, bound, args.instance.as_deref(), retention, ctx);
    match args.kind.as_deref() {
        Some(kind) => utils::invocation_scope::targeting("backup_kind", kind, run).await,
        None => run.await,
    }
}

fn target_error(kind: &str, label: &str, error: String) -> BackupError {
    BackupError {
        system: String::new(),
        kind: kind.to_owned(),
        instance: String::new(),
        target: Some(label.to_owned()),
        error,
    }
}

fn tag_with_target(sub: &mut BackupRunOutput, label: &str) {
    for e in &mut sub.errors {
        e.target.get_or_insert_with(|| label.to_owned());
    }
    for u in &mut sub.unchanged {
        u.target.get_or_insert_with(|| label.to_owned());
    }
}

async fn sync_target(r: &BackupTargetRef, label: &str, ctx: &ToolCtx, out: &mut BackupRunOutput) {
    let Some(tp) = target::target(&r.kind) else {
        return;
    };
    if let Err(e) =
        utils::invocation_scope::targeting("backup_target", &r.kind, tp.sync(&r.name, ctx)).await
    {
        tracing::warn!("[backup] target {label} sync failed: {e:#}");
        out.errors
            .push(target_error(&r.kind, label, format!("sync: {e:#}")));
    }
}

fn report_unplaced(
    providers: &[Arc<dyn BackupProvider>],
    placed: &HashSet<String>,
    kind_requested: bool,
    out: &mut BackupRunOutput,
) {
    for p in providers {
        if placed.contains(p.kind()) {
            continue;
        }
        tracing::warn!("[backup] no configured target receives kind `{}`", p.kind());
        if kind_requested {
            out.errors.push(BackupError {
                system: String::new(),
                kind: p.kind().to_owned(),
                instance: String::new(),
                target: None,
                error: "no configured target receives this kind".to_owned(),
            });
        }
    }
}

// ── check (fleet-wide collisions) ──────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone, Copy)]
pub struct BackupCheckArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CollisionInfo {
    pub backing_key: String,
    pub party_a: String,
    pub party_b: String,
    pub path_a: String,
    pub path_b: String,
    #[schemars(
        description = "True when one path nests under the other (vs an exact same-folder clash)."
    )]
    pub nested: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackupCheckOutput {
    #[schemars(description = "Fleet-wide same-folder collisions detected (empty = all clear).")]
    pub collisions: Vec<CollisionInfo>,
}

#[orca_tool(
    domain = "backup",
    verb = "check",
    data_mutation = true,
    role = "admin",
    description = "[MUTATES STATE] Check the whole fleet for backup destinations that write the same folder on the same backing (which corrupts backups). Re-publishes this host's resolved destinations, unions every node's, and raises a dismissable notification per collision — non-blocking, \"try to correct.\" Also clears notifications for collisions that no longer exist."
)]
async fn backup_check(_args: BackupCheckArgs, ctx: &ToolCtx) -> anyhow::Result<BackupCheckOutput> {
    let collisions = refresh_and_check_collisions(ctx).await?;
    Ok(BackupCheckOutput {
        collisions: collisions
            .into_iter()
            .map(|c| CollisionInfo {
                backing_key: c.backing_key,
                party_a: c.party_a,
                party_b: c.party_b,
                path_a: c.path_a,
                path_b: c.path_b,
                nested: c.nested,
            })
            .collect(),
    })
}

// ── restore ───────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct BackupRestoreArgs {
    #[arg(long)]
    #[orca(description = "Kind to restore (e.g. `host`).")]
    pub kind: String,
    #[arg(long)]
    #[orca(description = "Instance to restore. Defaults to `default`.")]
    pub instance: Option<String>,
    #[arg(long)]
    #[orca(
        description = "The backup id to restore (from `backup.list`), or `latest`. REQUIRED for MCP/REST; on the CLI you may instead pass `--approve-all`."
    )]
    pub id: Option<String>,
    #[arg(long, default_value_t = false)]
    #[orca(
        description = "Restore the latest backup without naming an id. The explicit acknowledgement that makes a no-`--id` restore run."
    )]
    pub approve_all: bool,
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[orca(
        description = "INTERNAL. Restore on this system only — set by the routing hop once the holder has been resolved. Not an operator-facing flag: a restore is addressed by BACKUP ID, and finding its host is orca's problem."
    )]
    pub local_only: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(tag = "status", rename_all = "camelCase")]
#[schemars(
    description = "The outcome of a restore call: either it ran, or it refused pending a selection and returned the choices."
)]
pub enum BackupRestoreOutput {
    #[schemars(
        description = "No `id`/`approve_all` was given: nothing was restored; pick from `available`."
    )]
    AwaitingSelection {
        message: String,
        available: Vec<BackupRecord>,
    },
    #[schemars(description = "The restore ran from `record`.")]
    Restored { record: BackupRecord },
}

// Restore is the most destructive verb in the system: it overwrites live app
// data in place. Gated so an operator sees the plan before anything is touched.
#[orca_tool(
    domain = "backup",
    verb = "restore",
    data_mutation = true,
    role = "admin",
    execute_gated = true,
    description = "[MUTATES STATE] Restore a kind/instance from a dated backup. Destructive: without `--id` or `--approve-all` it lists the available backups and restores nothing."
)]
async fn backup_restore(
    args: BackupRestoreArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<BackupRestoreOutput> {
    let restored = restore_where_held(args, ctx).await;
    forget_listed_backups();
    restored
}

async fn restore_where_held(
    args: BackupRestoreArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<BackupRestoreOutput> {
    let instance = args.instance.as_deref().unwrap_or(DEFAULT_INSTANCE);
    if args.local_only {
        return restore_one(
            &args.kind,
            instance,
            args.id.as_deref(),
            args.approve_all,
            ctx,
        )
        .await;
    }

    // A backup is restorable ONLY on the system holding it — `path` is local
    // to that host. So the id is the address, and resolving it is orca's job.
    match resolve_backup_holder(&args, instance, ctx).await? {
        // Ours, or no id to resolve yet (the no-id call lists what is
        // available and restores nothing, which must stay a local answer).
        Holder::Here => {
            restore_one(
                &args.kind,
                instance,
                args.id.as_deref(),
                args.approve_all,
                ctx,
            )
            .await
        }
        Holder::On(system) => {
            contract::fanout::exec_at::<BackupRestore>(
                &system,
                &BackupRestoreArgs {
                    kind: args.kind.clone(),
                    instance: args.instance.clone(),
                    id: args.id.clone(),
                    approve_all: args.approve_all,
                    local_only: true,
                },
                ctx,
            )
            .await
        }
    }
}

/// Which system holds the backup a restore named.
enum Holder {
    Here,
    On(String),
}

/// Find the system holding `id` by consulting the fleet-wide listing — the
/// same set the operator selected from, so a restore can never address a
/// backup the listing did not show.
///
/// Refuses rather than guesses when the id is ambiguous: ids are a timestamp
/// stamp, unique within a `(kind, instance)` on ONE host, so two systems can
/// legitimately hold the same id. Picking one would restore from a machine the
/// operator did not mean — on a destructive verb that is not a guess worth
/// making. The same backup seen by several systems through a shared pool is
/// not ambiguous: see [`backup_holders`].
async fn resolve_backup_holder(
    args: &BackupRestoreArgs,
    instance: &str,
    ctx: &ToolCtx,
) -> anyhow::Result<Holder> {
    // No id and no approval: the local listing path already answers by showing
    // what is available and restoring nothing. Nothing to route.
    let Some(id) = args.id.as_deref() else {
        return Ok(Holder::Here);
    };
    // `latest` is resolved per-system against that system's own set; routing it
    // would need a fleet-wide notion of "latest" that does not exist.
    if id == "latest" {
        return Ok(Holder::Here);
    }

    let listing = backup_list(
        BackupListArgs {
            kind: Some(args.kind.clone()),
            instance: Some(instance.to_owned()),
            limit: None,
            cursor: None,
            local_only: false,
        },
        ctx,
    )
    .await?;

    let matching: Vec<&BackupRecord> = listing.backups.iter().filter(|b| b.id == id).collect();
    let holders = backup_holders(&matching);

    match holders.as_slice() {
        [] if !listing.system_errors.is_empty() => anyhow::bail!(
            "backup `{id}` not found, but {} could not be asked: {}. \
             Refusing rather than reporting it absent.",
            if listing.system_errors.len() == 1 {
                "one system"
            } else {
                "some systems"
            },
            listing.system_errors.join("; ")
        ),
        [] => anyhow::bail!("no backup `{id}` for {}/{instance}", args.kind),
        [one] if one.is_empty() => Ok(Holder::Here),
        [one] => Ok(Holder::On(one.clone())),
        many => anyhow::bail!(
            "backup `{id}` exists on {} systems ({}); a restore must name one \
             unambiguously rather than pick",
            many.len(),
            many.iter()
                .map(|s| if s.is_empty() {
                    "this system"
                } else {
                    s.as_str()
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

// ── sync ──────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct BackupSyncArgs {
    #[arg(long)]
    #[orca(
        description = "Kind to sync (e.g. `game-saves`). Only kinds that advertise `syncable` are accepted; `host` never is."
    )]
    pub kind: String,
    #[arg(long)]
    #[orca(
        description = "One instance to sync. Omit for every instance the kind advertises here plus every instance already present in the kind's targets, so a host pulls instances it has never backed up."
    )]
    pub instance: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "What `backup.sync` did for one instance.")]
pub struct SyncInstanceOutcome {
    pub instance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The backup another host wrote that was restored here, if it was the newest one."
    )]
    pub restored: Option<BackupRecord>,
    #[schemars(
        description = "Backups committed after the restore (one per target that took one)."
    )]
    pub produced: Vec<BackupRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "Targets (`<kind>/<name>`) where the kind reported nothing changed.")]
    pub unchanged: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "Failures for this instance; the run continued past them.")]
    pub errors: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackupSyncOutput {
    pub kind: String,
    #[schemars(description = "Targets bound to the kind that were synced (`<kind>/<name>`).")]
    pub targets: Vec<String>,
    pub instances: Vec<SyncInstanceOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Failures not tied to one instance: enumeration, target refresh/open/sync."
    )]
    pub errors: Vec<String>,
}

#[orca_tool(
    domain = "backup",
    verb = "sync",
    data_mutation = true,
    role = "admin",
    execute_gated = true,
    local_only = true,
    description = "[MUTATES STATE] Sync one opted-in kind with the other hosts sharing its targets, on THIS host only. For each instance: pull the targets, restore the newest backup if another host wrote it, back up (a kind reporting nothing changed commits nothing), prune, then push the targets that changed. Restoring overwrites live state, so only kinds advertising `syncable` run, never `host`. A failing instance is reported and the rest still sync."
)]
async fn backup_sync(args: BackupSyncArgs, ctx: &ToolCtx) -> anyhow::Result<BackupSyncOutput> {
    let p = sync_provider(&args.kind)?;
    let kind = p.kind().to_owned();
    let refs = configured_target_refs();
    let bound: Vec<BackupTargetRef> = refs
        .iter()
        .filter(|r| r.accepts(&kind, &refs))
        .cloned()
        .collect();
    if bound.is_empty() {
        anyhow::bail!("no configured target receives kind `{kind}`");
    }

    let mut out = BackupSyncOutput {
        kind: kind.clone(),
        ..Default::default()
    };
    let (opened, errors) = open_targets_reporting(&bound, ctx, true).await;
    out.errors.extend(errors);
    if opened.is_empty() {
        anyhow::bail!(
            "no target bound to kind `{kind}` could be opened: {}",
            out.errors.join("; ")
        );
    }
    out.targets = opened
        .iter()
        .map(|(r, _)| format!("{}/{}", r.kind, r.name))
        .collect();

    let instances = if let Some(i) = &args.instance {
        vec![i.clone()]
    } else {
        let mut all = BTreeSet::new();
        match instances_of(&p).await {
            Ok(v) => all.extend(v),
            Err(e) => out.errors.push(format!("enumerate instances: {e:#}")),
        }
        for (r, store) in &opened {
            match store.list(Some(&kind), None) {
                Ok(records) => all.extend(records.into_iter().map(|r| r.instance)),
                Err(e) => out
                    .errors
                    .push(format!("list target {}/{}: {e:#}", r.kind, r.name)),
            }
        }
        all.into_iter().collect()
    };

    let me = store::local_writer();
    let scope = SyncScope {
        provider: &p,
        opened: &opened,
        me: &me,
        ctx,
    };
    let mut changed: HashSet<usize> = HashSet::new();
    for instance in instances {
        let io = sync_instance(&scope, &instance, &mut changed).await;
        for e in &io.errors {
            tracing::warn!("[backup] sync {kind}/{instance}: {e}");
        }
        out.instances.push(io);
    }

    for (i, (r, _)) in opened.iter().enumerate() {
        if !changed.contains(&i) {
            continue;
        }
        if let Some(tp) = target::target(&r.kind)
            && let Err(e) =
                utils::invocation_scope::targeting("backup_target", &r.kind, tp.sync(&r.name, ctx))
                    .await
        {
            out.errors
                .push(format!("target {}/{}: sync failed: {e:#}", r.kind, r.name));
        }
    }
    forget_listed_backups();
    Ok(out)
}

/// The provider `backup.sync` may run: registered, opted in, and never `host`.
fn sync_provider(kind: &str) -> anyhow::Result<Arc<dyn BackupProvider>> {
    if kind == "host" {
        anyhow::bail!("kind `host` is never synced: restoring another host's state over this one");
    }
    let p = provider::provider(kind)
        .ok_or_else(|| anyhow::anyhow!("no backup provider for kind `{kind}`"))?;
    if !p.syncable() {
        anyhow::bail!("kind `{kind}` does not advertise `syncable`; refusing to sync it");
    }
    Ok(p)
}

/// One instance of a sync: restore the newest backup across `opened` when
/// another host wrote it, then back up and prune on every target. Indices of
/// targets whose tree changed are added to `changed`.
///
/// Restoring only a FOREIGN newest backup means a host never overwrites its
/// live state with its own older backup. A failed restore skips the backup, so
/// a half-restored state is never published as the newest.
struct SyncScope<'a> {
    provider: &'a Arc<dyn BackupProvider>,
    opened: &'a [(BackupTargetRef, BackupStore)],
    me: &'a BackupWriter,
    ctx: &'a ToolCtx,
}

async fn sync_instance(
    scope: &SyncScope<'_>,
    instance: &str,
    changed: &mut HashSet<usize>,
) -> SyncInstanceOutcome {
    let SyncScope {
        provider: p,
        opened,
        me,
        ctx,
    } = *scope;
    let kind = p.kind();
    let mut io = SyncInstanceOutcome {
        instance: instance.to_owned(),
        ..Default::default()
    };

    let mut newest: Option<(&(BackupTargetRef, BackupStore), BackupRecord)> = None;
    for target in opened {
        if let Ok(rec) = target.1.resolve(kind, instance, &BackupSelector::Latest)
            && newest.as_ref().is_none_or(|(_, b)| rec.id > b.id)
        {
            newest = Some((target, rec));
        }
    }
    if let Some(((r, store), rec)) = newest
        && !rec.writer.as_ref().is_some_and(|w| w.same_host(me))
    {
        match restore_from(p, store, instance, &rec.id, ctx).await {
            Ok(rec) => io.restored = Some(rec),
            Err(e) => {
                io.errors
                    .push(format!("restore from {}/{}: {e:#}", r.kind, r.name));
                return io;
            }
        }
    }

    for (i, (r, store)) in opened.iter().enumerate() {
        let label = format!("{}/{}", r.kind, r.name);
        let retention = target_retention(r).await;
        let mut sub = BackupRunOutput::default();
        match store.lock_async().await {
            Ok(_lock) => {
                run_one(
                    InstanceRun {
                        store,
                        provider: p,
                        instance,
                        retention: &retention,
                    },
                    ctx,
                    &mut sub,
                )
                .await;
            }
            Err(e) => {
                io.errors.push(format!("{label}: {e:#}"));
                continue;
            }
        }
        if !sub.produced.is_empty() {
            changed.insert(i);
        }
        io.produced.append(&mut sub.produced);
        if !sub.unchanged.is_empty() {
            io.unchanged.push(label.clone());
        }
        io.errors.extend(
            sub.errors
                .into_iter()
                .map(|e| format!("{label}: {}", e.error)),
        );
    }
    io
}

/// The systems holding the backups in `matching` (all with one id), deduped.
///
/// When every match names the same writer, they are ONE backup listed by each
/// system that shares its pool, so any holder can restore it: this system if it
/// is among them (its empty name sorts first), else the first by name. Matches
/// without a writer, or from different writers, stay distinct.
fn backup_holders(matching: &[&BackupRecord]) -> Vec<String> {
    let one_backup = matching
        .first()
        .and_then(|r| r.writer.as_ref())
        .is_some_and(|w| {
            matching
                .iter()
                .all(|r| r.writer.as_ref().is_some_and(|o| o.same_host(w)))
        });
    let mut systems: Vec<String> = matching.iter().map(|r| r.system.clone()).collect();
    systems.sort();
    systems.dedup();
    if one_backup {
        systems.truncate(1);
    }
    systems
}

// ── shared machinery ──────────────────────────────────────────────────

/// The providers a run/restore targets: one named kind (erroring if unknown), or
/// all registered providers when `kind` is `None`.
fn resolve_providers(kind: Option<&str>) -> anyhow::Result<Vec<Arc<dyn BackupProvider>>> {
    match kind {
        Some(k) => {
            let p = provider::provider(k)
                .ok_or_else(|| anyhow::anyhow!("no backup provider for kind `{k}`"))?;
            Ok(vec![p])
        }
        None => Ok(provider::providers()),
    }
}

/// The providers a `backup.run` targets, enforcing that all-kinds is opt-in: a
/// named `kind` resolves that one; `all` resolves every registered kind; neither
/// refuses and lists the registered kinds so the caller chooses explicitly.
fn resolve_run_providers(
    kind: Option<&str>,
    all: bool,
) -> anyhow::Result<Vec<Arc<dyn BackupProvider>>> {
    match (kind, all) {
        (Some(k), _) => resolve_providers(Some(k)),
        (None, true) => Ok(provider::providers()),
        (None, false) => {
            let kinds = provider::providers()
                .iter()
                .map(|p| p.kind().to_owned())
                .collect::<Vec<_>>()
                .join(", ");
            Err(anyhow::anyhow!(
                "specify --kind <kind> to back up one, or --all to back up every \
                 registered kind ({kinds})"
            ))
        }
    }
}

/// The retention a target resolves to: its declared `default_retention` (the
/// storage tier), else the built-in default. There is no per-backup override on
/// a manual `backup run`, so the backup tier is `None`.
fn resolve_target_retention(r: &BackupTargetRef) -> Retention {
    let storage = target::target(&r.kind).and_then(|tp| tp.default_retention(&r.name));
    contract::backup::resolve_retention(None, storage).value
}

/// [`resolve_target_retention`] off the async workers: a plugin target answers
/// `default_retention` over a blocking round-trip.
async fn target_retention(r: &BackupTargetRef) -> Retention {
    let owned = r.clone();
    blocking(move || resolve_target_retention(&owned))
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("[backup] retention for {}/{}: {e:#}", r.kind, r.name);
            contract::backup::resolve_retention(None, None).value
        })
}

/// Back up each provider (optionally narrowed to one instance), committing each
/// slot and pruning per the target's resolved `retention`. Failures are
/// collected, never fatal — a broken provider must not stop the rest.
async fn run_backups(
    store: &BackupStore,
    providers: &[Arc<dyn BackupProvider>],
    instance_filter: Option<&str>,
    retention: &Retention,
    ctx: &ToolCtx,
) -> BackupRunOutput {
    let _awake = mesh::power::keep_awake::keep_awake("backup");
    let mut out = BackupRunOutput::default();
    for p in providers {
        let instances: Vec<String> = match instance_filter {
            Some(i) => vec![i.to_owned()],
            None => match instances_of(p).await {
                Ok(v) => v,
                // A failed enumeration is a hard error, not "back up nothing":
                // record it so the run reports failure instead of a green run
                // that silently skipped every real instance of this kind.
                Err(e) => {
                    tracing::error!(
                        "[backup] {}: enumerate instances failed, skipping kind: {e:#}",
                        p.kind()
                    );
                    out.errors.push(BackupError {
                        system: String::new(),
                        kind: p.kind().to_owned(),
                        instance: String::new(),
                        target: None,
                        error: format!("enumerate instances: {e:#}"),
                    });
                    continue;
                }
            },
        };
        for instance in instances {
            run_one(
                InstanceRun {
                    store,
                    provider: p,
                    instance: &instance,
                    retention,
                },
                ctx,
                &mut out,
            )
            .await;
        }
    }
    out
}

/// Back up a single (provider, instance): allocate a slot, let the provider write
/// it, commit or abort, then prune old backups. A backup that reports nothing
/// changed discards its slot and skips the prune, leaving the store untouched.
struct InstanceRun<'a> {
    store: &'a BackupStore,
    provider: &'a Arc<dyn BackupProvider>,
    instance: &'a str,
    retention: &'a Retention,
}

fn instance_error(kind: &str, instance: &str, error: String) -> BackupError {
    BackupError {
        system: String::new(),
        kind: kind.to_owned(),
        instance: instance.to_owned(),
        target: None,
        error,
    }
}

async fn run_one(job: InstanceRun<'_>, ctx: &ToolCtx, out: &mut BackupRunOutput) {
    let InstanceRun {
        store,
        provider: p,
        instance,
        retention,
    } = job;
    let kind = p.kind();
    let collection = layout_of(p, instance).await;
    let slot = match store.new_slot(&collection, kind, instance) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("[backup] {kind}/{instance}: cannot allocate slot: {e:#}");
            out.errors
                .push(instance_error(kind, instance, format!("{e:#}")));
            return;
        }
    };
    // Release the borrow on `slot` before we consume it in commit/abort.
    let payload: PathBuf = slot.payload_dir().to_path_buf();
    match p.backup(&payload, instance, ctx).await {
        Ok(outcome) if outcome.unchanged => {
            if let Err(e) = slot.abort() {
                tracing::warn!("[backup] {kind}/{instance}: slot cleanup failed: {e:#}");
            }
            out.unchanged.push(UnchangedBackup {
                kind: kind.to_owned(),
                instance: instance.to_owned(),
                system: String::new(),
                target: None,
            });
            return;
        }
        Ok(outcome) => match slot.commit(outcome.checksum, outcome.note) {
            Ok(rec) => out.produced.push(rec),
            Err(e) => {
                tracing::warn!("[backup] {kind}/{instance}: commit failed: {e:#}");
                out.errors
                    .push(instance_error(kind, instance, format!("{e:#}")));
            }
        },
        Err(e) => {
            tracing::warn!("[backup] {kind}/{instance}: backup failed: {e:#}");
            if let Err(abort_err) = slot.abort() {
                tracing::warn!("[backup] {kind}/{instance}: slot cleanup failed: {abort_err:#}");
            }
            out.errors
                .push(instance_error(kind, instance, format!("{e:#}")));
        }
    }
    // Prune to the retention this target resolved to (its declared
    // `default_retention`, else the built-in default), NOT an unconditional
    // built-in default — otherwise a target asking to keep more than 25 / 1 GiB
    // silently loses backups it meant to keep.
    // Retention that cannot enforce itself is worse than none, because the
    // surface claims the policy is applied. A prune that selected work and did
    // not complete it is an ERROR on the run, not a log line nobody reads (#610).
    match store.prune(kind, instance, retention) {
        Ok(report) if report.is_complete() => {}
        Ok(report) => {
            let detail = report
                .failures
                .iter()
                .map(|f| format!("{}: {}", f.id, f.error))
                .collect::<Vec<_>>()
                .join("; ");
            tracing::error!(
                "[backup] {kind}/{instance}: prune incomplete ({}): {detail}",
                report.summary()
            );
            out.errors.push(instance_error(
                kind,
                instance,
                format!("prune incomplete ({}): {detail}", report.summary()),
            ));
        }
        Err(e) => {
            tracing::error!("[backup] {kind}/{instance}: prune failed: {e:#}");
            out.errors.push(instance_error(
                kind,
                instance,
                format!("prune failed: {e:#}"),
            ));
        }
    }
}

/// Restore one (kind, instance) with the surface-safe selection gate, searching
/// across every configured target.
async fn restore_one(
    kind: &str,
    instance: &str,
    id: Option<&str>,
    approve_all: bool,
    ctx: &ToolCtx,
) -> anyhow::Result<BackupRestoreOutput> {
    utils::invocation_scope::targeting("backup_kind", kind, async move {
        let p = provider::provider(kind)
            .ok_or_else(|| anyhow::anyhow!("no backup provider for kind `{kind}`"))?;
        let stores = open_targets(&configured_target_refs(), ctx, true).await;

        let selector = match (id, approve_all) {
            (Some(i), _) => BackupSelector::parse(i),
            (None, true) => BackupSelector::Latest,
            (None, false) => {
                // Refuse: list the choices (across targets) instead of restoring blind.
                let mut available = Vec::new();
                for (_r, store) in &stores {
                    if let Ok(mut recs) = store.list(Some(kind), Some(instance)) {
                        available.append(&mut recs);
                    }
                }
                available.sort_by(|a, b| b.id.cmp(&a.id));
                return Ok(BackupRestoreOutput::AwaitingSelection {
                    message: format!(
                        "restore of {kind}/{instance} needs a selection: pass --id <id> \
                         (from the list) or --approve-all to restore the latest"
                    ),
                    available,
                });
            }
        };

        // Pick the store+record that satisfies the selector. For `Latest`, that is
        // the newest record across all targets; for an explicit id, the first target
        // that holds it.
        let mut best: Option<(&BackupStore, BackupRecord)> = None;
        for (_r, store) in &stores {
            if let Ok(rec) = store.resolve(kind, instance, &selector) {
                let take = match &best {
                    Some((_, b)) => rec.id > b.id,
                    None => true,
                };
                if take {
                    best = Some((store, rec));
                }
                if matches!(selector, BackupSelector::Id(_)) {
                    break; // an explicit id is unique; first hit wins
                }
            }
        }
        let (store, record) =
            best.ok_or_else(|| anyhow::anyhow!("no matching backup for {kind}/{instance}"))?;
        let record = restore_from(&p, store, instance, &record.id, ctx).await?;
        Ok(BackupRestoreOutput::Restored { record })
    })
    .await
}

/// Restore `instance` from backup `id` in `store`, holding the stage lock so a
/// concurrent reconcile cannot change the payload mid-restore. The record is
/// re-resolved under the lock, so its payload path is the one on disk now.
async fn restore_from(
    p: &Arc<dyn BackupProvider>,
    store: &BackupStore,
    instance: &str,
    id: &str,
    ctx: &ToolCtx,
) -> anyhow::Result<BackupRecord> {
    let kind = p.kind();
    let _lock = store.lock_async().await?;
    let record = store.resolve(kind, instance, &BackupSelector::Id(id.to_owned()))?;
    let payload = PathBuf::from(&record.path);
    p.restore(&payload, instance, ctx)
        .await
        .map_err(|e| anyhow::anyhow!("restore {kind}/{instance} from {}: {e:#}", record.id))?;
    Ok(record)
}

// ── target resolution ─────────────────────────────────────────────────

/// The targets `backup.run`/`list`/`restore`/`sync` operate on: the
/// `backup`/`targets` config row THIS host owns, or the built-in `local`
/// fallback when unset/empty. Another host's replica of the row is never used:
/// its targets are where that host backs up, not this one.
fn configured_target_refs() -> Vec<BackupTargetRef> {
    #[derive(serde::Deserialize, Default)]
    struct TargetsRow {
        #[serde(default)]
        targets: Vec<BackupTargetRef>,
    }
    let read = db::pool::with_pooled_or_open(|conn| {
        db::config_store::get_local(conn, "backup", "targets")
    });
    let refs = match read {
        Ok(Some(row)) => serde_json::from_str::<TargetsRow>(&row.json).map_or_else(
            |e| {
                tracing::warn!("[backup] bad backup/targets config, using local: {e}");
                Vec::new()
            },
            |r| r.targets,
        ),
        Ok(None) => Vec::new(),
        Err(e) => {
            tracing::warn!("[backup] cannot read backup/targets config, using local: {e}");
            Vec::new()
        }
    };
    if refs.is_empty() {
        vec![BackupTargetRef::local()]
    } else {
        refs
    }
}

/// Open each of `refs` to its store, skipping (log-and-continue) any whose kind
/// is not registered or fails to open. When `refresh` is true, each target's
/// remote backing is pulled first (for list/restore reads).
async fn open_targets(
    refs: &[BackupTargetRef],
    ctx: &ToolCtx,
    refresh: bool,
) -> Vec<(BackupTargetRef, BackupStore)> {
    let (opened, errors) = open_targets_reporting(refs, ctx, refresh).await;
    for e in errors {
        tracing::warn!("[backup] {e}");
    }
    opened
}

/// [`open_targets`], returning each skip/failure as a message instead of only
/// logging it. A failed refresh is reported but the target is still opened.
async fn open_targets_reporting(
    refs: &[BackupTargetRef],
    ctx: &ToolCtx,
    refresh: bool,
) -> (Vec<(BackupTargetRef, BackupStore)>, Vec<String>) {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for r in refs {
        let label = format!("{}/{}", r.kind, r.name);
        let Some(tp) = target::target(&r.kind) else {
            errors.push(format!(
                "target {label}: no target provider for kind `{}`, skipping",
                r.kind
            ));
            continue;
        };
        if refresh
            && let Err(e) = utils::invocation_scope::targeting(
                "backup_target",
                &r.kind,
                tp.refresh(&r.name, ctx),
            )
            .await
        {
            errors.push(format!("target {label}: refresh failed: {e:#}"));
        }
        match utils::invocation_scope::targeting("backup_target", &r.kind, tp.open(&r.name, ctx))
            .await
        {
            Ok(store) => out.push((r.clone(), store.shared(r.shared))),
            Err(e) => errors.push(format!("target {label}: open failed: {e:#}")),
        }
    }
    (out, errors)
}

// ── fleet-wide collision machinery ─────────────────────────────────────

/// The `backup`/`destinations` config row: this owner's resolved destinations,
/// replicated so peers can detect fleet-wide collisions against them.
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DestinationsRow {
    #[serde(default)]
    destinations: Vec<Destination>,
}

/// Self-report this host's destinations, then detect + reconcile fleet-wide
/// collisions. Returns the current collision set.
async fn refresh_and_check_collisions(ctx: &ToolCtx) -> anyhow::Result<Vec<collision::Collision>> {
    let owner = system::host_identity::cli_hostname_or_fallback();
    let local = resolve_local_destinations(ctx).await;
    if let Err(e) = persist_destinations(&owner, &local) {
        tracing::warn!("[backup] persist destinations failed: {e:#}");
    }
    let all = gather_fleet_destinations()?;
    let collisions = collision::detect_collisions(&all);
    reconcile_collision_notifications(&collisions)?;
    Ok(collisions)
}

/// Resolve every (configured target × provider × instance) to a [`Destination`]:
/// the target's backing key plus the provider's layout sub-path.
async fn resolve_local_destinations(ctx: &ToolCtx) -> Vec<Destination> {
    let mut out = Vec::new();
    let refs = configured_target_refs();
    for r in &refs {
        let Some(tp) = target::target(&r.kind) else {
            continue;
        };
        let backing_key = match tp.backing_key(&r.name, ctx).await {
            Ok(k) => k,
            Err(e) => {
                tracing::warn!("[backup] backing_key for {}/{}: {e:#}", r.kind, r.name);
                continue;
            }
        };
        let label = format!("{}/{}", r.kind, r.name);
        for p in provider::providers() {
            if !r.accepts(p.kind(), &refs) {
                continue;
            }
            let instances = match instances_of(&p).await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(
                        "[backup] destinations: enumerate {}: {e:#}; skipping",
                        p.kind()
                    );
                    continue;
                }
            };
            for instance in instances {
                out.push(Destination {
                    kind: p.kind().to_owned(),
                    subpath: layout_of(&p, &instance).await.join("/"),
                    instance,
                    backing_key: backing_key.clone(),
                    target: label.clone(),
                    shared: r.shared,
                });
            }
        }
    }
    out
}

/// Write this owner's destinations to the replicated `backup`/`destinations` row.
fn persist_destinations(owner: &str, dests: &[Destination]) -> anyhow::Result<()> {
    let row = DestinationsRow {
        destinations: dests.to_vec(),
    };
    let json = serde_json::to_string(&row)?;
    db::pool::with_pooled_or_open(|conn| {
        db::config_store::set(
            conn,
            owner,
            db::config_store::RowKey {
                host_owner: owner,
                noun: "backup",
                name: "destinations",
            },
            &json,
            owner,
        )?;
        Ok(())
    })
}

/// Union of every owner's reported destinations (fleet-wide).
fn gather_fleet_destinations() -> anyhow::Result<Vec<OwnedDestination>> {
    let rows =
        db::pool::with_pooled_or_open(|conn| db::config_store::list(conn, Some("backup"), None))?;
    let mut out = Vec::new();
    for row in rows {
        if row.name != "destinations" {
            continue;
        }
        match serde_json::from_str::<DestinationsRow>(&row.json) {
            Ok(parsed) => {
                for dest in parsed.destinations {
                    out.push(OwnedDestination {
                        owner: row.host_owner.clone(),
                        dest,
                    });
                }
            }
            Err(e) => tracing::warn!("[backup] bad destinations row for {}: {e}", row.host_owner),
        }
    }
    Ok(out)
}

/// Raise a dismissable notification for each current collision and clear any
/// backup-collision notification whose condition no longer holds.
fn reconcile_collision_notifications(collisions: &[collision::Collision]) -> anyhow::Result<()> {
    use notifications::dismissable as notify;
    let current: HashSet<String> = collisions.iter().map(collision::Collision::key).collect();
    for c in collisions {
        notify::raise(&notify::RaiseInput {
            key: c.key(),
            source: "backup-collision".to_owned(),
            source_ref: Some(c.backing_key.clone()),
            severity: notify::Severity::Warn,
            actionable: true,
            fix: None,
            title: "Backup destination collision".to_owned(),
            body: Some(c.describe()),
            user_id: None,
        })?;
    }
    // Clear stale collisions we previously raised.
    let active = notify::list(notify::ListFilter {
        state: Some(notify::State::Active),
        audience: None,
    })?;
    for n in active {
        if n.source == "backup-collision" && !current.contains(&n.key) {
            notify::dismiss(&n.key)?;
        }
    }
    Ok(())
}

pub fn register_builtin_providers() {
    provider::register_provider(Arc::new(HostBackupProvider::new()));
    provider::register_provider(Arc::new(ServiceKindProvider::new()));
    target::register_target(Arc::new(LocalTarget::new()));
    // Inject the out-of-process KIND/TARGET domain constructors into the plugin
    // loader so a subprocess plugin can contribute additional kinds/targets.
    // Must happen before plugins load — this runs at daemon startup.
    super::proxy::install();
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::{Config, Model};
    use std::path::Path;
    use std::sync::Mutex;

    fn ctx() -> ToolCtx {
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
            db_path: PathBuf::from("/tmp/test.db"),
            ports: contract::config::Ports::default(),
        }))
    }

    /// A provider that writes one fixed file and checks the payload on restore.
    struct StubProvider {
        kind: String,
    }
    impl BackupProvider for StubProvider {
        fn kind(&self) -> &str {
            &self.kind
        }
        fn instances(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["default".into()])
        }
        fn backup<'a>(
            &'a self,
            payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<provider::BackupOutcome>> {
            Box::pin(async move {
                std::fs::write(payload_dir.join("data.txt"), b"stub")?;
                Ok(provider::BackupOutcome {
                    checksum: None,
                    note: Some("stub".into()),
                    unchanged: false,
                })
            })
        }
        fn restore<'a>(
            &'a self,
            payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<()>> {
            Box::pin(async move {
                assert!(payload_dir.join("data.txt").exists());
                Ok(())
            })
        }
    }

    /// A provider whose instance enumeration always fails — models an OOP KIND
    /// whose `instances` op errored (socket hiccup, bad JSON).
    struct FailEnumProvider;
    impl BackupProvider for FailEnumProvider {
        fn kind(&self) -> &'static str {
            "failenum"
        }
        fn instances(&self) -> anyhow::Result<Vec<String>> {
            Err(anyhow::anyhow!("enumeration boom"))
        }
        fn backup<'a>(
            &'a self,
            _payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<provider::BackupOutcome>> {
            Box::pin(async move { panic!("backup must not run when enumeration failed") })
        }
        fn restore<'a>(
            &'a self,
            _payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<()>> {
            Box::pin(async move { Ok(()) })
        }
    }

    /// A target advertising a custom retention (keep only the last 2).
    struct RetentionTarget;
    impl target::BackupTargetProvider for RetentionTarget {
        fn kind(&self) -> &'static str {
            "rtn-test"
        }
        fn open<'a>(
            &'a self,
            _name: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<BackupStore>> {
            Box::pin(async { anyhow::bail!("open not used in this test") })
        }
        fn default_retention(&self, _name: &str) -> Option<Retention> {
            Some(Retention {
                keep_last: Some(2),
                ..Default::default()
            })
        }
    }

    #[test]
    fn target_declared_retention_reaches_resolution() {
        target::register_target(Arc::new(RetentionTarget));
        // A target that declares retention gets it applied (not the built-in 25).
        let resolved = resolve_target_retention(&BackupTargetRef::new("rtn-test", "default"));
        assert_eq!(resolved.keep_last, Some(2));
        // A target with no declared retention falls back to the built-in default.
        let fallback = resolve_target_retention(&BackupTargetRef::new("no-such-kind", "default"));
        assert_eq!(fallback, Retention::default());
        target::deregister_target("rtn-test");
    }

    #[tokio::test]
    async fn failed_enumeration_is_recorded_not_silently_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("b"));
        let providers: Vec<Arc<dyn BackupProvider>> = vec![Arc::new(FailEnumProvider)];
        let out = run_backups(&store, &providers, None, &Retention::default(), &ctx()).await;
        // Nothing captured, but the failure is LOUD in the run output — not a
        // green run that silently skipped every instance.
        assert!(out.produced.is_empty());
        assert_eq!(out.errors.len(), 1);
        assert_eq!(out.errors[0].kind, "failenum");
        assert!(out.errors[0].error.contains("enumerate instances"));
    }

    #[tokio::test]
    async fn run_then_list_flow() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("b"));
        let providers: Vec<Arc<dyn BackupProvider>> = vec![Arc::new(StubProvider {
            kind: "stub".into(),
        })];
        let ctx = ctx();

        let out = run_backups(&store, &providers, None, &Retention::default(), &ctx).await;
        assert_eq!(out.produced.len(), 1);
        assert!(out.errors.is_empty());
        let id = out.produced[0].id.clone();
        assert_eq!(out.produced[0].kind, "stub");

        let listed = store.list(Some("stub"), Some("default")).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, id);
    }

    #[tokio::test]
    async fn restore_without_selection_refuses_and_lists() {
        let p: Arc<dyn BackupProvider> = Arc::new(StubProvider {
            kind: "stub2".into(),
        });
        provider::register_provider(Arc::clone(&p));

        // restore_one uses the DEFAULT store, so this asserts the *gate* logic
        // (no id, no approve_all): it must return AwaitingSelection, never Restored.
        let ctx = ctx();
        let res = restore_one("stub2", "default", None, false, &ctx)
            .await
            .unwrap();
        match res {
            BackupRestoreOutput::AwaitingSelection { message, .. } => {
                assert!(message.contains("--approve-all"));
                assert!(message.contains("--id"));
            }
            BackupRestoreOutput::Restored { .. } => panic!("must not restore without selection"),
        }
        provider::deregister_provider("stub2");
    }

    #[tokio::test]
    async fn run_unknown_kind_errors() {
        assert!(resolve_providers(Some("no-such-kind-xyz")).is_err());
    }

    #[test]
    fn run_without_kind_or_all_refuses() {
        // All-kinds is opt-in: neither --kind nor --all must refuse, not fan out.
        let err = match resolve_run_providers(None, false) {
            Ok(_) => panic!("expected a refusal when neither --kind nor --all is set"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("--kind"));
        assert!(err.contains("--all"));
        // --all opts in explicitly (empty registry here → empty set, no error).
        assert!(resolve_run_providers(None, true).is_ok());
    }

    #[test]
    fn builtin_providers_register_host_service_and_local_target() {
        register_builtin_providers();
        assert!(provider::provider("host").is_some());
        assert!(provider::provider("service").is_some());
        // Core owns exactly the built-in `local` target.
        let local = target::target("local").expect("local target registered");
        assert_eq!(local.title(), "Local filesystem");
        assert!(local.fits(&Placement::bare()), "local fits anywhere");
    }

    #[test]
    fn placement_is_bare_without_config() {
        // With no `backup/placement` config row (the unit-test env), placement
        // carries no labels — core detects nothing platform-specific itself.
        assert!(target::placement().labels.is_empty());
    }

    #[test]
    fn restore_output_tags_are_stable() {
        let awaiting = BackupRestoreOutput::AwaitingSelection {
            message: "m".into(),
            available: vec![],
        };
        let v = serde_json::to_value(&awaiting).unwrap();
        assert_eq!(v["status"], "awaitingSelection");

        let restored = BackupRestoreOutput::Restored {
            record: BackupRecord {
                system: String::new(),
                id: "20260101-000000".into(),
                kind: "host".into(),
                instance: "default".into(),
                created_ms: 1,
                path: "/p".into(),
                size_bytes: 0,
                file_count: 0,
                checksum: None,
                note: None,
                writer: None,
            },
        };
        let v = serde_json::to_value(&restored).unwrap();
        assert_eq!(v["status"], "restored");
        assert_eq!(v["record"]["kind"], "host");
    }

    // ── view enum: default + wire spelling ─────────────────────────────

    #[test]
    fn backup_detail_view_default_is_providers() {
        assert_eq!(BackupDetailView::default(), BackupDetailView::Providers);
        // camelCase wire spelling for both variants.
        assert_eq!(
            serde_json::to_string(&BackupDetailView::Providers).unwrap(),
            "\"providers\""
        );
        assert_eq!(
            serde_json::to_string(&BackupDetailView::Targets).unwrap(),
            "\"targets\""
        );
        // Args default the view to providers.
        let args = BackupDetailArgs::default();
        assert_eq!(args.view, BackupDetailView::Providers);
    }

    // ── serde output shapes (camelCase, skip_serializing_if, untagged) ──

    /// A restore addressed by id must never be routed by guesswork. These pin
    /// the refusals, because the failure mode is restoring onto a machine the
    /// operator did not mean.
    #[test]
    fn restore_routing_refuses_rather_than_guesses() {
        let src = include_str!("tools.rs");
        let f = src
            .split_once("async fn resolve_backup_holder(")
            .expect("resolver present")
            .1;
        let f = f.split_once("\n/// ").map_or(f, |(a, _)| a);

        // Ambiguity: ids are unique per (kind, instance) on ONE host, so two
        // systems can hold the same id.
        assert!(
            f.contains("many => anyhow::bail!"),
            "an id on several systems must be refused, not picked"
        );
        // Incompleteness: "not found" is a different claim when part of the
        // fleet was never reached.
        assert!(
            f.contains("could not be asked"),
            "a miss with unreachable systems must not be reported as absent"
        );
        // And the routed hop must terminate.
        let caller = src
            .split_once("async fn backup_restore(")
            .expect("tool present")
            .1;
        assert!(
            caller.contains("local_only: true"),
            "the routed restore must mark its hop, or it re-resolves forever"
        );
    }

    fn rec(id: &str, system: &str) -> BackupRecord {
        BackupRecord {
            id: id.into(),
            kind: "host".into(),
            instance: "default".into(),
            created_ms: 0,
            path: "/x".into(),
            size_bytes: 0,
            file_count: 0,
            checksum: None,
            note: None,
            system: system.into(),
            writer: None,
        }
    }

    #[test]
    fn a_merged_listing_is_newest_first_across_every_system() {
        // Paging must be applied over the MERGED set, not per system, or a
        // page is a page of whichever host replied first.
        let args = BackupListArgs::default();
        let out = finish_list(
            vec![
                rec("20260101-000000", "mossa"),
                rec("20260301-000000", ""),
                rec("20260201-000000", "corvo"),
            ],
            Vec::new(),
            &args,
        );
        let ids: Vec<&str> = out.backups.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["20260301-000000", "20260201-000000", "20260101-000000"]
        );
    }

    #[test]
    fn a_merged_listing_is_ordered_stably_when_stamps_collide() {
        // Two systems can take a backup in the same second. Without the
        // tie-break the order depends on which host answered first, so the
        // same command would page differently each run.
        let args = BackupListArgs::default();
        let out = finish_list(
            vec![
                rec("20260101-000000", "mossa"),
                rec("20260101-000000", "corvo"),
            ],
            Vec::new(),
            &args,
        );
        let systems: Vec<&str> = out.backups.iter().map(|b| b.system.as_str()).collect();
        assert_eq!(systems, vec!["corvo", "mossa"]);
    }

    #[test]
    fn an_unreachable_system_is_reported_on_the_listing_a_restore_selects_from() {
        // Silence here would be the dangerous case: the operator concludes a
        // backup does not exist when its host was simply never asked.
        let out = finish_list(
            vec![rec("20260101-000000", "")],
            vec!["mossa: unreachable".to_owned()],
            &BackupListArgs::default(),
        );
        assert_eq!(out.system_errors, vec!["mossa: unreachable"]);
        let json = serde_json::to_string(&out).unwrap();
        assert!(
            json.contains("systemErrors"),
            "incompleteness must reach the caller, not just the log: {json}"
        );
    }

    /// The fan-out dispatches `backup.detail` to every system. If the
    /// recipient fanned out in turn, one `orca backup detail` would become an
    /// exponential storm across the mesh. The internal `local_only` flag is
    /// what terminates it at one hop — this pins that it is SET on the
    /// outbound call and HONOURED on receipt.
    #[test]
    fn the_fan_out_cannot_recurse_across_the_mesh() {
        let src = include_str!("tools.rs");

        // Set on the wire.
        let sender = src
            .split_once("async fn exec_providers_at(")
            .expect("fan-out call present")
            .1
            .split_once("\nasync fn ")
            .map_or("", |(a, _)| a);
        assert!(
            sender.contains("local_only: true"),
            "the fan-out must mark its calls local_only, or every hop re-fans"
        );

        // Honoured on receipt: the local branch must be matched BEFORE the
        // fleet-wide one, or the guard never fires.
        let dispatch = src
            .split_once("async fn backup_detail(")
            .expect("tool present")
            .1;
        let local_at = dispatch
            .find("args.local_only")
            .expect("detail must branch on local_only");
        let fleet_at = dispatch
            .find("backup_providers_fleetwide")
            .expect("fleet path present");
        assert!(
            local_at < fleet_at,
            "the local_only arm must come first, else the guard is dead code"
        );
    }

    /// `local_only` is transport plumbing. An operator addresses resources by
    /// id and never selects a host, so it must not appear as a CLI flag.
    #[test]
    fn the_internal_flag_is_not_part_of_the_operator_surface() {
        let src = include_str!("tools.rs");
        let decl = src
            .split_once("pub local_only: bool")
            .expect("field present")
            .0;
        let attrs = decl.get(decl.len().saturating_sub(400)..).unwrap_or(decl);
        assert!(
            attrs.contains("#[arg(skip)]"),
            "local_only must be #[arg(skip)] — it is under-the-hood routing, not a flag"
        );
    }

    #[test]
    fn provider_info_serializes_camel_case() {
        let info = ProviderInfo {
            kind: "host".into(),
            title: "Host".into(),
            instances: vec!["default".into(), "kolvo".into()],
            system: String::new(),
        };
        let s = serde_json::to_string(&info).unwrap();
        assert_eq!(
            s,
            r#"{"kind":"host","title":"Host","instances":["default","kolvo"]}"#
        );
    }

    #[test]
    fn backup_detail_output_providers_is_untagged() {
        // The untagged enum must serialize as the bare ProvidersOutput shape —
        // no enum discriminant wrapper — so callers key on `providers`.
        let out = BackupDetailOutput::Providers(ProvidersOutput {
            system_errors: Vec::new(),
            providers: vec![ProviderInfo {
                system: String::new(),
                kind: "host".into(),
                title: "Host".into(),
                instances: vec![],
            }],
        });
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(
            s,
            r#"{"providers":[{"kind":"host","title":"Host","instances":[]}]}"#
        );
    }

    #[test]
    fn target_info_and_output_serialize_camel_case() {
        let info = TargetInfo {
            system: String::new(),
            kind: "local".into(),
            title: "Local filesystem".into(),
            fits_here: true,
            builtin: true,
            locations: vec![],
        };
        let s = serde_json::to_string(&info).unwrap();
        assert!(s.contains(r#""fitsHere":true"#));
        assert!(s.contains(r#""builtin":true"#));
        assert!(s.contains(r#""locations":[]"#));

        let out = TargetsOutput {
            system_errors: Vec::new(),
            registered: vec![info],
            configured: vec![BackupTargetRef::local()],
            placement: Placement::bare(),
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""registered":["#));
        assert!(s.contains(r#""configured":[{"kind":"local","name":"default"}]"#));
        assert!(s.contains(r#""placement":{"labels":[]}"#));
    }

    #[test]
    fn backup_error_omits_target_when_none() {
        let e = BackupError {
            system: String::new(),
            kind: "host".into(),
            instance: "default".into(),
            target: None,
            error: "boom".into(),
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(!s.contains("target"), "None target is skipped: {s}");

        let e = BackupError {
            system: String::new(),
            target: Some("local/default".into()),
            ..e
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""target":"local/default""#));
    }

    #[test]
    fn backup_run_output_default_is_empty() {
        let out = BackupRunOutput::default();
        assert!(out.produced.is_empty());
        assert!(out.targets.is_empty());
        assert!(out.errors.is_empty());
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(s, r#"{"produced":[],"targets":[],"errors":[]}"#);
    }

    #[test]
    fn backup_list_output_skips_absent_cursor_and_total() {
        let out = BackupListOutput {
            system_errors: Vec::new(),
            backups: vec![],
            next_cursor: None,
            total: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(s, r#"{"backups":[]}"#);

        let out = BackupListOutput {
            system_errors: Vec::new(),
            backups: vec![],
            next_cursor: Some("abc".into()),
            total: Some(3),
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""nextCursor":"abc""#));
        assert!(s.contains(r#""total":3"#));
    }

    #[test]
    fn collision_info_and_check_output_serialize_camel_case() {
        let ci = CollisionInfo {
            backing_key: "nfs://nas/b".into(),
            party_a: "kolvo:host/kolvo".into(),
            party_b: "mimir:host/mimir".into(),
            path_a: "hosts/x".into(),
            path_b: "hosts/x".into(),
            nested: false,
        };
        let s = serde_json::to_string(&ci).unwrap();
        assert!(s.contains(r#""backingKey":"nfs://nas/b""#));
        assert!(s.contains(r#""partyA":"kolvo:host/kolvo""#));
        assert!(s.contains(r#""nested":false"#));

        let empty = BackupCheckOutput::default();
        assert_eq!(
            serde_json::to_string(&empty).unwrap(),
            r#"{"collisions":[]}"#
        );
    }

    // ── run-args / restore-args parsing surface ────────────────────────

    #[test]
    fn run_args_all_defaults_false() {
        let args = BackupRunArgs::default();
        assert!(args.kind.is_none());
        assert!(args.instance.is_none());
        assert!(!args.all);
    }

    #[test]
    fn restore_args_default_instance_is_default_const() {
        // A restore with no explicit instance resolves to DEFAULT_INSTANCE.
        let args = BackupRestoreArgs::default();
        let instance = args.instance.as_deref().unwrap_or(DEFAULT_INSTANCE);
        assert_eq!(instance, "default");
        assert!(!args.approve_all);
    }

    // ── provider resolution branches ───────────────────────────────────

    #[test]
    fn resolve_providers_named_success_returns_one() {
        let kind = "resolve-one-stub";
        provider::register_provider(Arc::new(StubProvider { kind: kind.into() }));
        let got = resolve_providers(Some(kind)).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind(), kind);
        provider::deregister_provider(kind);
    }

    #[test]
    fn resolve_run_providers_named_kind_resolves_that_one() {
        let kind = "run-one-stub";
        provider::register_provider(Arc::new(StubProvider { kind: kind.into() }));
        // A named --kind resolves exactly that provider, --all irrelevant.
        let got = resolve_run_providers(Some(kind), false).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind(), kind);
        // An unknown --kind still errors even with --all set.
        assert!(resolve_run_providers(Some("no-such-run-kind"), true).is_err());
        provider::deregister_provider(kind);
    }

    // ── backup_providers listing tolerance ─────────────────────────────

    #[tokio::test]
    async fn backup_providers_maps_fields_and_tolerates_enum_failure() {
        let good = "listing-good-stub";
        provider::register_provider(Arc::new(StubProvider { kind: good.into() }));
        provider::register_provider(Arc::new(FailEnumProvider));

        let out = backup_providers_live().await;
        let g = out
            .providers
            .iter()
            .find(|p| p.kind == good)
            .expect("good provider listed");
        assert_eq!(g.instances, vec!["default".to_owned()]);

        // A provider whose enumeration fails shows NO instances rather than
        // failing the whole surface (log-and-continue tolerance).
        let f = out
            .providers
            .iter()
            .find(|p| p.kind == "failenum")
            .expect("failing provider still listed");
        assert!(f.instances.is_empty());

        provider::deregister_provider(good);
        provider::deregister_provider("failenum");
    }

    #[tokio::test]
    async fn backup_detail_providers_view_returns_providers_variant() {
        let res = backup_detail(
            BackupDetailArgs {
                local_only: false,
                view: BackupDetailView::Providers,
            },
            &ctx(),
        )
        .await
        .unwrap();
        assert!(matches!(res, BackupDetailOutput::Providers(_)));
    }

    // ── configured targets fallback ────────────────────────────────────

    #[test]
    fn configured_target_refs_defaults_to_local_without_config() {
        // With no `backup/targets` config row, the fleet falls back to the
        // always-available built-in local target.
        let refs = configured_target_refs();
        assert_eq!(refs.len(), 1);
        assert!(refs[0].is_local());
        assert_eq!(refs[0].name, "default");
    }

    #[test]
    fn resolve_target_retention_ignores_backup_tier_on_manual_run() {
        // A manual run has no per-backup override, so an unregistered target
        // kind resolves to the built-in default (keep 25, 1 GiB cap).
        let r = resolve_target_retention(&BackupTargetRef::local());
        assert_eq!(r, Retention::default());
        assert_eq!(r.keep_last, Some(25));
    }

    // ── additional fakes ───────────────────────────────────────────────

    /// A provider whose `backup` op always fails — models a capture that errored
    /// mid-run. The tool layer must abort the slot and record the failure.
    struct FailBackupProvider {
        kind: String,
    }
    impl BackupProvider for FailBackupProvider {
        fn kind(&self) -> &str {
            &self.kind
        }
        fn instances(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["default".into()])
        }
        fn backup<'a>(
            &'a self,
            _payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<provider::BackupOutcome>> {
            Box::pin(async move { anyhow::bail!("capture exploded") })
        }
        fn restore<'a>(
            &'a self,
            _payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<()>> {
            Box::pin(async move { Ok(()) })
        }
    }

    // ── run_backups: instance filter, backup-failure, and mixed fan-out ─

    #[tokio::test]
    async fn run_backups_honors_instance_filter() {
        // With an explicit instance filter, that instance is backed up verbatim
        // — the provider's own enumeration is bypassed.
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("b"));
        let providers: Vec<Arc<dyn BackupProvider>> =
            vec![Arc::new(StubProvider { kind: "flt".into() })];
        let out = run_backups(
            &store,
            &providers,
            Some("custom"),
            &Retention::default(),
            &ctx(),
        )
        .await;
        assert_eq!(out.produced.len(), 1);
        assert!(out.errors.is_empty());
        assert_eq!(out.produced[0].instance, "custom");
    }

    #[tokio::test]
    async fn run_backups_records_backup_failure_and_aborts_slot() {
        // A provider whose capture fails is recorded as an error, produces no
        // record, and leaves no committed backup behind (the slot is aborted).
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("b"));
        let providers: Vec<Arc<dyn BackupProvider>> = vec![Arc::new(FailBackupProvider {
            kind: "failbk".into(),
        })];
        let out = run_backups(&store, &providers, None, &Retention::default(), &ctx()).await;
        assert!(out.produced.is_empty());
        assert_eq!(out.errors.len(), 1);
        assert_eq!(out.errors[0].kind, "failbk");
        assert_eq!(out.errors[0].instance, "default");
        assert!(out.errors[0].error.contains("capture exploded"));
        // Nothing was committed, so listing sees no completed backup.
        assert!(
            store
                .list(Some("failbk"), Some("default"))
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn run_backups_mixed_providers_isolate_failures() {
        // A broken provider must not stop the others: one good record, one error.
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("b"));
        let providers: Vec<Arc<dyn BackupProvider>> = vec![
            Arc::new(StubProvider {
                kind: "mix-ok".into(),
            }),
            Arc::new(FailEnumProvider),
        ];
        let out = run_backups(&store, &providers, None, &Retention::default(), &ctx()).await;
        assert_eq!(out.produced.len(), 1);
        assert_eq!(out.produced[0].kind, "mix-ok");
        assert_eq!(out.errors.len(), 1);
        assert_eq!(out.errors[0].kind, "failenum");
    }

    #[tokio::test]
    async fn run_backups_prunes_to_retention_keep_last() {
        // Two runs of the same instance with keep_last=1 leaves exactly one
        // backup — the newest — after pruning.
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("b"));
        let providers: Vec<Arc<dyn BackupProvider>> = vec![Arc::new(StubProvider {
            kind: "prune-kind".into(),
        })];
        let keep_one = Retention::keep_last(1);
        run_backups(&store, &providers, None, &keep_one, &ctx()).await;
        // A second slot in the same second is disambiguated by the store.
        run_backups(&store, &providers, None, &keep_one, &ctx()).await;
        let listed = store.list(Some("prune-kind"), Some("default")).unwrap();
        assert_eq!(listed.len(), 1, "keep_last=1 prunes older backups");
    }

    // ── resolve_providers / resolve_run_providers: all-kinds branches ───

    #[test]
    fn resolve_providers_none_returns_all_registered() {
        let kind = "all-list-stub";
        provider::register_provider(Arc::new(StubProvider { kind: kind.into() }));
        let got = resolve_providers(None).unwrap();
        assert!(got.iter().any(|p| p.kind() == kind));
        provider::deregister_provider(kind);
    }

    #[test]
    fn resolve_run_providers_all_includes_registered_kind() {
        let kind = "all-run-stub";
        provider::register_provider(Arc::new(StubProvider { kind: kind.into() }));
        let got = resolve_run_providers(None, true).unwrap();
        assert!(got.iter().any(|p| p.kind() == kind));
        provider::deregister_provider(kind);
    }

    #[test]
    fn resolve_run_providers_refusal_lists_registered_kinds() {
        // The refusal names the registered kinds so a caller can choose one.
        let kind = "refusal-list-stub";
        provider::register_provider(Arc::new(StubProvider { kind: kind.into() }));
        let err = match resolve_run_providers(None, false) {
            Ok(_) => panic!("expected a refusal"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains(kind), "refusal enumerates kinds: {err}");
        provider::deregister_provider(kind);
    }

    // ── restore_one: error branches ────────────────────────────────────

    #[tokio::test]
    async fn restore_one_unknown_kind_errors() {
        // No provider for the kind → hard error before touching any store.
        let err = restore_one(
            "no-such-restore-kind",
            "default",
            Some("latest"),
            false,
            &ctx(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("no backup provider"));
    }

    #[tokio::test]
    async fn a_restore_forgets_the_listed_backups() {
        LOCAL_BACKUPS
            .refresh("restore-test", || async { Ok(Vec::new()) })
            .await;
        let restored = backup_restore(
            BackupRestoreArgs {
                kind: "no-such-restore-kind".into(),
                instance: None,
                id: Some("latest".into()),
                approve_all: false,
                local_only: true,
            },
            &ctx(),
        )
        .await;
        assert!(restored.is_err());
        assert!(LOCAL_BACKUPS.peek("restore-test").is_none());
    }

    #[tokio::test]
    async fn restore_one_missing_id_errors_with_no_match() {
        // A concrete id that no target holds yields a "no matching backup" error,
        // not a blind restore.
        let kind = "restore-missing-stub";
        provider::register_provider(Arc::new(StubProvider { kind: kind.into() }));
        let err = restore_one(kind, "default", Some("20200101-000000"), false, &ctx())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("no matching backup"), "got: {err}");
        provider::deregister_provider(kind);
    }

    // ── args parsing surface ───────────────────────────────────────────

    #[test]
    fn list_args_default_all_none() {
        let args = BackupListArgs::default();
        assert!(args.kind.is_none());
        assert!(args.instance.is_none());
        assert!(args.limit.is_none());
        assert!(args.cursor.is_none());
    }

    #[test]
    fn restore_args_explicit_id_and_approve_all_parse() {
        let args = BackupRestoreArgs {
            local_only: false,
            kind: "host".into(),
            instance: Some("kolvo".into()),
            id: Some("20260101-000000".into()),
            approve_all: true,
        };
        assert_eq!(args.instance.as_deref(), Some("kolvo"));
        assert_eq!(args.id.as_deref(), Some("20260101-000000"));
        assert!(args.approve_all);
    }

    // ── serde output shapes not already covered ────────────────────────

    #[test]
    fn awaiting_selection_serializes_message_and_available() {
        let out = BackupRestoreOutput::AwaitingSelection {
            message: "pick one".into(),
            available: vec![BackupRecord {
                system: String::new(),
                id: "20260101-000000".into(),
                kind: "host".into(),
                instance: "default".into(),
                created_ms: 1,
                path: "/p".into(),
                size_bytes: 0,
                file_count: 0,
                checksum: None,
                note: None,
                writer: None,
            }],
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""status":"awaitingSelection""#));
        assert!(s.contains(r#""message":"pick one""#));
        assert!(s.contains(r#""available":[{"#));
    }

    #[test]
    fn collision_info_nested_true_serializes() {
        let ci = CollisionInfo {
            backing_key: "nfs://nas/b".into(),
            party_a: "a".into(),
            party_b: "b".into(),
            path_a: "hosts".into(),
            path_b: "hosts/x".into(),
            nested: true,
        };
        let s = serde_json::to_string(&ci).unwrap();
        assert!(s.contains(r#""nested":true"#));
        assert!(s.contains(r#""pathB":"hosts/x""#));
    }

    #[test]
    fn providers_output_empty_serializes_as_empty_list() {
        let out = ProvidersOutput {
            providers: vec![],
            system_errors: Vec::new(),
        };
        assert_eq!(serde_json::to_string(&out).unwrap(), r#"{"providers":[]}"#);
    }

    #[test]
    fn provider_info_empty_instances_serializes() {
        let info = ProviderInfo {
            system: String::new(),
            kind: "k".into(),
            title: "K".into(),
            instances: vec![],
        };
        assert_eq!(
            serde_json::to_string(&info).unwrap(),
            r#"{"kind":"k","title":"K","instances":[]}"#
        );
    }

    // ── detail: targets view ───────────────────────────────────────────

    // ── DB-backed helpers: isolated thread-local sqlite ────────────────────
    //
    // `with_thread_db_path` scopes a private on-disk db to this test thread so
    // these never race the rest of the suite. `open_default` runs the core
    // schema; `apply_fragments` materialises the endpoint tables.

    fn with_db<F: FnOnce()>(name: &str, f: F) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        db::with_thread_db_path(&path, || {
            let conn = db::open_default().expect("open temp db");
            db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
            drop(conn);
            f();
        });
    }

    fn dest(kind: &str, instance: &str, backing: &str, subpath: &str) -> Destination {
        Destination {
            kind: kind.into(),
            instance: instance.into(),
            backing_key: backing.into(),
            subpath: subpath.into(),
            target: format!("{kind}/default"),
            shared: false,
        }
    }

    #[test]
    fn configured_target_refs_reads_a_set_config_row() {
        with_db("cfg_targets.db", || {
            // A well-formed backup/targets row overrides the local fallback.
            let json = r#"{"targets":[{"kind":"nfs","name":"nas"}]}"#;
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    json,
                    "h",
                )
            })
            .expect("set config row");

            let refs = configured_target_refs();
            assert_eq!(refs.len(), 1);
            assert_eq!(refs[0].kind, "nfs");
            assert_eq!(refs[0].name, "nas");
            assert!(!refs[0].is_local());
        });
    }

    #[test]
    fn configured_target_refs_falls_back_to_local_on_bad_shape() {
        with_db("cfg_targets_bad.db", || {
            // Valid JSON but the wrong shape for TargetsRow (targets is a string):
            // the parse fails, is logged, and the local fallback is used.
            let json = r#"{"targets":"not-an-array"}"#;
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    json,
                    "h",
                )
            })
            .expect("set config row");

            let refs = configured_target_refs();
            assert_eq!(refs.len(), 1);
            assert!(refs[0].is_local());
        });
    }

    #[test]
    fn persist_and_gather_destinations_round_trip() {
        with_db("dests.db", || {
            let owner = "kolvo";
            let dests = vec![
                dest("host", "kolvo", "nfs://nas/b", "hosts/kolvo"),
                dest("service", "abs", "nfs://nas/b", "services/abs"),
            ];
            persist_destinations(owner, &dests).expect("persist destinations");

            let gathered = gather_fleet_destinations().expect("gather destinations");
            assert_eq!(gathered.len(), 2);
            assert!(gathered.iter().all(|g| g.owner == owner));
            assert!(
                gathered
                    .iter()
                    .any(|g| g.dest.kind == "host" && g.dest.subpath == "hosts/kolvo")
            );
            assert!(
                gathered
                    .iter()
                    .any(|g| g.dest.kind == "service" && g.dest.subpath == "services/abs")
            );
        });
    }

    #[test]
    fn reconcile_collision_notifications_raises_then_clears() {
        use notifications::dismissable as notify;
        with_db("collisions.db", || {
            let collision = collision::Collision {
                backing_key: "nfs://nas/b".into(),
                party_a: "kolvo:host/kolvo".into(),
                party_b: "mimir:host/mimir".into(),
                path_a: "hosts/x".into(),
                path_b: "hosts/x".into(),
                nested: false,
            };
            let key = collision.key();

            // First pass: the collision is active → a notification is raised.
            reconcile_collision_notifications(std::slice::from_ref(&collision))
                .expect("reconcile raise");
            let active = notify::list(notify::ListFilter {
                state: Some(notify::State::Active),
                audience: None,
            })
            .expect("list active");
            let raised = active
                .iter()
                .find(|n| n.key == key)
                .expect("collision notification raised");
            assert_eq!(raised.source, "backup-collision");

            // Second pass: no collisions → the stale notification is dismissed.
            reconcile_collision_notifications(&[]).expect("reconcile clear");
            let still_active = notify::list(notify::ListFilter {
                state: Some(notify::State::Active),
                audience: None,
            })
            .expect("list active after clear");
            assert!(
                !still_active.iter().any(|n| n.key == key),
                "the resolved collision must be dismissed"
            );
        });
    }

    // ── target provider fake rooted at a real dir ──────────────────────
    //
    // Opens to a store beneath a fixed root so the same backups are visible
    // across repeated `open` calls (as list/restore need), and can advertise
    // locations or fail enumeration to exercise the tolerance paths.
    struct RootedTarget {
        kind: String,
        root: PathBuf,
        locations: Vec<TargetLocation>,
        fail_available: bool,
    }
    impl target::BackupTargetProvider for RootedTarget {
        fn kind(&self) -> &str {
            &self.kind
        }
        fn title(&self) -> &'static str {
            "Rooted test target"
        }
        fn open<'a>(
            &'a self,
            _name: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<BackupStore>> {
            let root = self.root.clone();
            Box::pin(async move { Ok(BackupStore::new(root)) })
        }
        fn available<'a>(
            &'a self,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<Vec<TargetLocation>>> {
            let fail = self.fail_available;
            let locs = self.locations.clone();
            Box::pin(async move {
                if fail {
                    anyhow::bail!("available() boom");
                }
                Ok(locs)
            })
        }
    }

    fn location(id: &str) -> TargetLocation {
        TargetLocation {
            id: id.into(),
            label: format!("loc {id}"),
            base_path: Some(format!("/mnt/{id}")),
            backing_key: format!("test://{id}"),
        }
    }

    #[tokio::test]
    async fn backup_targets_lists_registered_target_with_locations() {
        let kind = "rooted-locs";
        target::register_target(Arc::new(RootedTarget {
            kind: kind.into(),
            root: PathBuf::from("/tmp/unused"),
            locations: vec![location("nas")],
            fail_available: false,
        }));
        let out = backup_targets_live(&ctx()).await.unwrap();
        let ti = out
            .registered
            .iter()
            .find(|t| t.kind == kind)
            .expect("registered target listed");
        assert_eq!(ti.title, "Rooted test target");
        assert!(!ti.builtin, "a non-local kind is not builtin");
        assert!(ti.fits_here, "default fits() is true everywhere");
        assert_eq!(ti.locations.len(), 1);
        assert_eq!(ti.locations[0].id, "nas");
        target::deregister_target(kind);
    }

    #[tokio::test]
    async fn backup_targets_tolerates_available_failure() {
        let kind = "rooted-avail-fail";
        target::register_target(Arc::new(RootedTarget {
            kind: kind.into(),
            root: PathBuf::from("/tmp/unused"),
            locations: vec![location("x")],
            fail_available: true,
        }));
        let out = backup_targets_live(&ctx()).await.unwrap();
        let ti = out
            .registered
            .iter()
            .find(|t| t.kind == kind)
            .expect("target still listed despite available() error");
        assert!(
            ti.locations.is_empty(),
            "a failing available() yields no locations, not a failed surface"
        );
        target::deregister_target(kind);
    }

    /// A current-thread runtime so async helpers run on THIS thread — the one
    /// `with_db` scoped the thread-local db to. `#[tokio::test]` can't be used
    /// here: a nested `block_on` inside the sync `with_db` closure would panic.
    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread runtime")
    }

    #[test]
    fn open_configured_targets_opens_known_and_skips_unknown() {
        let kind = "open-known";
        let tmp = tempfile::tempdir().unwrap();
        target::register_target(Arc::new(RootedTarget {
            kind: kind.into(),
            root: tmp.path().to_path_buf(),
            locations: vec![],
            fail_available: false,
        }));
        with_db("open_targets.db", || {
            // Config names one registered kind and one that has no provider.
            let json = format!(
                r#"{{"targets":[{{"kind":"{kind}","name":"default"}},{{"kind":"missing-kind","name":"nas"}}]}}"#
            );
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    &json,
                    "h",
                )
            })
            .expect("set config row");
            let opened = rt().block_on(open_targets(&configured_target_refs(), &ctx(), false));
            assert_eq!(opened.len(), 1, "unknown kind is skipped, known is opened");
            assert_eq!(opened[0].0.kind, kind);
        });
        target::deregister_target(kind);
    }

    #[test]
    fn resolve_local_destinations_maps_targets_by_provider_instance() {
        let tkind = "rooted-dests";
        let pkind = "prov-dests";
        target::register_target(Arc::new(RootedTarget {
            kind: tkind.into(),
            root: PathBuf::from("/tmp/unused"),
            locations: vec![],
            fail_available: false,
        }));
        provider::register_provider(Arc::new(StubProvider { kind: pkind.into() }));
        with_db("resolve_dests.db", || {
            let json = format!(r#"{{"targets":[{{"kind":"{tkind}","name":"default"}}]}}"#);
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    &json,
                    "h",
                )
            })
            .expect("set config row");
            let dests = rt().block_on(resolve_local_destinations(&ctx()));
            let d = dests
                .iter()
                .find(|d| d.kind == pkind)
                .expect("provider instance mapped to a destination");
            // default backing_key is `<kind>://<name>`; subpath is the provider layout.
            assert_eq!(d.backing_key, format!("{tkind}://default"));
            assert_eq!(d.instance, "default");
            assert_eq!(d.subpath, format!("{pkind}/default"));
            assert_eq!(d.target, format!("{tkind}/default"));
        });
        target::deregister_target(tkind);
        provider::deregister_provider(pkind);
    }

    #[test]
    fn restore_one_restores_latest_from_configured_target() {
        let tkind = "rooted-restore";
        let pkind = "prov-restore";
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("store");
        target::register_target(Arc::new(RootedTarget {
            kind: tkind.into(),
            root: root.clone(),
            locations: vec![],
            fail_available: false,
        }));
        provider::register_provider(Arc::new(StubProvider { kind: pkind.into() }));
        with_db("restore_success.db", || {
            let json = format!(r#"{{"targets":[{{"kind":"{tkind}","name":"default"}}]}}"#);
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    &json,
                    "h",
                )
            })
            .expect("set config row");
            // Seed one real backup into the same store the target opens.
            let store = BackupStore::new(root.clone());
            let providers: Vec<Arc<dyn BackupProvider>> =
                vec![Arc::new(StubProvider { kind: pkind.into() })];
            let out = rt().block_on(run_backups(
                &store,
                &providers,
                None,
                &Retention::default(),
                &ctx(),
            ));
            assert_eq!(out.produced.len(), 1);
            let seeded = out.produced[0].id.clone();

            // approve_all restores the latest across configured targets.
            let res = rt()
                .block_on(restore_one(pkind, "default", None, true, &ctx()))
                .expect("restore succeeds");
            match res {
                BackupRestoreOutput::Restored { record } => {
                    assert_eq!(record.kind, pkind);
                    assert_eq!(record.id, seeded);
                }
                BackupRestoreOutput::AwaitingSelection { .. } => {
                    panic!("approve_all must restore, not await")
                }
            }
        });
        target::deregister_target(tkind);
        provider::deregister_provider(pkind);
    }

    #[tokio::test]
    async fn backup_detail_targets_view_returns_targets_variant() {
        let res = backup_detail(
            BackupDetailArgs {
                local_only: false,
                view: BackupDetailView::Targets,
            },
            &ctx(),
        )
        .await
        .unwrap();
        assert!(matches!(res, BackupDetailOutput::Targets(_)));
    }

    // ── backup.run tool body: fan out to a configured target end-to-end ────

    #[test]
    fn backup_run_writes_to_configured_target_and_labels_it() {
        // Drive the `backup.run` tool body (not just run_backups): it resolves the
        // named provider, opens the one configured target, captures a backup,
        // labels the run with the target, and runs the best-effort collision
        // check — all without aborting. A named --kind keeps it deterministic
        // regardless of what else is in the process-global provider registry.
        let tkind = "run-tool-tgt";
        let pkind = "run-tool-prov";
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("store");
        target::register_target(Arc::new(RootedTarget {
            kind: tkind.into(),
            root: root.clone(),
            locations: vec![],
            fail_available: false,
        }));
        provider::register_provider(Arc::new(StubProvider { kind: pkind.into() }));
        with_db("backup_run_tool.db", || {
            let json = format!(r#"{{"targets":[{{"kind":"{tkind}","name":"default"}}]}}"#);
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    &json,
                    "h",
                )
            })
            .expect("set config row");

            let out = rt()
                .block_on(backup_run(
                    BackupRunArgs {
                        local_only: false,
                        kind: Some(pkind.into()),
                        instance: None,
                        all: false,
                    },
                    &ctx(),
                ))
                .expect("backup_run succeeds");

            assert_eq!(out.produced.len(), 1, "one instance captured");
            assert_eq!(out.produced[0].kind, pkind);
            assert_eq!(out.produced[0].instance, "default");
            assert_eq!(
                out.targets,
                vec![format!("{tkind}/default")],
                "the run is labeled with the configured target"
            );
            assert!(out.errors.is_empty(), "unexpected errors: {:?}", out.errors);
            // The backup really landed in the target's on-disk store.
            let store = BackupStore::new(root.clone());
            assert_eq!(
                store.list(Some(pkind), Some("default")).unwrap().len(),
                1,
                "the committed backup is listable in the target store"
            );
        });
        target::deregister_target(tkind);
        provider::deregister_provider(pkind);
    }

    /// Records every `exec` call and reports one peer, so a test can assert
    /// whether `backup.run` fanned out to the mesh or stayed single-host.
    struct RecordingRemoteExec(Mutex<Vec<String>>);

    #[async_trait::async_trait]
    impl contract::RemoteExec for RecordingRemoteExec {
        async fn peers(&self) -> anyhow::Result<Vec<contract::PeerRef>> {
            Ok(vec![contract::PeerRef {
                id: "peer-a".into(),
                name: "peer-a".into(),
                is_local: false,
            }])
        }

        #[expect(clippy::disallowed_types, reason = "RemoteExec carries wire JSON")]
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            _args: serde_json::Value,
            _origin: contract::CallOrigin,
        ) -> anyhow::Result<serde_json::Value> {
            self.0.lock().unwrap().push(format!("{peer}:{tool}"));
            serde_json::to_value(BackupRunOutput::default()).map_err(Into::into)
        }
    }

    #[tokio::test]
    async fn backup_run_already_routed_to_a_peer_does_not_refan_the_mesh() {
        // A plain top-level call with no peer still fans out to the mesh.
        let rec = Arc::new(RecordingRemoteExec(Mutex::new(Vec::new())));
        let mut top_level = ctx();
        top_level.register_service::<Arc<dyn contract::RemoteExec>>(
            Arc::<RecordingRemoteExec>::clone(&rec),
        );
        backup_run(
            BackupRunArgs {
                local_only: false,
                kind: None,
                instance: None,
                all: true,
            },
            &top_level,
        )
        .await
        .unwrap();
        assert_eq!(*rec.0.lock().unwrap(), vec!["peer-a:backup.run"]);

        // The same call, but having already arrived via the mesh (RelayingPeer
        // set), must terminate here instead of re-broadcasting from peer-a.
        rec.0.lock().unwrap().clear();
        let mut relayed = ctx();
        relayed.register_service::<Arc<dyn contract::RemoteExec>>(
            Arc::<RecordingRemoteExec>::clone(&rec),
        );
        relayed.register_service(mesh::RelayingPeer("caller-host".into()));
        backup_run(
            BackupRunArgs {
                local_only: false,
                kind: None,
                instance: None,
                all: true,
            },
            &relayed,
        )
        .await
        .unwrap();
        assert!(
            rec.0.lock().unwrap().is_empty(),
            "a relayed call must not fan out again"
        );
    }

    // ── backup.check tool body: a real fleet-wide collision is mapped out ──

    #[test]
    fn backup_check_maps_a_detected_collision() {
        // A DIFFERENT owner already writes the exact backing+sub-path this host
        // resolves to. `backup.check` must re-publish our destinations, union the
        // fleet's, detect the same-folder clash, and map it into the output.
        let tkind = "chk-tool-tgt";
        let pkind = "chk-tool-prov";
        target::register_target(Arc::new(RootedTarget {
            kind: tkind.into(),
            root: PathBuf::from("/tmp/unused-chk"),
            locations: vec![],
            fail_available: false,
        }));
        provider::register_provider(Arc::new(StubProvider { kind: pkind.into() }));
        with_db("backup_check_collision.db", || {
            let json = format!(r#"{{"targets":[{{"kind":"{tkind}","name":"default"}}]}}"#);
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::set(
                    conn,
                    "h",
                    db::config_store::RowKey {
                        host_owner: "h",
                        noun: "backup",
                        name: "targets",
                    },
                    &json,
                    "h",
                )
            })
            .expect("set config row");

            // What THIS host resolves for the stub provider on the configured target.
            let local = rt().block_on(resolve_local_destinations(&ctx()));
            let mine = local
                .iter()
                .find(|d| d.kind == pkind)
                .expect("stub provider resolves a destination")
                .clone();

            // A foreign peer already claims the identical destination → collision.
            persist_destinations("foreign-peer-xyz", std::slice::from_ref(&mine))
                .expect("persist foreign destination");

            let out = rt()
                .block_on(backup_check(BackupCheckArgs {}, &ctx()))
                .expect("backup_check succeeds");

            let hit = out
                .collisions
                .iter()
                .find(|c| c.backing_key == mine.backing_key)
                .expect("the same-folder collision is reported");
            assert_eq!(hit.path_a, mine.subpath);
            assert_eq!(hit.path_b, mine.subpath);
            assert!(!hit.nested, "identical paths collide, not nest: {hit:?}");
        });
        target::deregister_target(tkind);
        provider::deregister_provider(pkind);
    }

    // ── host-scoped targets, kind binding, unchanged, sync ─────────────

    fn set_targets(json: &str) {
        db::pool::with_pooled_or_open(|conn| {
            db::config_store::set(
                conn,
                "h",
                db::config_store::RowKey {
                    host_owner: "h",
                    noun: "backup",
                    name: "targets",
                },
                json,
                "h",
            )
        })
        .expect("set config row");
    }

    #[test]
    fn another_hosts_target_row_is_never_used() {
        with_db("replica_targets.db", || {
            db::pool::with_pooled_or_open(|conn| {
                db::config_store::upsert_mesh_row(
                    conn,
                    db::config_store::RowKey {
                        host_owner: "brisk",
                        noun: "backup",
                        name: "targets",
                    },
                    db::config_store::MeshRowUpdate {
                        payload_json: r#"{"targets":[{"kind":"smb","name":"saves"}]}"#,
                        updated_at: "2026-01-01T00:00:00Z",
                        updated_by: "brisk",
                        is_replica: true,
                        uuidv7: "",
                    },
                )
            })
            .expect("seed replica");
            let refs = configured_target_refs();
            assert_eq!(refs, vec![BackupTargetRef::local()], "replica ignored");
        });
    }

    /// A syncable provider recording each restore and backing up `data.txt`, or
    /// reporting unchanged.
    struct SyncStub {
        kind: String,
        unchanged: bool,
        syncable: bool,
        restored: Arc<Mutex<Vec<String>>>,
    }
    impl BackupProvider for SyncStub {
        fn kind(&self) -> &str {
            &self.kind
        }
        fn syncable(&self) -> bool {
            self.syncable
        }
        fn instances(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["local-game".into()])
        }
        fn backup<'a>(
            &'a self,
            payload_dir: &'a Path,
            _instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<provider::BackupOutcome>> {
            Box::pin(async move {
                if self.unchanged {
                    return Ok(provider::BackupOutcome::unchanged(None));
                }
                std::fs::write(payload_dir.join("data.txt"), b"save")?;
                Ok(provider::BackupOutcome::default())
            })
        }
        fn restore<'a>(
            &'a self,
            payload_dir: &'a Path,
            instance: &'a str,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, anyhow::Result<()>> {
            Box::pin(async move {
                assert!(
                    payload_dir.join("data.txt").exists(),
                    "payload is the real slot"
                );
                self.restored.lock().unwrap().push(instance.to_owned());
                Ok(())
            })
        }
    }

    fn sync_stub(kind: &str, unchanged: bool) -> (Arc<SyncStub>, Arc<Mutex<Vec<String>>>) {
        let restored = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(SyncStub {
                kind: kind.into(),
                unchanged,
                syncable: true,
                restored: Arc::clone(&restored),
            }),
            restored,
        )
    }

    /// Plant a committed backup written by another host into `root`.
    fn plant_foreign(root: &Path, kind: &str, instance: &str, id: &str) -> BackupRecord {
        let slot = root.join(kind).join(instance).join(id);
        std::fs::create_dir_all(slot.join("payload")).unwrap();
        std::fs::write(slot.join("payload/data.txt"), b"theirs").unwrap();
        let rec = BackupRecord {
            id: id.into(),
            kind: kind.into(),
            instance: instance.into(),
            created_ms: 1,
            path: "payload".into(),
            size_bytes: 6,
            file_count: 1,
            checksum: None,
            note: None,
            system: String::new(),
            writer: Some(BackupWriter {
                host: "other-host".into(),
                machine_id: "other-machine".into(),
            }),
        };
        std::fs::write(
            slot.join("manifest.json"),
            serde_json::to_string(&rec).unwrap(),
        )
        .unwrap();
        rec
    }

    #[tokio::test]
    async fn an_unchanged_backup_commits_nothing_and_skips_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BackupStore::new(tmp.path().join("b"));
        let old = store
            .new_slot(
                &["unch-kind".into(), "local-game".into()],
                "unch-kind",
                "local-game",
            )
            .unwrap();
        std::fs::write(old.payload_dir().join("f"), b"x").unwrap();
        old.commit(None, None).unwrap();
        let (p, _) = sync_stub("unch-kind", true);
        let providers: Vec<Arc<dyn BackupProvider>> = vec![p];
        let out = run_backups(&store, &providers, None, &Retention::keep_last(0), &ctx()).await;
        assert!(out.produced.is_empty());
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(out.unchanged.len(), 1);
        assert_eq!(out.unchanged[0].instance, "local-game");
        assert_eq!(
            store.list(Some("unch-kind"), None).unwrap().len(),
            1,
            "no new slot, and keep_last(0) was not applied"
        );
        let leftovers =
            std::fs::read_dir(tmp.path().join("b/unch-kind/local-game")).map_or(0, Iterator::count);
        assert_eq!(leftovers, 1, "the discarded slot is gone");
    }

    #[test]
    fn a_kind_bound_to_a_shared_target_lands_only_there() {
        let (unbound, pool) = ("bind-unbound", "bind-pool");
        let pkind = "bind-saves";
        let hkind = "bind-hostlike";
        let tmp = tempfile::tempdir().unwrap();
        for (k, dir) in [(unbound, "u"), (pool, "p")] {
            target::register_target(Arc::new(RootedTarget {
                kind: k.into(),
                root: tmp.path().join(dir),
                locations: vec![],
                fail_available: false,
            }));
        }
        let (saves, _) = sync_stub(pkind, false);
        provider::register_provider(saves);
        provider::register_provider(Arc::new(StubProvider { kind: hkind.into() }));
        with_db("bind.db", || {
            set_targets(&format!(
                r#"{{"targets":[{{"kind":"{unbound}","name":"default"}},
                    {{"kind":"{pool}","name":"default","kinds":["{pkind}"],"shared":true}}]}}"#
            ));
            for k in [pkind, hkind] {
                rt().block_on(backup_run(
                    BackupRunArgs {
                        local_only: true,
                        kind: Some(k.into()),
                        instance: None,
                        all: false,
                    },
                    &ctx(),
                ))
                .expect("run");
            }
            let u = BackupStore::new(tmp.path().join("u"));
            let p = BackupStore::new(tmp.path().join("p"));
            assert!(
                u.list(Some(pkind), None).unwrap().is_empty(),
                "claimed kind skips unbound"
            );
            assert_eq!(u.list(Some(hkind), None).unwrap().len(), 1);
            assert!(
                p.list(Some(hkind), None).unwrap().is_empty(),
                "pool takes only listed kinds"
            );
            let pooled = p.list(Some(pkind), None).unwrap();
            assert_eq!(pooled.len(), 1);
            let host = system::host_identity::hostname().to_ascii_lowercase();
            assert!(
                pooled[0].id.contains(
                    host.split(|c: char| !c.is_ascii_alphanumeric())
                        .next()
                        .unwrap()
                ),
                "shared slot ids carry the writer: {}",
                pooled[0].id
            );

            let dests = rt().block_on(resolve_local_destinations(&ctx()));
            let d = dests
                .iter()
                .find(|d| d.kind == pkind)
                .expect("pool destination");
            assert!(d.shared);
            assert_eq!(d.target, format!("{pool}/default"));
            assert!(
                !dests
                    .iter()
                    .any(|d| d.kind == pkind && d.target.starts_with(unbound))
            );
        });
        target::deregister_target(unbound);
        target::deregister_target(pool);
        provider::deregister_provider(pkind);
        provider::deregister_provider(hkind);
    }

    #[test]
    fn sync_refuses_host_and_kinds_that_do_not_opt_in() {
        let err = sync_provider("host")
            .err()
            .expect("host refused")
            .to_string();
        assert!(err.contains("never synced"), "{err}");
        let kind = "sync-not-opted";
        let restored = Arc::new(Mutex::new(Vec::new()));
        provider::register_provider(Arc::new(SyncStub {
            kind: kind.into(),
            unchanged: false,
            syncable: false,
            restored,
        }));
        let err = sync_provider(kind).err().expect("refused").to_string();
        assert!(err.contains("syncable"), "{err}");
        provider::deregister_provider(kind);
        assert!(sync_provider("no-such-sync-kind").is_err());
    }

    #[test]
    fn sync_restores_a_foreign_newest_backup_then_backs_up() {
        let tkind = "sync-pool";
        let pkind = "sync-saves";
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("pool");
        target::register_target(Arc::new(RootedTarget {
            kind: tkind.into(),
            root: root.clone(),
            locations: vec![],
            fail_available: false,
        }));
        let (p, restored) = sync_stub(pkind, false);
        provider::register_provider(p);
        // A game only the other host has ever backed up.
        let theirs = plant_foreign(&root, pkind, "their-game", "20200101-000000-other-host");
        with_db("sync.db", || {
            set_targets(&format!(
                r#"{{"targets":[{{"kind":"{tkind}","name":"default","kinds":["{pkind}"],"shared":true}}]}}"#
            ));
            let out = rt()
                .block_on(backup_sync(
                    BackupSyncArgs {
                        kind: pkind.into(),
                        instance: None,
                    },
                    &ctx(),
                ))
                .expect("sync");
            assert_eq!(out.targets, vec![format!("{tkind}/default")]);
            let names: Vec<&str> = out.instances.iter().map(|i| i.instance.as_str()).collect();
            assert_eq!(names, vec!["local-game", "their-game"], "advertised ∪ pool");

            let their = &out.instances[1];
            assert_eq!(
                their.restored.as_ref().map(|r| r.id.as_str()),
                Some(theirs.id.as_str())
            );
            assert_eq!(their.produced.len(), 1, "then backed up here");
            let local = &out.instances[0];
            assert!(
                local.restored.is_none(),
                "nothing to pull for a local-only game"
            );
            assert_eq!(local.produced.len(), 1);
            assert_eq!(*restored.lock().unwrap(), vec!["their-game".to_owned()]);

            // Our own backup is now the newest: a second sync must not restore it.
            let again = rt()
                .block_on(backup_sync(
                    BackupSyncArgs {
                        kind: pkind.into(),
                        instance: Some("their-game".into()),
                    },
                    &ctx(),
                ))
                .expect("second sync");
            assert!(
                again.instances[0].restored.is_none(),
                "own backup never restored"
            );
            assert_eq!(restored.lock().unwrap().len(), 1);
        });
        target::deregister_target(tkind);
        provider::deregister_provider(pkind);
    }

    #[test]
    fn the_same_shared_backup_seen_by_several_systems_has_one_holder() {
        let writer = |h: &str| {
            Some(BackupWriter {
                host: h.into(),
                machine_id: format!("{h}-id"),
            })
        };
        let mut on_eskar = rec("20260101-000000-brisk", "eskar");
        on_eskar.writer = writer("brisk");
        let mut on_local = rec("20260101-000000-brisk", "");
        on_local.writer = writer("brisk");
        assert_eq!(
            backup_holders(&[&on_eskar, &on_local]),
            vec![String::new()],
            "local wins"
        );
        let mut on_mossa = rec("20260101-000000-brisk", "mossa");
        on_mossa.writer = writer("brisk");
        assert_eq!(
            backup_holders(&[&on_eskar, &on_mossa]),
            vec!["eskar".to_owned()]
        );

        // Different writers, or no writer, stay ambiguous.
        let mut by_other = rec("20260101-000000", "mossa");
        by_other.writer = writer("other");
        let mut by_brisk = rec("20260101-000000", "corvo");
        by_brisk.writer = writer("brisk");
        assert_eq!(backup_holders(&[&by_other, &by_brisk]).len(), 2);
        let (unsigned_mossa, unsigned_corvo) = (rec("x", "mossa"), rec("x", "corvo"));
        assert_eq!(backup_holders(&[&unsigned_mossa, &unsigned_corvo]).len(), 2);
    }
}
