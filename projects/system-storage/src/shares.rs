use contract::SyncTargetSpec;
use contract::api::{Finding, Health, HealthState, Mutation};
use contract::remediation::ManualSteps;
use contract::resource::{ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, Watchable};
use contract::{OrcaError, ToolCtx};
use notifications::dismissable::OpenAudits;
use plugin_toolkit::route::{Route, Routes};
use plugin_toolkit::storage::MountHealth;
use utils::BoxFuture;
use utils::id::Id;

const SHARES_TABLE: &str = "shares";

#[orca::object(table(
    plugin = "storage.share",
    table = "shares",
    consistent = "verified",
    skip = "list,detail,create,update,delete"
))]
pub struct Share {
    pub id: String,
    pub backend: String,
    pub fstype: String,
    pub options: String,
    #[secret]
    pub credential: Option<String>,
    pub replication: Option<String>,
    #[column_default = "'[]'"]
    pub sync_targets: String,
    pub fleet_export: bool,
    pub repaired: Option<String>,
}

#[must_use]
pub fn parse_sync_targets(raw: &str) -> Vec<SyncTargetSpec> {
    serde_json::from_str(raw).unwrap_or_default()
}

#[must_use]
pub fn encode_sync_targets(targets: &[SyncTargetSpec]) -> String {
    serde_json::to_string(targets).unwrap_or_else(|_| "[]".to_owned())
}

#[orca::object(description = "A placement of the share on a system.")]
pub struct ShareMount {
    pub id: String,
    pub host: String,
    pub target: String,
    pub enabled: bool,
}

#[orca::object(
    description = "A share: what it serves, how it is reached, where it is mounted, whether it is exported to the fleet and the replication that gates its failover.",
    filter(name = ShareFilter, description = "Which shares a list returns."),
    sort(name = ShareSortKey, description = "What a share list is ordered by."),
    resource = "shares",
    view(group = Storage, order = 1),
    federated,
    verbs(list, get, create, patch, delete, watch),
)]
pub struct ShareItem {
    pub id: Id,
    #[orca(filter, sort(default), search)]
    pub name: String,
    #[orca(filter, sort, search)]
    pub backend: String,
    #[orca(
        filter,
        description = "The filesystem type a mount uses, e.g. `nfs4` or `cifs`."
    )]
    pub fstype: String,
    pub options: String,
    #[orca(
        optional,
        description = "The stored credential, masked; absent when none is stored."
    )]
    pub credential_masked: Option<String>,
    #[orca(
        optional,
        filter,
        description = "The replication whose observed health gates this share's failover."
    )]
    pub replication: Option<String>,
    pub sync_targets: Vec<SyncTargetSpec>,
    #[orca(
        filter,
        description = "The share is exported to every system of the fleet."
    )]
    pub exported: bool,
    #[orca(description = "The routes a mount fails over between, in order.")]
    pub routes: Routes,
    #[orca(description = "Every placement of this share.")]
    pub mounts: Vec<ShareMount>,
    #[orca(filter)]
    pub enabled: bool,
    #[orca(
        optional,
        description = "The token of the last permission repair that ran."
    )]
    pub repaired: Option<Id>,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[orca::object(args, no_default, description = "Address a share by id.")]
pub struct ShareKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(args, no_debug, no_default, description = "A new share.")]
pub struct ShareDraft {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    pub backend: String,
    #[arg(long)]
    pub fstype: String,
    #[arg(long, default_value = "")]
    #[orca(default)]
    pub options: String,
    #[arg(long)]
    #[orca(optional, description = "Write-only: it is never returned.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub credential: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub replication: Option<String>,
    #[arg(long = "sync-target", value_parser = contract::api::parse_json::<SyncTargetSpec>, action = clap::ArgAction::Append)]
    #[orca(default)]
    pub sync_targets: Vec<SyncTargetSpec>,
    #[arg(long)]
    #[orca(default)]
    pub exported: bool,
    #[arg(long = "route", value_parser = plugin_toolkit::route::parse_route, action = clap::ArgAction::Append)]
    #[orca(
        default,
        description = "Repeatable: `--route kind=url` or a JSON object."
    )]
    pub routes: Vec<Route>,
}

#[orca::object(
    args,
    default,
    no_debug,
    description = "The share fields to set; every omitted field is left as it is."
)]
pub struct ShareChanges {
    #[arg(long)]
    #[orca(optional)]
    pub backend: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub fstype: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub options: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "A new credential; an empty value removes it. Write-only: it is never returned."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub credential: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The replication id; an empty value removes it."
    )]
    pub replication: Option<String>,
    #[arg(long = "sync-target", value_parser = contract::api::parse_json::<SyncTargetSpec>, action = clap::ArgAction::Append)]
    #[orca(optional, description = "Replaces the sync targets.")]
    pub sync_targets: Option<Vec<SyncTargetSpec>>,
    #[arg(long)]
    #[orca(optional)]
    pub exported: Option<bool>,
    #[arg(long = "route", value_parser = plugin_toolkit::route::parse_route, action = clap::ArgAction::Append)]
    #[orca(
        optional,
        description = "Replaces the routes. A route turned off is drained: this system's placements are released."
    )]
    pub routes: Option<Vec<Route>>,
    #[arg(long)]
    #[orca(optional)]
    pub enabled: Option<bool>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Repair permission drift on each route path served here, using the mode and owner sibling shares carry. A token already run changes nothing."
    )]
    pub repair: Option<Id>,
}

impl std::fmt::Debug for ShareDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareDraft")
            .field("name", &self.name)
            .field("backend", &self.backend)
            .field("fstype", &self.fstype)
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "<redacted>"),
            )
            .field("routes", &self.routes)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ShareChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareChanges")
            .field("backend", &self.backend)
            .field("fstype", &self.fstype)
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "<redacted>"),
            )
            .field("routes", &self.routes)
            .field("repair", &self.repair)
            .finish_non_exhaustive()
    }
}

fn health(row: &ShareRow, mounts: &[crate::mounts::EndpointRow], audits: &OpenAudits) -> Health {
    let me = system::host_identity::machine_id();
    let findings: Vec<Finding> = mounts
        .iter()
        .filter(|m| m.share_id == row.id && m.host == me && m.health == MountHealth::WriteDenied)
        .map(|m| {
            contract::diagnostics::finding(
                "write-denied",
                m.target.clone(),
                contract::Severity::Warn,
                format!(
                    "Mount {} reads but its writes are denied: the share's mode or owner drifted on the serving system.",
                    m.target
                ),
                "",
            )
            .fix(ManualSteps::new("Repair the share's permissions").step(
                "Patch a repair token",
                format!(
                    "On the serving system run `orca shares patch --id {} --repair <uuid>`.",
                    row.id
                ),
            ))
        })
        .collect();
    let local = Health {
        state: if findings.is_empty() {
            HealthState::Ok
        } else {
            HealthState::Degraded
        },
        findings,
    };
    audits.health(local, |_, relationship| {
        row.replication.as_deref() == Some(relationship)
    })
}

fn audits() -> anyhow::Result<OpenAudits> {
    OpenAudits::load(&[crate::storage_tools::REPLICATION_AUDIT])
}

fn item(
    row: ShareRow,
    mounts: &[crate::mounts::EndpointRow],
    audits: &OpenAudits,
) -> anyhow::Result<ShareItem> {
    Ok(ShareItem {
        id: row.id.parse()?,
        health: health(&row, mounts, audits),
        mounts: mounts
            .iter()
            .filter(|m| m.share_id == row.id)
            .map(|m| ShareMount {
                id: m.id.clone(),
                host: m.host.clone(),
                target: m.target.clone(),
                enabled: m.enabled,
            })
            .collect(),
        repaired: row.repaired.as_deref().map(str::parse).transpose()?,
        sync_targets: parse_sync_targets(&row.sync_targets),
        credential_masked: row.credential.as_deref().map(settings::mask_key),
        name: row.name,
        backend: row.backend,
        fstype: row.fstype,
        options: row.options,
        replication: row.replication,
        exported: row.fleet_export,
        routes: row.routes,
        enabled: row.enabled,
    })
}

fn listed() -> anyhow::Result<Vec<ShareItem>> {
    let mounts = crate::mounts::endpoint_db::list()?;
    let audits = audits()?;
    endpoint_db::list()?
        .into_iter()
        .map(|row| item(row, &mounts, &audits))
        .collect()
}

fn row_of(id: &Id) -> anyhow::Result<ShareRow> {
    endpoint_db::list()?
        .into_iter()
        .find(|row| row.id == id.as_str())
        .ok_or_else(|| {
            OrcaError::not_found(format!("no share has the id `{id}`"))
                .with_code("shares.not_found")
                .into()
        })
}

fn current(row: ShareRow) -> anyhow::Result<ShareItem> {
    item(row, &crate::mounts::endpoint_db::list()?, &audits()?)
}

fn named(name: &str) -> anyhow::Result<ShareItem> {
    current(endpoint_db::require(name)?)
}

fn nonblank(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

fn changed(mut row: ShareRow, changes: &ShareChanges) -> ShareRow {
    if let Some(backend) = &changes.backend {
        row.backend.clone_from(backend);
    }
    if let Some(fstype) = &changes.fstype {
        row.fstype.clone_from(fstype);
    }
    if let Some(options) = &changes.options {
        row.options.clone_from(options);
    }
    if let Some(credential) = &changes.credential {
        row.credential = nonblank(Some(credential.clone()));
    }
    if let Some(replication) = &changes.replication {
        row.replication = nonblank(Some(replication.clone()));
    }
    if let Some(targets) = &changes.sync_targets {
        row.sync_targets = encode_sync_targets(targets);
    }
    if let Some(exported) = changes.exported {
        row.fleet_export = exported;
    }
    if let Some(routes) = &changes.routes {
        row.routes = Routes::from(routes.clone());
    }
    if let Some(enabled) = changes.enabled {
        row.enabled = enabled;
    }
    row
}

fn drained(before: &ShareRow, after: &ShareRow) -> bool {
    after.routes.iter().any(|r| {
        !r.enabled
            && before
                .routes
                .iter()
                .any(|was| was.value == r.value && was.enabled)
    })
}

async fn release_placements(share_id: &str) {
    let me = system::host_identity::machine_id();
    let placements: Vec<crate::mounts::EndpointRow> = crate::mounts::endpoint_db::list()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.enabled && m.share_id == share_id && m.host == me)
        .collect();
    let drain = placements
        .iter()
        .find_map(|m| m.remount_policy)
        .map(|p| p.drain)
        .unwrap_or_default();
    if !drain.enabled || placements.is_empty() {
        return;
    }
    let targets: Vec<String> = placements.into_iter().map(|m| m.target).collect();
    let op = crate::autofs::PrivilegedOp::Unmount { targets };
    crate::autofs::run_privileged(&op).await;
    tokio::time::sleep(drain.settle).await;
    let forced = crate::autofs::run_privileged(&op).await;
    if !forced.errors.is_empty() {
        tracing::warn!("[shares] releasing drained placements: {:?}", forced.errors);
    }
}

async fn repair_path(path: &str) -> Vec<String> {
    let current = contract::permissions::read(path).await;
    let mode = contract::permissions::detect_candidates(path)
        .await
        .into_iter()
        .next()
        .filter(|c| current.is_none_or(|p| p.mode != c.mode))
        .map(|c| crate::autofs::PrivilegedOp::SetShareMode {
            path: path.to_owned(),
            mode: c.mode,
            recursive: true,
        });
    let owner = contract::permissions::detect_owner_candidates(path)
        .await
        .into_iter()
        .next()
        .map(|c| crate::autofs::PrivilegedOp::SetShareOwner {
            path: path.to_owned(),
            uid: c.uid,
            gid: c.gid,
            recursive: true,
        });
    let mut errors = Vec::new();
    for op in mode.iter().chain(owner.iter()) {
        errors.extend(crate::autofs::run_privileged(op).await.errors);
    }
    errors
}

async fn repair(row: &ShareRow) -> anyhow::Result<()> {
    let mut errors = Vec::new();
    for path in row
        .routes
        .iter()
        .filter_map(|r| r.path.as_deref())
        .filter(|p| std::path::Path::new(p).is_dir())
    {
        errors.extend(repair_path(path).await);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(OrcaError::internal(format!(
            "repairing share `{}` permissions: {}",
            row.name,
            errors.join("; ")
        ))
        .into())
    }
}

impl Watchable for ShareItem {
    fn changes() -> Box<dyn ChangeFeed> {
        db::changes::changes(&[
            SHARES_TABLE,
            crate::mounts::TABLE,
            crate::mounts::LOCAL_TABLE,
            notifications::dismissable::AUDITS_TABLE,
        ])
    }
}

impl ResourceStore<Self> for ShareItem {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((listed()?, Vec::new())) })
    }
}

impl Resource for ShareItem {
    type Item = Self;
    type Filter = ShareFilter;
    type SortKey = ShareSortKey;
    type Store = Self;
    type Key = ShareKey;
    type Draft = ShareDraft;
    type Changes = ShareChanges;

    fn check_bulk_changes(changes: &ShareChanges) -> anyhow::Result<()> {
        if changes.credential.is_some() {
            return Err(OrcaError::invalid_field(
                "credential",
                "a credential is set by a PATCH of one share, never a bulk patch",
            ));
        }
        Ok(())
    }

    fn get(key: ShareKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { current(row_of(&key.id)?) })
    }

    fn create(draft: ShareDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = draft.name.trim().to_owned();
            plugin_toolkit::runtime::validate_endpoint_name(&name)
                .map_err(|e| OrcaError::invalid_field("name", e.to_string()))?;
            if endpoint_db::get(&name)?.is_some() {
                return Err(OrcaError::conflict(format!(
                    "a share named `{name}` already exists; patch it instead"
                ))
                .into());
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.create.name,
                    Self::NAME,
                    &name,
                    format!("share `{name}` would be created"),
                    "create",
                ));
            }
            let row = ShareRow {
                name: name.clone(),
                id: utils::id::new(),
                backend: draft.backend,
                fstype: draft.fstype,
                options: draft.options,
                credential: nonblank(draft.credential),
                replication: nonblank(draft.replication),
                sync_targets: encode_sync_targets(&draft.sync_targets),
                fleet_export: draft.exported,
                repaired: None,
                routes: Routes::from(draft.routes),
                enabled: true,
            };
            endpoint_db::insert(&row)?;
            Ok(Mutation::Applied {
                value: named(&name)?,
            })
        })
    }

    fn patch(
        key: ShareKey,
        changes: ShareChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let before = row_of(&key.id)?;
            let mut row = changed(before.clone(), &changes);
            let token = changes
                .repair
                .filter(|t| before.repaired.as_deref() != Some(t.as_str()));
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("share `{}` would change as given", row.name),
                    "set",
                ));
            }
            if let Some(token) = token {
                repair(&row).await?;
                row.repaired = Some(token.into());
            }
            endpoint_db::update(&row)?;
            if drained(&before, &row) {
                release_placements(&row.id).await;
            }
            Ok(Mutation::Applied {
                value: named(&row.name)?,
            })
        })
    }

    fn delete(key: ShareKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let value = current(row_of(&key.id)?)?;
            if !value.mounts.is_empty() {
                return Err(OrcaError::invalid_field(
                    "id",
                    format!(
                        "share `{}` has {} placement(s); delete them first",
                        value.name,
                        value.mounts.len()
                    ),
                ));
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.delete.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("share `{}` would be deleted", value.name),
                    "delete",
                ));
            }
            endpoint_db::remove(&value.name)?;
            Ok(Mutation::Applied { value })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{SyncTargetSpec, encode_sync_targets, parse_sync_targets};

    #[test]
    fn empty_string_parses_to_empty_list() {
        assert!(parse_sync_targets("").is_empty());
    }

    #[test]
    fn malformed_json_parses_to_empty_list_not_an_error() {
        assert!(parse_sync_targets("not json").is_empty());
    }

    #[test]
    fn round_trips_through_encode_and_parse() {
        let targets = vec![SyncTargetSpec {
            source: "/data/photos".to_owned(),
            target: "nas:/backup/photos".to_owned(),
            method: "syncthing".to_owned(),
        }];
        let encoded = encode_sync_targets(&targets);
        assert_eq!(parse_sync_targets(&encoded), targets);
    }
}
