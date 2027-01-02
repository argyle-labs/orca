use contract::api::Mutation;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use db::store::Store;
use utils::BoxFuture;

use crate::hardening::{HardeningPolicy, ScopeLevel, ScopedHardeningPolicy};

#[orca::object(store = replicated, table = "container_hardening_policies")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHardeningPolicy {
    #[orca(key)]
    pub scope: String,
    pub policy: String,
    pub updated_at: String,
}

#[orca::object(
    description = "A container hardening policy for the fleet, a class of systems or one member; the narrowest scope wins.",
    filter(name = HardeningPolicyFilter, description = "Which hardening policies a list returns."),
    sort(name = HardeningPolicySortKey, description = "What a hardening policy list is ordered by."),
    resource = "hardening-policies",
    view(group = Operations, order = 4),
    verbs(list, get, upsert, delete),
)]
pub struct HardeningPolicyItem {
    #[orca(
        sort(default),
        search,
        description = "`fleet`, `class:<name>` or `member:<name>`."
    )]
    pub id: String,
    #[orca(filter)]
    pub level: ScopeLevel,
    #[orca(optional, search)]
    pub name: Option<String>,
    pub policy: HardeningPolicy,
    #[orca(sort)]
    #[schemars(with = "utils::time::Timestamp")]
    pub updated_at: String,
}

#[orca::object(
    args,
    no_default,
    description = "Address a hardening policy: `fleet`, `class:<name>` or `member:<name>`."
)]
pub struct HardeningPolicyKey {
    #[arg(long)]
    pub id: String,
}

#[orca::object(
    args,
    no_default,
    description = "A hardening policy for one scope; replaces any policy already declared there."
)]
pub struct HardeningPolicyDraft {
    #[arg(long, value_enum)]
    pub level: ScopeLevel,
    #[arg(long)]
    #[orca(
        optional,
        description = "The class or member name; absent for `fleet`."
    )]
    pub name: Option<String>,
    #[arg(long, value_parser = contract::api::parse_json::<HardeningPolicy>)]
    pub policy: HardeningPolicy,
}

fn scope_id(level: ScopeLevel, name: Option<&str>) -> anyhow::Result<String> {
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    match (level, name) {
        (ScopeLevel::Fleet, None) => Ok("fleet".to_owned()),
        (ScopeLevel::Fleet, Some(_)) => Err(OrcaError::invalid_field(
            "name",
            "the fleet scope has no name",
        )),
        (ScopeLevel::Class, Some(n)) => Ok(format!("class:{n}")),
        (ScopeLevel::Member, Some(n)) => Ok(format!("member:{n}")),
        (_, None) => Err(OrcaError::invalid_field(
            "name",
            "a class or member scope names it",
        )),
    }
}

fn parse_scope(id: &str) -> Option<(ScopeLevel, Option<String>)> {
    match id.split_once(':') {
        None if id == "fleet" => Some((ScopeLevel::Fleet, None)),
        Some(("class", n)) if !n.is_empty() => Some((ScopeLevel::Class, Some(n.to_owned()))),
        Some(("member", n)) if !n.is_empty() => Some((ScopeLevel::Member, Some(n.to_owned()))),
        _ => None,
    }
}

fn validate(policy: &HardeningPolicy) -> anyhow::Result<()> {
    if let Some(j) = policy
        .justifications
        .iter()
        .find(|j| j.reason.trim().is_empty())
    {
        return Err(OrcaError::invalid_field(
            "policy.justifications",
            format!("the justification for `{}` gives no reason", j.workload),
        ));
    }
    if let Some(p) = policy.writable_host_paths.iter().find(|p| !p.is_absolute()) {
        return Err(OrcaError::invalid_field(
            "policy.writableHostPaths",
            format!("`{}` is not an absolute path", p.display()),
        ));
    }
    Ok(())
}

fn item_of(row: StoredHardeningPolicy) -> anyhow::Result<HardeningPolicyItem> {
    let (level, name) = parse_scope(&row.scope).ok_or_else(|| {
        OrcaError::internal(format!(
            "stored hardening scope `{}` is malformed",
            row.scope
        ))
    })?;
    Ok(HardeningPolicyItem {
        policy: serde_json::from_str(&row.policy)?,
        id: row.scope,
        level,
        name,
        updated_at: row.updated_at,
    })
}

fn all() -> anyhow::Result<Vec<HardeningPolicyItem>> {
    Store::<StoredHardeningPolicy>::all()?
        .into_iter()
        .map(item_of)
        .collect()
}

pub fn declared_policies() -> anyhow::Result<Vec<ScopedHardeningPolicy>> {
    Ok(all()?
        .into_iter()
        .map(|i| ScopedHardeningPolicy {
            level: i.level,
            name: i.name,
            policy: i.policy,
        })
        .collect())
}

fn not_found(id: &str) -> anyhow::Error {
    OrcaError::not_found(format!("no hardening policy `{id}`")).into()
}

fn load(id: &str) -> anyhow::Result<HardeningPolicyItem> {
    Store::<StoredHardeningPolicy>::get(id)?.map_or_else(|| Err(not_found(id)), item_of)
}

fn planned<T>(tool: &str, id: &str, summary: String, action: &str) -> Mutation<T> {
    let plan = ExecutionPlan::generic(tool, serde_json::json!({ "id": id }).into()).detailed(
        summary,
        vec![PlannedChange::new(
            format!("hardening-policies/{id}"),
            action,
        )],
    );
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

pub fn save(
    level: ScopeLevel,
    name: Option<&str>,
    policy: &HardeningPolicy,
) -> anyhow::Result<HardeningPolicyItem> {
    validate(policy)?;
    let scope = scope_id(level, name)?;
    Store::<StoredHardeningPolicy>::put(&StoredHardeningPolicy {
        scope: scope.clone(),
        policy: serde_json::to_string(policy)?,
        updated_at: utils::time::now_rfc3339(),
    })?;
    load(&scope)
}

impl ResourceStore<Self> for HardeningPolicyItem {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((all()?, Vec::new())) })
    }
}

impl Resource for HardeningPolicyItem {
    type Item = Self;
    type Filter = HardeningPolicyFilter;
    type SortKey = HardeningPolicySortKey;
    type Store = Self;
    type Key = HardeningPolicyKey;
    type Draft = HardeningPolicyDraft;
    type Changes = contract::api::Singleton;
    const READ_ROLE: &'static str = "admin";
    const WRITE_ROLE: &'static str = "super-admin";

    fn get(key: HardeningPolicyKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { load(&key.id) })
    }

    fn upsert(
        draft: HardeningPolicyDraft,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            validate(&draft.policy)?;
            let id = scope_id(draft.level, draft.name.as_deref())?;
            if ctx.dry_run() {
                let verdict = if load(&id).is_ok() {
                    "replaced"
                } else {
                    "declared"
                };
                return Ok(planned(
                    Self::TOOLS.upsert.name,
                    &id,
                    format!("hardening policy `{id}` would be {verdict}"),
                    "set",
                ));
            }
            Ok(Mutation::Applied {
                value: save(draft.level, draft.name.as_deref(), &draft.policy)?,
            })
        })
    }

    fn delete(
        key: HardeningPolicyKey,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = load(&key.id)?;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.delete.name,
                    &key.id,
                    format!("hardening policy `{}` would be removed", key.id),
                    "delete",
                ));
            }
            Store::<StoredHardeningPolicy>::delete(&key.id)?;
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardening::effective_policy;

    fn in_db(test: impl FnOnce()) {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::with_thread_db_path(&path, test);
    }

    fn with_cap(cap: &str) -> HardeningPolicy {
        HardeningPolicy {
            extra_capabilities: vec![cap.into()],
            ..HardeningPolicy::default()
        }
    }

    #[test]
    fn stored_policies_round_trip_and_resolve_by_scope() {
        in_db(|| {
            save(ScopeLevel::Fleet, None, &with_cap("A")).unwrap();
            save(ScopeLevel::Member, Some("thor"), &with_cap("C")).unwrap();
            let declared = declared_policies().unwrap();
            assert_eq!(declared.len(), 2);
            assert_eq!(effective_policy(&declared, "thor", None), with_cap("C"));
            assert_eq!(effective_policy(&declared, "loki", None), with_cap("A"));
            assert_eq!(load("member:thor").unwrap().name.as_deref(), Some("thor"));
        });
    }

    #[test]
    fn scopes_must_name_what_they_cover() {
        assert!(scope_id(ScopeLevel::Fleet, Some("x")).is_err());
        assert!(scope_id(ScopeLevel::Class, None).is_err());
        assert_eq!(
            scope_id(ScopeLevel::Class, Some("hypervisor")).unwrap(),
            "class:hypervisor"
        );
        assert_eq!(
            parse_scope("member:thor"),
            Some((ScopeLevel::Member, Some("thor".into())))
        );
        assert_eq!(parse_scope("member:"), None);
    }

    #[test]
    fn relative_writable_paths_are_refused() {
        let policy = HardeningPolicy {
            writable_host_paths: vec!["srv".into()],
            ..HardeningPolicy::default()
        };
        assert!(validate(&policy).is_err());
    }
}
