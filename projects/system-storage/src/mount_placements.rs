use std::time::Duration;

use contract::api::{Health, HealthState, Mutation, Singleton};
use contract::remediation::ManualSteps;
use contract::resource::{
    ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, SubResource, SubResourceDecl,
    Watchable,
};
use contract::{OrcaError, Remediation, Severity, ToolCtx};
use plugin_toolkit::storage::{MountHealth, RecoverOutcome, RemountPolicy};
use utils::BoxFuture;
use utils::id::StoredId;

use crate::mounts::{EndpointRow, OptionsDrift, endpoint_db};

const PROBE_BUDGET: Duration = Duration::from_secs(5);

#[orca::object(
    description = "A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw.",
    filter(name = MountFilter, description = "Which mounts a list returns."),
    sort(name = MountSortKey, description = "What a mount list is ordered by."),
    resource = "mounts",
    view(group = Storage, order = 2),
    verbs(list, get, create, patch, delete, watch),
    sub(remount = MountRemount),
)]
pub struct MountItem {
    pub id: StoredId,
    #[orca(filter, sort(default), search)]
    pub name: String,
    #[orca(filter)]
    pub share_id: String,
    #[orca(optional, search)]
    pub share_name: Option<String>,
    #[orca(filter, sort, search)]
    pub host: String,
    #[orca(search)]
    pub target: String,
    #[orca(optional)]
    pub guest: Option<String>,
    #[orca(filter, description = "Desired: the mount should be present.")]
    pub enabled: bool,
    #[orca(optional)]
    pub remount_policy: Option<RemountPolicy>,
    #[orca(description = "Observed liveness; `unknown` when another system owns it.")]
    pub observed: MountHealth,
    #[orca(optional)]
    pub active_route: Option<String>,
    #[orca(optional)]
    pub active_options: Option<String>,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[orca::object(args, no_default, description = "Address a mount by id.")]
pub struct MountKey {
    #[arg(long)]
    pub id: StoredId,
}

#[orca::object(args, no_default, description = "A new mount.")]
pub struct MountDraft {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    pub share_id: String,
    #[arg(long)]
    #[orca(
        optional,
        description = "The system to mount on; this one when omitted."
    )]
    pub host: Option<String>,
    #[arg(long)]
    pub target: String,
    #[arg(long)]
    #[orca(optional)]
    pub guest: Option<String>,
    #[arg(long, value_parser = contract::api::parse_json::<RemountPolicy>)]
    #[orca(optional)]
    pub remount_policy: Option<RemountPolicy>,
    #[arg(long)]
    #[orca(
        default,
        description = "Allow a second mount at a target the system already mounts."
    )]
    pub force: bool,
}

#[orca::object(
    args,
    default,
    description = "The mount fields to set; every omitted field is left as it is."
)]
pub struct MountChanges {
    #[arg(long)]
    #[orca(optional)]
    pub share_id: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub target: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "An empty value removes it.")]
    pub guest: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub enabled: Option<bool>,
    #[arg(long, value_parser = contract::api::parse_json::<RemountPolicy>)]
    #[orca(optional)]
    pub remount_policy: Option<RemountPolicy>,
}

#[derive(Debug, Clone, Copy)]
pub struct MountRemount;

fn here() -> &'static str {
    system::host_identity::machine_id()
}

fn remount_fix(id: &str) -> Remediation {
    Remediation::Automatic {
        tool: <MountRemount as SubResourceDecl>::TOOL.name.to_owned(),
        args: serde_json::json!({ "id": id }).into(),
    }
}

fn findings(row: &EndpointRow, observed: MountHealth) -> Vec<contract::api::Finding> {
    let subject = format!("{}:{}", row.host, row.target);
    let mut out = Vec::new();
    if !row.enabled {
        return out;
    }
    match observed {
        MountHealth::Ok => {}
        MountHealth::WriteDenied => out.push(
            contract::diagnostics::finding(
                "write-denied",
                subject.clone(),
                Severity::Warn,
                format!("{} reads but writes are denied; the share's mode or owner drifted on the serving system.", row.target),
                "",
            )
            .fix(ManualSteps::new("Repair the share's permissions").step(
                "Patch a repair token",
                format!("Run `orca shares patch --id {} --repair <uuid>` on the serving system.", row.share_id),
            )),
        ),
        MountHealth::Unknown => out.push(contract::diagnostics::finding(
            "unobserved",
            subject.clone(),
            Severity::Info,
            "The owning system has not reported this mount's liveness.",
            "",
        )),
        MountHealth::Stale | MountHealth::Missing | MountHealth::Timeout | MountHealth::Error => {
            out.push(
                contract::diagnostics::finding(
                    "unhealthy",
                    subject.clone(),
                    Severity::Warn,
                    format!("{} is declared but observed {observed:?}.", row.target),
                    "",
                )
                .fix(remount_fix(&row.id)),
            );
        }
    }
    if row.drift.is_drifted() {
        out.push(
            contract::diagnostics::finding(
                "options-drift",
                subject.clone(),
                Severity::Warn,
                "The live mount options differ from the declared ones.",
                "",
            )
            .fix(remount_fix(&row.id)),
        );
    }
    if row.multi_mounted {
        out.push(
            contract::diagnostics::finding(
                "multi-mounted",
                subject,
                Severity::Warn,
                "More than one mount is stacked at this target.",
                "",
            )
            .fix(ManualSteps::new("Keep one mount at the target").step(
                "Delete or retarget the extra mount",
                format!(
                    "Run `orca mounts list --host {}` and delete the duplicate.",
                    row.host
                ),
            )),
        );
    }
    out
}

fn share_names() -> anyhow::Result<std::collections::HashMap<String, String>> {
    Ok(crate::shares::endpoint_db::list()?
        .into_iter()
        .map(|s| (s.id, s.name))
        .collect())
}

fn item(row: EndpointRow, shares: &std::collections::HashMap<String, String>) -> MountItem {
    let observed = if row.host == here() {
        row.health
    } else {
        MountHealth::Unknown
    };
    let health = Health::of(findings(&row, observed));
    MountItem {
        share_name: shares.get(&row.share_id).cloned(),
        id: StoredId::stored(row.id),
        name: row.name,
        share_id: row.share_id,
        host: row.host,
        target: row.target,
        guest: row.guest,
        enabled: row.enabled,
        remount_policy: row.remount_policy,
        observed,
        active_route: row.active_route,
        active_options: row.active_options,
        health,
    }
}

fn row_of(id: &StoredId) -> anyhow::Result<EndpointRow> {
    endpoint_db::get_by_id(id.as_str())?.ok_or_else(|| {
        OrcaError::not_found(format!("no mount has the id `{id}`"))
            .with_code("mounts.not_found")
            .into()
    })
}

fn current(row: EndpointRow) -> anyhow::Result<MountItem> {
    Ok(item(row, &share_names()?))
}

fn require_text(field: &str, value: &str) -> anyhow::Result<()> {
    if value.trim().is_empty() {
        return Err(OrcaError::invalid_field(
            field,
            format!("`{field}` must not be blank"),
        ));
    }
    Ok(())
}

fn require_share(share_id: &str) -> anyhow::Result<()> {
    if share_names()?.contains_key(share_id) {
        Ok(())
    } else {
        Err(OrcaError::invalid_field(
            "share_id",
            format!("no share has the id `{share_id}`"),
        ))
    }
}

fn occupied(host: &str, target: &str, except: Option<&str>) -> anyhow::Result<Option<EndpointRow>> {
    Ok(endpoint_db::list()?
        .into_iter()
        .find(|m| m.host == host && m.target == target && Some(m.id.as_str()) != except))
}

impl Watchable for MountItem {
    fn changes() -> Box<dyn ChangeFeed> {
        db::changes::changes(&[crate::mounts::TABLE, crate::mounts::LOCAL_TABLE, "shares"])
    }
}

impl ResourceStore<Self> for MountItem {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async {
            let shares = share_names()?;
            let items = endpoint_db::list()?
                .into_iter()
                .map(|row| item(row, &shares))
                .collect();
            Ok((items, Vec::new()))
        })
    }
}

impl Resource for MountItem {
    type Item = Self;
    type Filter = MountFilter;
    type SortKey = MountSortKey;
    type Store = Self;
    type Key = MountKey;
    type Draft = MountDraft;
    type Changes = MountChanges;

    fn get(key: MountKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { current(row_of(&key.id)?) })
    }

    fn create(draft: MountDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            require_text("name", &draft.name)?;
            require_text("target", &draft.target)?;
            if let Some(guest) = &draft.guest {
                require_text("guest", guest)?;
            }
            require_share(&draft.share_id)?;
            let host = draft.host.unwrap_or_else(|| here().to_owned());
            if endpoint_db::get_by_host_name(&host, &draft.name)?.is_some() {
                return Err(OrcaError::conflict(format!(
                    "mount `{}` already exists on `{host}`; patch it instead",
                    draft.name
                ))
                .into());
            }
            if !draft.force
                && let Some(existing) = occupied(&host, &draft.target, None)?
            {
                return Err(OrcaError::invalid_field(
                    "target",
                    format!(
                        "`{host}` already mounts `{}` at `{}`; pass force to stack another",
                        existing.name, draft.target
                    ),
                ));
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.create.name,
                    Self::NAME,
                    &draft.name,
                    format!(
                        "mount `{}` would be placed at `{}` on `{host}`",
                        draft.name, draft.target
                    ),
                    "create",
                ));
            }
            let row = EndpointRow {
                id: utils::id::new(),
                name: draft.name.trim().to_owned(),
                share_id: draft.share_id,
                host,
                target: draft.target,
                remount_policy: draft.remount_policy,
                health: MountHealth::Missing,
                active_route: None,
                active_options: None,
                drift: OptionsDrift::InSync,
                multi_mounted: false,
                enabled: true,
                guest: draft.guest,
            };
            endpoint_db::insert(&row)?;
            Ok(Mutation::Applied {
                value: current(row)?,
            })
        })
    }

    fn patch(
        key: MountKey,
        changes: MountChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let mut row = row_of(&key.id)?;
            if let Some(share_id) = changes.share_id {
                require_share(&share_id)?;
                row.share_id = share_id;
            }
            if let Some(target) = changes.target {
                require_text("target", &target)?;
                row.target = target;
            }
            if let Some(guest) = changes.guest {
                row.guest = Some(guest).filter(|g| !g.trim().is_empty());
            }
            if let Some(enabled) = changes.enabled {
                row.enabled = enabled;
            }
            if let Some(policy) = changes.remount_policy {
                row.remount_policy = Some(policy);
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("mount `{}` would change as given", row.name),
                    "set",
                ));
            }
            endpoint_db::update(&row)?;
            Ok(Mutation::Applied {
                value: current(row)?,
            })
        })
    }

    fn delete(key: MountKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let value = current(row_of(&key.id)?)?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.delete.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!(
                        "mount `{}` would be removed from `{}`",
                        value.name, value.host
                    ),
                    "delete",
                ));
            }
            endpoint_db::remove(key.id.as_str())?;
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for MountRemount {
    type Of = MountItem;
    type Body = Singleton;
    type Output = RecoverOutcome;

    fn post(
        key: MountKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<RecoverOutcome>>> {
        Box::pin(async move {
            let row = row_of(&key.id)?;
            if row.host != here() {
                return Err(OrcaError::invalid_field(
                    "id",
                    format!(
                        "mount `{}` is placed on `{}`; remount it there",
                        row.name, row.host
                    ),
                ));
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    MountItem::NAME,
                    key.id.as_str(),
                    format!("`{}` would be released and mounted again", row.target),
                    "remount",
                ));
            }
            let swept = crate::autofs::recover(&[row.target], PROBE_BUDGET).await;
            Ok(Mutation::Applied {
                value: RecoverOutcome {
                    recovered: swept.recovered,
                    still_stale: swept.still_stale,
                    errors: swept.errors,
                    no_stale_found: swept.no_stale_found,
                    ..RecoverOutcome::default()
                },
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::Config;
    use std::path::Path;
    use std::sync::Arc;

    fn ctx(dry_run: bool) -> ToolCtx {
        let mut ctx = ToolCtx::new(Arc::new(Config::under(Path::new("/tmp"))));
        ctx.set_dry_run(dry_run);
        ctx
    }

    fn with_db(f: impl AsyncFnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        drop(system::host_identity::init(dir.path()));
        db::consistent::testing::solo();
        db::with_fragment_db(&dir.path().join("placements.db"), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(f());
        })
        .unwrap();
    }

    fn share() -> String {
        let row = crate::shares::ShareRow {
            name: "media".into(),
            id: utils::id::new(),
            backend: "nfs".into(),
            fstype: "nfs4".into(),
            options: String::new(),
            credential: None,
            replication: None,
            sync_targets: "[]".into(),
            fleet_export: false,
            repaired: None,
            routes: plugin_toolkit::route::Routes::default(),
            enabled: true,
        };
        crate::shares::endpoint_db::insert(&row).unwrap();
        row.id
    }

    fn draft(share_id: &str, name: &str, target: &str) -> MountDraft {
        MountDraft {
            name: name.into(),
            share_id: share_id.into(),
            host: None,
            target: target.into(),
            guest: None,
            remount_policy: None,
            force: false,
        }
    }

    fn applied<T: std::fmt::Debug>(m: Mutation<T>) -> T {
        match m {
            Mutation::Applied { value } => value,
            other @ (Mutation::Plan { .. } | Mutation::Unknown) => {
                panic!("expected applied, got {other:?}")
            }
        }
    }

    fn kinds(item: &MountItem) -> Vec<&str> {
        item.health
            .findings
            .iter()
            .map(|f| f.kind.0.as_str())
            .collect()
    }

    #[test]
    fn a_created_mount_is_desired_and_missing_with_a_remount_remedy() {
        with_db(async || {
            let share = share();
            let mount = applied(
                MountItem::create(draft(&share, "media", "/mnt/media"), &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(mount.host, here());
            assert_eq!(mount.share_name.as_deref(), Some("media"));
            assert_eq!(mount.observed, MountHealth::Missing);
            assert_eq!(mount.health.state, HealthState::Degraded);
            assert_eq!(kinds(&mount), vec!["unhealthy"]);
            let remedy = serde_json::to_string(&mount.health.findings[0].remediation).unwrap();
            assert!(remedy.contains("remount"));
        });
    }

    #[test]
    fn create_refuses_unknown_shares_blank_text_and_stacked_targets() {
        with_db(async || {
            let share = share();
            assert!(
                MountItem::create(draft("nope", "a", "/mnt/a"), &ctx(false))
                    .await
                    .is_err()
            );
            assert!(
                MountItem::create(draft(&share, " ", "/mnt/a"), &ctx(false))
                    .await
                    .is_err()
            );
            MountItem::create(draft(&share, "a", "/mnt/a"), &ctx(false))
                .await
                .unwrap();
            assert!(
                MountItem::create(draft(&share, "a", "/mnt/b"), &ctx(false))
                    .await
                    .is_err()
            );
            assert!(
                MountItem::create(draft(&share, "b", "/mnt/a"), &ctx(false))
                    .await
                    .is_err()
            );
            let mut forced = draft(&share, "b", "/mnt/a");
            forced.force = true;
            MountItem::create(forced, &ctx(false)).await.unwrap();
            assert_eq!(endpoint_db::list().unwrap().len(), 2);
        });
    }

    #[test]
    fn dry_runs_plan_and_write_nothing() {
        with_db(async || {
            let share = share();
            let planned = MountItem::create(draft(&share, "a", "/mnt/a"), &ctx(true))
                .await
                .unwrap();
            assert!(matches!(planned, Mutation::Plan { .. }));
            assert!(endpoint_db::list().unwrap().is_empty());
        });
    }

    #[test]
    fn patch_disables_and_delete_removes() {
        with_db(async || {
            let share = share();
            let mount = applied(
                MountItem::create(draft(&share, "a", "/mnt/a"), &ctx(false))
                    .await
                    .unwrap(),
            );
            let key = || MountKey {
                id: mount.id.clone(),
            };
            let changes = MountChanges {
                enabled: Some(false),
                ..MountChanges::default()
            };
            let patched = applied(MountItem::patch(key(), changes, &ctx(false)).await.unwrap());
            assert!(!patched.enabled);
            assert!(patched.health.findings.is_empty());
            MountItem::delete(key(), &ctx(false)).await.unwrap();
            assert!(MountItem::get(key(), &ctx(false)).await.is_err());
        });
    }

    #[test]
    fn a_foreign_mount_is_unobserved_and_is_remounted_only_by_its_owner() {
        with_db(async || {
            let share = share();
            let mut foreign = draft(&share, "a", "/mnt/a");
            foreign.host = Some("elsewhere".into());
            let mount = applied(MountItem::create(foreign, &ctx(false)).await.unwrap());
            assert_eq!(mount.observed, MountHealth::Unknown);
            assert_eq!(kinds(&mount), vec!["unobserved"]);
            let refused =
                MountRemount::post(MountKey { id: mount.id }, Singleton {}, &ctx(false)).await;
            assert!(refused.is_err());
        });
    }
}
