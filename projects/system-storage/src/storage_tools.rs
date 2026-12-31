use plugin_toolkit::storage::{self, MountOutcome, StorageCapability, StorageProvider};
use utils::id::Id;

use system::system_id::SystemId;

#[orca::object(
    description = "A reference to another table's row — a field that points at `<table>.id` carries the id nested under the table's name, never a bare `shareId`/`hostId` ([[no-top-level-urls-use-addresses-array]] sibling: reference-object rule)."
)]
pub struct MountRef {
    pub id: String,
}

#[orca::object(
    description = "A `mounts` placement projected for the API: the true PK `id`, the per-host `name` label, and `share` / `host` as nested id references."
)]
pub struct MountView {
    pub id: String,
    pub name: String,
    pub share: MountRef,
    pub host: MountRef,
    pub target: String,
    #[orca(skip_if_none)]
    pub remount_policy: Option<storage::RemountPolicy>,
    #[orca(
        description = "Last-known liveness, written by the convergence tick — the STORED value, never a live probe (the read path takes no fan-out)."
    )]
    pub health: storage::MountHealth,
    #[orca(
        description = "The share's canonical routes (failover candidates), each annotated with this placement's live state. **The route self-annotates `active`** — there is no separate `activeRoute` scalar. Derived read-only from the joined share; a placement owns no routes of its own. Empty if the share is gone."
    )]
    pub routes: Vec<MountRoute>,
    #[orca(
        description = "Whether the convergence tick observed more than one mount stacked at this target (an anomaly: the write path blocks it, a reconcile tolerates and surfaces it here). More than one `active` route implies the same."
    )]
    pub multi_mounted: bool,
    pub enabled: bool,
}

#[orca::object(
    omit_empty,
    description = "One of a share's canonical routes, projected onto a placement with its live state. The addressing fields (`kind`/`value`/`port`/`path`/`enabled`) come from `shares.routes`; `active` is this host's tick-observed reality for the route currently mounted at the target."
)]
pub struct MountRoute {
    pub kind: String,
    pub value: String,
    pub port: Option<u16>,
    pub path: Option<String>,
    pub enabled: bool,
    #[orca(
        description = "Present only when THIS route is the source currently mounted at the target, carrying what the tick observed on it."
    )]
    pub active: Option<ActiveRouteState>,
}

#[orca::object(omit_empty, eq)]
pub struct ActiveRouteState {
    #[orca(
        description = "Comma-joined live `-o` option tokens the kernel reports (the STORED value the tick observed, so an operator sees hard-vs-soft per host without SSHing in)."
    )]
    pub options: Option<String>,
    #[orca(
        description = "Whether the live options diverge from the share's rendered options (\"has this host drifted, still `hard`?\")."
    )]
    pub drift: bool,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct StorageListArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[orca::object(no_clone)]
pub struct StorageListOutput {
    pub providers: Vec<StorageProvider>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none, description = "Total providers across all pages.")]
    pub total: Option<u64>,
}

#[orca::object(no_clone)]
pub struct StorageBackendError {
    pub provider: String,
    pub error: String,
}

#[orca::object(args, no_clone, no_default)]
pub struct StorageReplicationDetailArgs {
    #[arg(long)]
    #[orca(description = "The relationship's role label (the `replications` PK).")]
    #[arg(help = "The relationship's role label (the `replications` PK)")]
    pub name: String,
}

#[orca::object(omit_empty, no_clone)]
pub struct StorageReplicationDetailOutput {
    #[orca(
        description = "The relationship config row — provider/folder, mode, members and routes."
    )]
    pub relationship: crate::replication::ReplicationEntry,
    #[orca(
        description = "Observed sync health with per-member detail, resolved on read. `None` = unknown (no provider registered, or the relationship's provider has no adapter loaded)."
    )]
    pub status: Option<storage::ReplicationStatus>,
}

pub async fn audit_relationship(
    row: &crate::replication::ReplicationRow,
) -> anyhow::Result<storage::ReplicationAudit> {
    let mode = row.replication_mode()?;
    let members = row.replication_members();
    let status = storage::resolve_replication_status(&row.provider, &row.folder, &members).await;
    Ok(storage::audit_replication(&mode, &members, status))
}

pub async fn audit_replication_id(id: &str) -> anyhow::Result<storage::ReplicationAudit> {
    let row = crate::replication::endpoint_db::list()?
        .into_iter()
        .find(|r| r.id == id || r.name == id)
        .ok_or_else(|| plugin_toolkit::runtime::missing_row_error("storage.replication", id))?;
    audit_relationship(&row).await
}

pub async fn replication_audit_for_path(
    path: &std::path::Path,
) -> anyhow::Result<Option<storage::ReplicationAudit>> {
    let desired = crate::mount_converge::desired_for_host(system::host_identity::machine_id())?;
    let covering = desired
        .iter()
        .filter(|d| path.starts_with(&d.target))
        .max_by_key(|d| d.target.len());
    match covering.and_then(|d| d.replication.as_deref()) {
        Some(id) => Ok(Some(audit_replication_id(id).await?)),
        None => Ok(None),
    }
}

pub const REPLICATION_AUDIT: &str = contract::diagnostics::audits::STORAGE_REPLICATION;

fn replication_findings()
-> utils::BoxFuture<'static, anyhow::Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async {
        let mut out = Vec::new();
        for row in crate::replication::endpoint_db::list()? {
            let audit = audit_relationship(&row).await?;
            if audit.passed {
                continue;
            }
            let details: Vec<&str> = audit.findings.iter().map(|f| f.detail.as_str()).collect();
            out.push(contract::diagnostics::finding(
                REPLICATION_AUDIT,
                row.name.clone(),
                contract::diagnostics::Severity::Warn,
                format!("replication {} is out of its declared mode", row.name),
                details.join("; "),
            ));
        }
        Ok(out)
    })
}

pub fn register_audit() {
    contract::diagnostics::register_audit(REPLICATION_AUDIT, replication_findings);
}

#[orca::object(args, no_clone, no_default)]
pub struct StorageReplicationRepairArgs {
    #[arg(long)]
    #[orca(description = "The relationship's role label (the `replications` PK).")]
    pub name: String,
    #[arg(long, value_enum)]
    #[orca(
        description = "`rescan` rescans the folder on every member; `clear_errors` retries failed pulls and clears the errors list; `recreate_path` creates the folder path where it is missing."
    )]
    pub action: StorageReplicationRepairAction,
}

#[orca::object(args, copy, eq, rename_all = "snake_case")]
pub enum StorageReplicationRepairAction {
    Rescan,
    ClearErrors,
    RecreatePath,
}

impl From<StorageReplicationRepairAction> for storage::RepairAction {
    fn from(a: StorageReplicationRepairAction) -> Self {
        match a {
            StorageReplicationRepairAction::Rescan => Self::Rescan,
            StorageReplicationRepairAction::ClearErrors => Self::ClearErrors,
            StorageReplicationRepairAction::RecreatePath => Self::RecreatePath,
        }
    }
}

#[orca::object(omit_empty, no_clone)]
pub struct StorageReplicationChangeOutput {
    #[orca(description = "What the provider changed. Absent on a dry run.")]
    pub change: Option<storage::ReplicationChange>,
    #[orca(description = "The audit after the change (before it, on a dry run).")]
    pub audit: storage::ReplicationAudit,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct StorageExportsArgs {
    #[arg(long)]
    #[orca(
        description = "Restrict enumeration to a single backend by provider name. Empty = all backends that advertise the `exports` capability."
    )]
    pub provider: Option<String>,
}

#[orca::object(
    no_clone,
    description = "An export a host serves, tagged with the backend that publishes it. Flat projection of [`plugin_toolkit::storage::ExportEntry`]."
)]
pub struct ExportRow {
    pub provider: String,
    pub path: String,
    pub allowed_clients: Vec<String>,
    pub options: Vec<String>,
    pub fsid: Option<String>,
}

#[orca::object(no_clone)]
pub struct StorageExportsOutput {
    pub exports: Vec<ExportRow>,
    #[orca(
        description = "Per-backend enumeration errors (non-fatal), keyed by provider name, so a single unreachable backend doesn't blank the whole listing."
    )]
    pub errors: Vec<StorageBackendError>,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct StorageExportUpdateArgs {
    #[arg(long)]
    pub provider: String,
    #[arg(long)]
    pub path: String,
    #[arg(long = "client", required = true)]
    pub clients: Vec<String>,
    #[arg(long = "option", value_delimiter = ',')]
    pub options: Vec<String>,
    #[arg(long)]
    pub fsid: Option<String>,
    #[arg(long)]
    #[orca(
        description = "DANGEROUS: permits `no_root_squash`, `insecure`, `no_all_squash`, fsid `0`/`root` and clients wider than /24 (v4) or /64 (v6)."
    )]
    pub allow_unsafe: bool,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct StorageExportDeleteArgs {
    #[arg(long)]
    pub provider: String,
    #[arg(long)]
    pub path: String,
}

#[orca::object(no_clone)]
pub struct StorageExportWriteOutput {
    pub provider: String,
    pub path: String,
    pub dry_run: bool,
    pub before: Option<ExportRow>,
    pub after: Option<ExportRow>,
}

#[orca::object(no_clone)]
pub struct StorageMountOutput {
    #[orca(description = "Number of enabled network-share mounts rendered into the autofs map.")]
    pub rendered: usize,
    #[orca(
        description = "Config files that changed this run (the drift set). Empty = host already matched the declared store."
    )]
    pub changed: Vec<String>,
    #[orca(description = "Whether autofs was reloaded (only when something changed).")]
    pub reloaded: bool,
    #[orca(description = "Mountpoints accessed to force an immediate mount (when `trigger`).")]
    pub triggered: Vec<String>,
    #[orca(
        description = "Userspace-process (object-store/FUSE) mounts brought up this run, via the owning backend's helper process rather than autofs."
    )]
    pub userspace_mounted: Vec<String>,
    #[orca(description = "Userspace-process mounts torn down this run (disabled rows).")]
    pub userspace_unmounted: Vec<String>,
    #[orca(description = "Non-fatal errors during apply/trigger.")]
    pub errors: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct MergedRecover {
    pub recovered: Vec<String>,
    pub still_stale: Vec<String>,
    pub healthy: Vec<String>,
    pub remounted: Vec<String>,
    pub still_missing: Vec<String>,
    pub errors: Vec<String>,
    pub no_stale_found: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub backend_calls: Vec<(String, Vec<String>)>,
    pub fallback_targets: Vec<String>,
}

pub fn plan_recovery<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
    is_recover_capable: impl Fn(&str) -> bool,
) -> RecoveryPlan {
    use std::collections::BTreeMap;

    let mut by_backend: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (backend, target) in entries {
        by_backend
            .entry(backend.to_owned())
            .or_default()
            .push(target.to_owned());
    }

    let mut plan = RecoveryPlan::default();
    for (name, targets) in by_backend {
        if is_recover_capable(&name) {
            plan.backend_calls.push((name, targets));
        } else {
            plan.fallback_targets.extend(targets);
        }
    }
    plan
}

fn backend_recover_capable(name: &str) -> bool {
    storage::backend(name)
        .is_some_and(|b| b.capabilities().contains(&StorageCapability::RecoverStale))
}

pub async fn recover_backends_only<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
    timeout: std::time::Duration,
) -> MergedRecover {
    let plan = plan_recovery(entries, backend_recover_capable);
    let mut merged = MergedRecover::default();
    for (backend_name, targets) in plan.backend_calls {
        let Some(b) = storage::backend(&backend_name) else {
            continue;
        };
        match utils::invocation_scope::targeting(
            "storage",
            &backend_name,
            b.recover_stale(&targets, timeout),
        )
        .await
        {
            Ok(out) => {
                merged.recovered.extend(out.recovered);
                merged.still_stale.extend(out.still_stale);
                merged.remounted.extend(out.remounted);
                merged.still_missing.extend(out.still_missing);
                merged.errors.extend(out.errors);
            }
            Err(e) => merged
                .errors
                .push(format!("backend `{backend_name}` recover_stale: {e}")),
        }
    }
    merged.no_stale_found = merged.recovered.is_empty()
        && merged.still_stale.is_empty()
        && merged.remounted.is_empty()
        && merged.still_missing.is_empty();
    merged
}

pub async fn recover_via_backends(
    mounts: &[crate::managed_mounts::ManagedMount],
    timeout: std::time::Duration,
) -> MergedRecover {
    let mut merged = recover_backends_only(
        mounts
            .iter()
            .map(|m| (m.backend.as_str(), m.target.as_str())),
        timeout,
    )
    .await;

    let fallback_targets: Vec<String> = mounts
        .iter()
        .filter(|m| !backend_recover_capable(&m.backend))
        .map(|m| m.target.clone())
        .collect();
    if !fallback_targets.is_empty() {
        let r = crate::autofs::recover(&fallback_targets, timeout).await;
        merged.recovered.extend(r.recovered);
        merged.still_stale.extend(r.still_stale);
        merged.healthy.extend(r.healthy);
        merged.errors.extend(r.errors);
    }

    merged.no_stale_found = merged.recovered.is_empty()
        && merged.still_stale.is_empty()
        && merged.remounted.is_empty()
        && merged.still_missing.is_empty();
    merged
}

#[orca::object(no_clone)]
pub struct StorageRecoverOutput {
    pub recovered: Vec<String>,
    pub still_stale: Vec<String>,
    pub healthy: Vec<String>,
    pub errors: Vec<String>,
    pub no_stale_found: bool,
}

#[orca::object(
    args,
    copy,
    eq,
    description = "The imperative mount actions, folded onto `storage.mount.update`."
)]
pub enum StorageMountAction {
    #[orca(description = "Render the declared `managed_mounts` into the autofs map and reload.")]
    Apply,
    #[orca(
        description = "Release a mount: `--id <placement>` (backend and path come from the row, run on its owner), or a raw `--provider` + `--target` on this host."
    )]
    Unmount,
    #[orca(description = "Self-heal stale autofs mounts across the declared network shares.")]
    Recover,
}

#[orca::object(args)]
#[orca(default)]
pub struct StorageMountUpdateArgs {
    #[arg(long, value_enum)]
    #[orca(
        description = "Imperative action. Omit to edit the `mounts` placement row (CRUD update)."
    )]
    pub action: Option<StorageMountAction>,

    #[arg(long)]
    #[orca(
        description = "Placement uuidv7 `id` (the row PK). With `action` omitted, the row to edit. With `action=apply` or `action=unmount`, the placement being ADDRESSED: orca acts on the host that row declares as its owner, not on whichever daemon took the call (#647)."
    )]
    pub id: Option<Id>,
    #[arg(long)]
    #[orca(description = "New per-host `name` label for this placement (unique per `host`).")]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(description = "New `shares.id` this placement mounts.")]
    pub share_id: Option<Id>,
    #[arg(long)]
    #[orca(description = "New target host (system id) for this placement.")]
    pub host: Option<SystemId>,
    #[arg(long)]
    #[orca(
        description = "New absolute mountpoint on `host`; also the `action=unmount` target. With `action=unmount --id`, optional — it defaults to the addressed placement's own target, and overrides it when given."
    )]
    pub target: Option<String>,
    #[arg(long)]
    #[orca(description = "New serialized remount policy for this placement.")]
    pub remount_policy: Option<String>,
    #[arg(long)]
    #[orca(description = "Enable/disable this placement.")]
    pub enabled: Option<bool>,

    #[arg(long)]
    #[orca(
        description = "`action=apply`: immediately trigger each declared mountpoint after rendering so shares come up now. Defaults to true."
    )]
    pub trigger: Option<bool>,

    #[arg(long)]
    #[orca(description = "`action=unmount`: backend provider name (e.g. `nfs`, `smb`).")]
    pub provider: Option<String>,

    #[arg(long)]
    #[orca(
        description = "`action=recover`: per-target liveness-probe timeout in seconds. Defaults to 5."
    )]
    pub health_timeout_secs: Option<u64>,
}

#[orca::object(
    no_clone,
    description = "The updated `mounts` placement returned by the CRUD branch."
)]
pub struct StorageMountEditOutput {
    pub mount: MountView,
    pub applied: Vec<String>,
}

#[orca::object(
    no_clone,
    description = "`storage.mount.update` result — one variant per branch. Untagged: the CRUD edit returns `{endpoint, applied}`; each imperative returns its own shape."
)]
#[orca(untagged)]
pub enum StorageMountUpdateOutput {
    Edit(StorageMountEditOutput),
    Apply(StorageMountOutput),
    Unmount(MountOutcome),
    Recover(StorageRecoverOutput),
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct StorageMountListArgs {
    #[arg(long)]
    #[orca(
        description = "Restrict to placements targeting a single host (system id). Omit for all."
    )]
    pub host: Option<SystemId>,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct StorageMountDetailArgs {
    #[arg(long)]
    #[orca(description = "Placement uuidv7 `id`. Preferred; unambiguous.")]
    pub id: Option<Id>,
    #[arg(long)]
    #[orca(
        description = "Host (system id) — with `--name`, resolves the per-host-unique placement."
    )]
    pub host: Option<SystemId>,
    #[arg(long)]
    #[orca(description = "Per-host `name` label — with `--host`, resolves the placement.")]
    pub name: Option<String>,
}

#[orca::object(args, no_clone, no_default)]
pub struct StorageMountCreateArgs {
    #[arg(long)]
    #[orca(deserialize_with = "non_blank")]
    #[orca(description = "Per-host `name` label for the placement (unique per `host`).")]
    #[arg(help = "Per-host `name` label for the placement (unique per `host`)")]
    pub name: String,
    #[arg(long)]
    #[orca(description = "The `shares.id` this placement mounts.")]
    #[arg(help = "The `shares.id` this placement mounts")]
    pub share_id: Id,
    #[arg(long)]
    #[orca(
        description = "Target host (system id) — the host whose convergence loop materializes it."
    )]
    #[arg(help = "Target host (system id) — the host whose convergence loop materializes it")]
    pub host: SystemId,
    #[arg(long)]
    #[orca(deserialize_with = "non_blank")]
    #[orca(description = "Absolute mountpoint on `host`.")]
    #[arg(help = "Absolute mountpoint on `host`")]
    pub target: String,
    #[arg(long)]
    #[orca(description = "Serialized remount policy (per-placement host behaviour).")]
    #[arg(help = "Serialized remount policy (per-placement host behaviour)")]
    pub remount_policy: Option<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "Apply this placement INSIDE a guest (an LXC vmid or VM name) hosted on `host`, rather than mounting on the host filesystem. When set, `host`'s convergence loop hands the placement to a `GuestMountApplier` (e.g. the proxmox plugin renders an `lxc.mount.entry` so an unprivileged guest gets the share mounted, lifecycle-tied to the guest). Omit for a host mount."
    )]
    #[orca(deserialize_with = "opt_non_blank")]
    #[arg(
        help = "Apply this placement INSIDE a guest (an LXC vmid or VM name) hosted on `host`, rather than mounting on the host filesystem. When set, `host`'s convergence loop hands the placement to a `GuestMountApplier` (e.g. the proxmox plugin renders an `lxc.mount.entry` so an unprivileged guest gets the share mounted, lifecycle-tied to the guest). Omit for a host mount."
    )]
    pub guest: Option<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "Override the multi-mount guard: allow authoring a second placement whose `(host, target)` collides with an existing one. Off by default — stacking two mounts at one target is an anomaly the write path blocks."
    )]
    #[arg(
        help = "Override the multi-mount guard: allow authoring a second placement whose `(host, target)` collides with an existing one. Off by default — stacking two mounts at one target is an anomaly the write path blocks."
    )]
    pub force: bool,
}

fn non_blank<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    if s.trim().is_empty() {
        return Err(serde::de::Error::custom("must not be blank"));
    }
    Ok(s)
}

fn opt_non_blank<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match <Option<String> as serde::Deserialize>::deserialize(d)? {
        Some(s) if s.trim().is_empty() => Err(serde::de::Error::custom("must not be blank")),
        other => Ok(other),
    }
}

#[orca::object(args, no_clone, no_default)]
pub struct StorageMountDeleteArgs {
    #[arg(long)]
    #[orca(description = "Placement uuidv7 `id` to remove.")]
    #[arg(help = "Placement uuidv7 `id` to remove")]
    pub id: Id,
}

#[orca::object(no_clone)]
pub struct StorageMountDeleteOutput {
    pub id: String,
    pub changed: bool,
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    description = "The facet of a storage resource `storage.detail` reports. `usage` (capacity) is the first; more views (e.g. `health`) fold in here as the enum grows."
)]
pub enum StorageDetailView {
    #[default]
    Usage,
}

#[orca::object(args, no_clone, no_default)]
pub struct StorageDetailArgs {
    #[arg(long, value_enum, default_value = "usage")]
    #[orca(default, description = "Which facet to report. Defaults to `usage`.")]
    #[arg(help = "Which facet to report. Defaults to `usage`.")]
    pub view: StorageDetailView,
    #[arg(long)]
    #[orca(description = "Backend provider name (e.g. an object store).")]
    #[arg(help = "Backend provider name (e.g. an object store).")]
    pub provider: String,
    #[arg(long)]
    #[orca(description = "Share/volume id to report on (`s3://bucket/prefix`, …).")]
    #[arg(help = "Share/volume id to report on (`s3://bucket/prefix`, …)")]
    pub id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mm(name: &str, backend: &str) -> crate::managed_mounts::ManagedMount {
        crate::managed_mounts::ManagedMount {
            name: name.into(),
            backend: backend.into(),
            kind: "network_share".into(),
            source: "server1:/export/pool".into(),
            failover_sources: None,
            target: format!("/mnt/{name}"),
            fstype: "nfs4".into(),
            options: None,
            credential: None,
            remount_policy: None,
            routes: utils::route::Routes::default(),
            enabled: true,
        }
    }

    #[test]
    fn plan_routes_recover_capable_backend_and_falls_back_otherwise() {
        let mounts = [mm("a", "nfs"), mm("b", "nfs"), mm("c", "smb")];
        let plan = plan_recovery(
            mounts
                .iter()
                .map(|m| (m.backend.as_str(), m.target.as_str())),
            |name| name == "nfs",
        );
        assert_eq!(
            plan.backend_calls,
            vec![(
                "nfs".to_owned(),
                vec!["/mnt/a".to_owned(), "/mnt/b".to_owned()]
            )]
        );
        assert_eq!(plan.fallback_targets, vec!["/mnt/c".to_owned()]);
    }

    #[test]
    fn plan_unknown_backend_falls_back() {
        let mounts = [mm("a", "mystery")];
        let plan = plan_recovery(
            mounts
                .iter()
                .map(|m| (m.backend.as_str(), m.target.as_str())),
            |_| false,
        );
        assert!(plan.backend_calls.is_empty());
        assert_eq!(plan.fallback_targets, vec!["/mnt/a".to_owned()]);
    }

    #[test]
    fn plan_all_capable_produces_no_fallback() {
        let mounts = [mm("a", "nfs"), mm("b", "smb")];
        let plan = plan_recovery(
            mounts
                .iter()
                .map(|m| (m.backend.as_str(), m.target.as_str())),
            |_| true,
        );
        assert!(plan.fallback_targets.is_empty());
        assert_eq!(plan.backend_calls.len(), 2);
        assert_eq!(plan.backend_calls[0].0, "nfs");
        assert_eq!(plan.backend_calls[1].0, "smb");
    }

    #[test]
    fn plan_empty_mounts_is_empty() {
        let plan = plan_recovery(std::iter::empty(), |_| true);
        assert_eq!(plan, RecoveryPlan::default());
    }

    #[test]
    fn list_args_default_deserializes_from_empty() {
        let a: StorageListArgs = serde_json::from_str("{}").unwrap();
        drop(a);
        let a2 = StorageListArgs::default();
        drop(a2);
    }

    #[test]
    fn mount_update_args_action_optional_defaults_none() {
        let a: StorageMountUpdateArgs = serde_json::from_str("{}").unwrap();
        assert!(a.action.is_none());
        let apply: StorageMountUpdateArgs =
            serde_json::from_str(r#"{"action":"apply","trigger":false}"#).unwrap();
        assert_eq!(apply.action, Some(StorageMountAction::Apply));
        assert_eq!(apply.trigger, Some(false));
        let recover: StorageMountUpdateArgs =
            serde_json::from_str(r#"{"action":"recover","healthTimeoutSecs":12}"#).unwrap();
        assert_eq!(recover.action, Some(StorageMountAction::Recover));
        assert_eq!(recover.health_timeout_secs, Some(12));
    }

    #[test]
    fn mount_update_args_unmount_fields() {
        let a: StorageMountUpdateArgs =
            serde_json::from_str(r#"{"action":"unmount","provider":"smb","target":"/mnt/media"}"#)
                .unwrap();
        assert_eq!(a.action, Some(StorageMountAction::Unmount));
        assert_eq!(a.provider.as_deref(), Some("smb"));
        assert_eq!(a.target.as_deref(), Some("/mnt/media"));
    }

    #[test]
    fn detail_args_view_defaults_usage() {
        let a: StorageDetailArgs =
            serde_json::from_str(r#"{"provider":"s3","id":"s3://b/p"}"#).unwrap();
        assert_eq!(a.view, StorageDetailView::Usage);
        assert_eq!(a.provider, "s3");
    }

    #[test]
    fn backend_error_serializes() {
        let e = StorageBackendError {
            provider: "nfs".into(),
            error: "boom".into(),
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["provider"], "nfs");
        assert_eq!(v["error"], "boom");
    }

    #[test]
    fn mount_output_serializes_camel_case() {
        let out = StorageMountOutput {
            rendered: 3,
            changed: vec!["/etc/auto.orca".into()],
            reloaded: true,
            triggered: vec!["/mnt/a".into()],
            userspace_mounted: vec!["/mnt/obj".into()],
            userspace_unmounted: vec![],
            errors: vec![],
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["rendered"], 3);
        assert_eq!(v["changed"][0], "/etc/auto.orca");
        assert_eq!(v["reloaded"], true);
        assert_eq!(v["triggered"][0], "/mnt/a");
        assert_eq!(v["userspaceMounted"][0], "/mnt/obj");
        assert!(v["userspaceUnmounted"].as_array().unwrap().is_empty());
        assert!(v["errors"].as_array().unwrap().is_empty());
    }

    #[test]
    fn recover_output_serializes_camel_case() {
        let out = StorageRecoverOutput {
            recovered: vec!["/mnt/a".into()],
            still_stale: vec![],
            healthy: vec!["/mnt/b".into()],
            errors: vec![],
            no_stale_found: false,
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["recovered"][0], "/mnt/a");
        assert!(v["stillStale"].as_array().unwrap().is_empty());
        assert_eq!(v["healthy"][0], "/mnt/b");
        assert_eq!(v["noStaleFound"], false);
    }

    #[test]
    fn list_output_serializes() {
        let out = StorageListOutput {
            providers: vec![],
            next_cursor: None,
            total: None,
        };
        let v = serde_json::to_value(&out).unwrap();
        assert!(v["providers"].as_array().unwrap().is_empty());
    }

    #[test]
    fn exports_args_default_and_provider() {
        let a: StorageExportsArgs = serde_json::from_str("{}").unwrap();
        assert!(a.provider.is_none());
        let a2: StorageExportsArgs = serde_json::from_str(r#"{"provider":"nfs"}"#).unwrap();
        assert_eq!(a2.provider.as_deref(), Some("nfs"));
    }

    #[test]
    fn mount_host_must_be_a_system_id() {
        for host in ["nas-11", "", "   "] {
            let list = format!(r#"{{"host":"{host}"}}"#);
            assert!(
                serde_json::from_str::<StorageMountListArgs>(&list).is_err(),
                "{list}"
            );
            let create = format!(
                r#"{{"name":"n","shareId":"01900000-0000-7000-8000-0000000000f3","host":"{host}","target":"/mnt/t"}}"#
            );
            assert!(
                serde_json::from_str::<StorageMountCreateArgs>(&create).is_err(),
                "{create}"
            );
        }
    }

    #[test]
    fn mount_list_args_host_scope() {
        let a: StorageMountListArgs = serde_json::from_str("{}").unwrap();
        assert!(a.host.is_none());
        let a2: StorageMountListArgs =
            serde_json::from_str(r#"{"host":"01900000-0000-7000-8000-0000000000a3"}"#).unwrap();
        assert_eq!(
            a2.host.as_deref(),
            Some("01900000-0000-7000-8000-0000000000a3")
        );
    }

    #[test]
    fn mount_detail_args_by_id_or_host_name() {
        let by_id: StorageMountDetailArgs =
            serde_json::from_str(r#"{"id":"01900000-0000-7000-8000-00000000000a"}"#).unwrap();
        assert_eq!(
            by_id.id.as_deref(),
            Some("01900000-0000-7000-8000-00000000000a")
        );
        let by_pair: StorageMountDetailArgs = serde_json::from_str(
            r#"{"host":"01900000-0000-7000-8000-0000000000a1","name":"data"}"#,
        )
        .unwrap();
        assert_eq!(
            by_pair.host.as_deref(),
            Some("01900000-0000-7000-8000-0000000000a1")
        );
        assert_eq!(by_pair.name.as_deref(), Some("data"));
    }

    #[test]
    fn mount_create_args_force_defaults_false() {
        let a: StorageMountCreateArgs =
            serde_json::from_str(r#"{"name":"n","shareId":"01900000-0000-7000-8000-0000000000f3","host":"01900000-0000-7000-8000-0000000000a4","target":"/mnt/t"}"#)
                .unwrap();
        assert!(!a.force);
        assert_eq!(a.share_id.as_str(), "01900000-0000-7000-8000-0000000000f3");
        let forced: StorageMountCreateArgs = serde_json::from_str(
            r#"{"name":"n","shareId":"01900000-0000-7000-8000-0000000000f3","host":"01900000-0000-7000-8000-0000000000a4","target":"/mnt/t","force":true}"#,
        )
        .unwrap();
        assert!(forced.force);
    }

    #[test]
    fn mount_create_args_refuse_blank_text() {
        for (field, body) in [
            (
                "name",
                r#"{"name":" ","shareId":"01900000-0000-7000-8000-0000000000f3","host":"01900000-0000-7000-8000-0000000000a4","target":"/mnt/t"}"#,
            ),
            (
                "target",
                r#"{"name":"n","shareId":"01900000-0000-7000-8000-0000000000f3","host":"01900000-0000-7000-8000-0000000000a4","target":""}"#,
            ),
            (
                "guest",
                r#"{"name":"n","shareId":"01900000-0000-7000-8000-0000000000f3","host":"01900000-0000-7000-8000-0000000000a4","target":"/mnt/t","guest":""}"#,
            ),
        ] {
            let err = serde_json::from_str::<StorageMountCreateArgs>(body)
                .err()
                .unwrap_or_else(|| panic!("blank {field} must be refused"));
            assert!(
                err.to_string().contains("must not be blank"),
                "{field}: {err}"
            );
        }
        let a: StorageMountCreateArgs =
            serde_json::from_str(r#"{"name":"n","shareId":"01900000-0000-7000-8000-0000000000f3","host":"01900000-0000-7000-8000-0000000000a4","target":"/mnt/t"}"#)
                .unwrap();
        assert_eq!(a.guest, None);
    }

    #[test]
    fn replication_detail_args_name() {
        let a: StorageReplicationDetailArgs = serde_json::from_str(r#"{"name":"repl"}"#).unwrap();
        assert_eq!(a.name, "repl");
    }

    #[test]
    fn mount_delete_args_id() {
        let a: StorageMountDeleteArgs =
            serde_json::from_str(r#"{"id":"01900000-0000-7000-8000-000000000009"}"#).unwrap();
        assert_eq!(a.id.as_str(), "01900000-0000-7000-8000-000000000009");
    }

    #[test]
    fn mount_action_serde_camel_case() {
        assert_eq!(
            serde_json::to_string(&StorageMountAction::Apply).unwrap(),
            r#""apply""#
        );
        let u: StorageMountAction = serde_json::from_str(r#""unmount""#).unwrap();
        assert_eq!(u, StorageMountAction::Unmount);
        let r: StorageMountAction = serde_json::from_str(r#""recover""#).unwrap();
        assert_eq!(r, StorageMountAction::Recover);
    }

    #[test]
    fn detail_view_serde_usage() {
        assert_eq!(
            serde_json::to_string(&StorageDetailView::Usage).unwrap(),
            r#""usage""#
        );
        assert_eq!(StorageDetailView::default(), StorageDetailView::Usage);
    }

    #[test]
    fn export_row_serializes_camel_case() {
        let row = ExportRow {
            provider: "nfs".into(),
            path: "/export/data".into(),
            allowed_clients: vec!["10.0.0.0/24".into()],
            options: vec!["rw".into(), "sync".into()],
            fsid: Some("0".into()),
        };
        let s = serde_json::to_string(&row).unwrap();
        assert!(s.contains(r#""provider":"nfs""#));
        assert!(s.contains(r#""path":"/export/data""#));
        assert!(s.contains(r#""allowedClients":["10.0.0.0/24"]"#));
        assert!(s.contains(r#""fsid":"0""#));
    }

    #[test]
    fn export_row_null_fsid_serializes() {
        let row = ExportRow {
            provider: "nfs".into(),
            path: "/e".into(),
            allowed_clients: vec![],
            options: vec![],
            fsid: None,
        };
        let s = serde_json::to_string(&row).unwrap();
        assert!(s.contains(r#""fsid":null"#));
    }

    #[test]
    fn exports_output_shape() {
        let out = StorageExportsOutput {
            exports: vec![],
            errors: vec![StorageBackendError {
                provider: "nfs".into(),
                error: "unreachable".into(),
            }],
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""exports":[]"#));
        assert!(s.contains(r#""error":"unreachable""#));
    }

    #[test]
    fn mount_delete_output_serializes() {
        let out = StorageMountDeleteOutput {
            id: "m1".into(),
            changed: true,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""id":"m1""#));
        assert!(s.contains(r#""changed":true"#));
    }

    #[test]
    fn mount_update_output_untagged_apply_variant() {
        let apply = StorageMountUpdateOutput::Apply(StorageMountOutput {
            rendered: 1,
            changed: vec![],
            reloaded: false,
            triggered: vec![],
            userspace_mounted: vec![],
            userspace_unmounted: vec![],
            errors: vec![],
        });
        let s = serde_json::to_string(&apply).unwrap();
        assert!(s.contains(r#""rendered":1"#));
    }

    #[test]
    fn merged_recover_default_is_empty() {
        let m = MergedRecover::default();
        assert!(m.recovered.is_empty());
        assert!(m.still_stale.is_empty());
        assert!(m.healthy.is_empty());
        assert!(m.remounted.is_empty());
        assert!(m.still_missing.is_empty());
        assert!(m.errors.is_empty());
        assert!(!m.no_stale_found);
    }

    #[test]
    fn plan_recovery_preserves_target_order_and_groups_same_backend() {
        let entries = [
            ("nfs", "/mnt/a"),
            ("smb", "/mnt/x"),
            ("nfs", "/mnt/b"),
            ("nfs", "/mnt/c"),
        ];
        let plan = plan_recovery(entries.iter().map(|(b, t)| (*b, *t)), |_| true);
        assert_eq!(plan.backend_calls[0].0, "nfs");
        assert_eq!(
            plan.backend_calls[0].1,
            vec![
                "/mnt/a".to_owned(),
                "/mnt/b".to_owned(),
                "/mnt/c".to_owned()
            ]
        );
        assert_eq!(plan.backend_calls[1].0, "smb");
        assert_eq!(plan.backend_calls[1].1, vec!["/mnt/x".to_owned()]);
    }

    #[test]
    fn mount_route_omits_none_port_path_options() {
        let r = MountRoute {
            kind: "lan_v4".into(),
            value: "10.0.0.1".into(),
            port: None,
            path: None,
            enabled: true,
            active: None,
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(!s.contains("port"));
        assert!(!s.contains("path"));
        assert!(!s.contains("active"));
        assert!(s.contains(r#""kind":"lan_v4""#));
    }

    #[test]
    fn mount_route_emits_present_port_path_options() {
        let r = MountRoute {
            kind: "lan_v4".into(),
            value: "10.0.0.1".into(),
            port: Some(2049),
            path: Some("/export".into()),
            enabled: true,
            active: Some(ActiveRouteState {
                options: Some("hard".into()),
                drift: true,
            }),
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains(r#""port":2049"#));
        assert!(s.contains(r#""path":"/export""#));
        assert!(s.contains(r#""options":"hard""#));
        assert!(s.contains(r#""drift":true"#));
    }

    #[test]
    fn mount_ref_serializes_bare_id() {
        let r = MountRef {
            id: "share-1".into(),
        };
        let s = serde_json::to_string(&r).unwrap();
        assert_eq!(s, r#"{"id":"share-1"}"#);
    }

    #[test]
    fn mount_update_output_untagged_recover_variant() {
        let out = StorageMountUpdateOutput::Recover(StorageRecoverOutput {
            recovered: vec!["/mnt/a".into()],
            still_stale: vec![],
            healthy: vec![],
            errors: vec![],
            no_stale_found: false,
        });
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""recovered":["/mnt/a"]"#));
        assert!(s.contains(r#""noStaleFound":false"#));
    }

    #[test]
    fn list_args_limit_and_cursor() {
        let a: StorageListArgs = serde_json::from_str(r#"{"limit":25,"cursor":"abc"}"#).unwrap();
        assert_eq!(a.limit, Some(25));
        assert_eq!(a.cursor.as_deref(), Some("abc"));
    }

    #[test]
    fn mount_update_args_crud_placement_fields() {
        let a: StorageMountUpdateArgs = serde_json::from_str(
            r#"{"id":"01900000-0000-7000-8000-00000000000a","name":"data","shareId":"01900000-0000-7000-8000-0000000000f2","host":"01900000-0000-7000-8000-0000000000a3","target":"/mnt/d","enabled":false}"#,
        )
        .unwrap();
        assert!(a.action.is_none());
        assert_eq!(
            a.id.as_deref(),
            Some("01900000-0000-7000-8000-00000000000a")
        );
        assert_eq!(
            a.share_id.as_deref(),
            Some("01900000-0000-7000-8000-0000000000f2")
        );
        assert_eq!(
            a.host.as_deref(),
            Some("01900000-0000-7000-8000-0000000000a3")
        );
        assert_eq!(a.target.as_deref(), Some("/mnt/d"));
        assert_eq!(a.enabled, Some(false));
    }

    #[test]
    fn mount_create_args_remount_policy_optional() {
        let a: StorageMountCreateArgs = serde_json::from_str(
            r#"{"name":"n","shareId":"01900000-0000-7000-8000-0000000000f3","host":"01900000-0000-7000-8000-0000000000a4","target":"/mnt/t","remountPolicy":"{}"}"#,
        )
        .unwrap();
        assert_eq!(a.remount_policy.as_deref(), Some("{}"));
    }

    #[test]
    fn list_output_omits_none_cursor_and_total() {
        let out = StorageListOutput {
            providers: vec![],
            next_cursor: None,
            total: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("nextCursor"));
        assert!(!s.contains("total"));
    }

    #[test]
    fn list_output_emits_present_cursor_and_total() {
        let out = StorageListOutput {
            providers: vec![],
            next_cursor: Some("nxt".into()),
            total: Some(7),
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""nextCursor":"nxt""#));
        assert!(s.contains(r#""total":7"#));
    }

    #[test]
    fn replication_detail_output_omits_none_status() {
        let out = StorageReplicationDetailOutput {
            relationship: crate::replication::ReplicationEntry {
                name: "repl".into(),
                id: "r1".into(),
                provider: "zfs".into(),
                folder: "tank/data".into(),
                mode: None,
                source: None,
                members: None,
                routes: utils::route::Routes::default(),
                enabled: true,
            },
            status: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("status"));
        assert!(s.contains(r#""name":"repl""#));
        assert!(s.contains(r#""folder":"tank/data""#));
    }

    #[test]
    fn merged_recover_clone_is_independent() {
        let mut m = MergedRecover::default();
        m.recovered.push("/mnt/a".into());
        m.no_stale_found = true;
        let c = m.clone();
        m.recovered.push("/mnt/b".into());
        assert_eq!(c.recovered, vec!["/mnt/a".to_owned()]);
        assert!(c.no_stale_found);
    }

    #[test]
    fn backend_recover_capable_unknown_backend_is_false() {
        assert!(!backend_recover_capable("definitely-not-a-real-backend"));
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread runtime")
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_backends_only_empty_entries_reports_no_stale() {
        let out = rt().block_on(recover_backends_only(
            std::iter::empty(),
            std::time::Duration::from_secs(1),
        ));
        assert!(out.recovered.is_empty());
        assert!(out.still_stale.is_empty());
        assert!(out.remounted.is_empty());
        assert!(out.still_missing.is_empty());
        assert!(out.errors.is_empty());
        assert!(out.no_stale_found, "no entries → nothing stale");
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_backends_only_unknown_backend_is_skipped() {
        let entries = [("mystery-backend", "/mnt/a")];
        let out = rt().block_on(recover_backends_only(
            entries.iter().map(|(b, t)| (*b, *t)),
            std::time::Duration::from_secs(1),
        ));
        assert!(out.recovered.is_empty());
        assert!(out.errors.is_empty());
        assert!(out.no_stale_found);
    }

    struct FakeBackend {
        name: String,
        caps: Vec<StorageCapability>,
    }

    #[orca::seam]
    impl storage::StorageBackend for FakeBackend {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> storage::StorageKind {
            storage::StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            self.caps.clone()
        }
        fn endpoint(&self) -> String {
            format!("fake://{}", self.name)
        }
        async fn list_shares(&self) -> Result<Vec<storage::Share>, storage::StorageError> {
            Ok(vec![storage::Share {
                id: "exp-1".into(),
                source: "primary:/srv/data".into(),
                target: Some("/mnt/data".into()),
                fstype: "nfs4".into(),
                mounted: true,
                kind: storage::ShareKind::Export,
                path: None,
                members: Vec::new(),
                access: storage::ShareAccess::Unknown,
                health: storage::ShareHealth::Unknown,
            }])
        }
        async fn unmount(&self, target: &str) -> Result<MountOutcome, storage::StorageError> {
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: false,
                recovered: false,
                detail: Some("unmounted by fake".into()),
            })
        }
        async fn recover_stale(
            &self,
            _watch: &[String],
            _health_timeout: std::time::Duration,
        ) -> Result<storage::RecoverOutcome, storage::StorageError> {
            Ok(storage::RecoverOutcome {
                recovered: vec!["/mnt/data".into()],
                still_stale: vec!["/mnt/stuck".into()],
                remounted: vec!["/mnt/absent".into()],
                still_missing: vec![],
                errors: vec![],
                no_stale_found: false,
            })
        }
    }

    fn with_backend<T>(name: &str, caps: &[StorageCapability], f: impl FnOnce() -> T) -> T {
        let _reg = crate::test_storage::Registered::new(std::sync::Arc::new(FakeBackend {
            name: name.to_owned(),
            caps: caps.to_vec(),
        }));
        f()
    }

    #[test]
    fn export_write_tools_are_admin_and_peer_dispatchable() {
        for t in ["storage.export.update", "storage.export.delete"] {
            assert_eq!(dispatch::required_role(t), Some("admin"), "{t}");
            assert!(dispatch::remote_ok_names().contains(&t), "{t}");
        }
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn backend_recover_capable_true_for_registered_capable_backend() {
        use plugin_toolkit::storage::StorageCapability;
        let (capable, incapable) =
            with_backend("fake-recover", &[StorageCapability::RecoverStale], || {
                (
                    backend_recover_capable("fake-recover"),
                    backend_recover_capable("nope"),
                )
            });
        assert!(capable);
        assert!(!incapable);
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_backends_only_runs_capable_backend_and_merges_outcome() {
        use plugin_toolkit::storage::StorageCapability;
        let merged = with_backend("fake-recover2", &[StorageCapability::RecoverStale], || {
            rt().block_on(recover_backends_only(
                std::iter::once(("fake-recover2", "/mnt/data")),
                std::time::Duration::from_secs(1),
            ))
        });
        assert_eq!(merged.recovered, vec!["/mnt/data"]);
        assert_eq!(merged.still_stale, vec!["/mnt/stuck"]);
        assert_eq!(merged.remounted, vec!["/mnt/absent"]);
        assert!(!merged.no_stale_found);
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_via_backends_uses_capable_backend_no_autofs_fallback() {
        use plugin_toolkit::storage::StorageCapability;
        let mounts = vec![mm("/mnt/data", "fake-recover3")];
        let merged = with_backend("fake-recover3", &[StorageCapability::RecoverStale], || {
            rt().block_on(recover_via_backends(
                &mounts,
                std::time::Duration::from_secs(1),
            ))
        });
        assert!(merged.recovered.contains(&"/mnt/data".to_owned()));
        assert!(merged.remounted.contains(&"/mnt/absent".to_owned()));
        assert!(!merged.no_stale_found);
    }
}
