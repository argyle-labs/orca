use contract::api::Mutation;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use rusqlite::Connection;
use utils::BoxFuture;
use utils::id::Id;

use crate::users::ProfileAccess;

#[orca::object(
    description = "A profile you own or were given access to: its name and your access. The active one is set with `PATCH /v1/sessions/current`.",
    filter(name = ProfileFilter, description = "Which profiles a list returns."),
    sort(name = ProfileSortKey, description = "What a profile list is ordered by."),
    resource = "profiles",
    verbs(list, get, create, patch, delete),
)]
pub struct OrcaProfile {
    pub id: Id,
    #[orca(sort(default), search)]
    pub name: String,
    #[orca(filter)]
    pub owner_user_id: String,
    #[orca(optional)]
    pub description: Option<String>,
    pub access: ProfileAccess,
    #[orca(description = "This is the caller's active profile.")]
    pub active: bool,
}

#[orca::object(args, no_default, description = "Address a profile by id.")]
pub struct ProfileKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(args, no_default, description = "A new profile owned by the caller.")]
pub struct ProfileDraft {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    #[orca(optional)]
    pub description: Option<String>,
}

#[orca::object(
    args,
    default,
    description = "The profile fields to set; only its owner may."
)]
pub struct ProfileChanges {
    #[arg(long)]
    #[orca(optional)]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub description: Option<String>,
}

fn caller_id(ctx: &ToolCtx) -> anyhow::Result<String> {
    ctx.relay_caller()
        .map(|c| c.user_id)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| OrcaError::unauthorized("profiles belong to a signed-in user").into())
}

fn of_user(conn: &Connection, user_id: &str) -> anyhow::Result<Vec<OrcaProfile>> {
    let active = namespace::profiles::get_active(conn, user_id)?;
    namespace::profiles::list_for_user(conn, user_id)?
        .into_iter()
        .map(|row| {
            let access = if row.owner_user_id == user_id {
                ProfileAccess::Owner
            } else {
                namespace::profiles::role_for_user(conn, &row.id, user_id)?
                    .and_then(|r| ProfileAccess::parse(&r).ok())
                    .unwrap_or(ProfileAccess::Unknown)
            };
            Ok(OrcaProfile {
                active: active.as_deref() == Some(row.id.as_str()),
                id: row.id.parse()?,
                name: row.name,
                owner_user_id: row.owner_user_id,
                description: row.description,
                access,
            })
        })
        .collect()
}

fn one_of(user_id: &str, id: &Id) -> anyhow::Result<OrcaProfile> {
    db::pool::Db::process()
        .read(|conn| of_user(conn, user_id))?
        .into_iter()
        .find(|p| p.id == *id)
        .ok_or_else(|| {
            OrcaError::not_found(format!("no profile of yours has the id `{id}`")).into()
        })
}

fn owned(user_id: &str, id: &Id) -> anyhow::Result<OrcaProfile> {
    let profile = one_of(user_id, id)?;
    if profile.access != ProfileAccess::Owner {
        return Err(OrcaError::forbidden("only the owner of a profile may change it").into());
    }
    Ok(profile)
}

fn plan<T>(tool: &str, summary: String, change: PlannedChange) -> Mutation<T> {
    Mutation::Plan {
        plan: Box::new(
            ExecutionPlan::generic(tool, serde_json::json!({}).into())
                .detailed(summary, vec![change]),
        ),
    }
}

impl ResourceStore<Self> for OrcaProfile {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async move {
            let user_id = caller_id(ctx)?;
            Ok((
                db::pool::Db::process().read(|conn| of_user(conn, &user_id))?,
                Vec::new(),
            ))
        })
    }
}

impl Resource for OrcaProfile {
    type Item = Self;
    type Filter = ProfileFilter;
    type SortKey = ProfileSortKey;
    type Store = Self;
    type Key = ProfileKey;
    type Draft = ProfileDraft;
    type Changes = ProfileChanges;
    const WRITE_ROLE: &'static str = "any";

    fn get(key: ProfileKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { one_of(&caller_id(ctx)?, &key.id) })
    }

    fn create(draft: ProfileDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let user_id = caller_id(ctx)?;
            let name = draft.name.trim().to_owned();
            if name.is_empty() {
                return Err(OrcaError::invalid_field("name", "a profile needs a name"));
            }
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.create.name,
                    format!("profile `{name}` would be created"),
                    PlannedChange::new("profiles", "create"),
                ));
            }
            let id = Id::mint();
            db::pool::Db::process().write(|conn| {
                if namespace::profiles::get_by_owner_and_name(conn, &user_id, &name)?.is_some() {
                    return Err(OrcaError::conflict(format!(
                        "you already have a profile named `{name}`"
                    ))
                    .into());
                }
                namespace::profiles::create(
                    conn,
                    id.as_str(),
                    &name,
                    &user_id,
                    draft.description.as_deref(),
                )
                .map(drop)
            })?;
            tracing::info!(target: "audit", user_id = %user_id, profile = %id, "profile create");
            Ok(Mutation::Applied {
                value: one_of(&user_id, &id)?,
            })
        })
    }

    fn patch(
        key: ProfileKey,
        changes: ProfileChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let user_id = caller_id(ctx)?;
            owned(&user_id, &key.id)?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.patch.name,
                    format!("profile `{}` would change as listed", key.id),
                    PlannedChange::new(format!("profiles/{}", key.id), "patch"),
                ));
            }
            db::pool::Db::process().write(|conn| {
                namespace::profiles::update(
                    conn,
                    key.id.as_str(),
                    changes.name.as_deref(),
                    changes.description.as_deref(),
                )
                .map(drop)
            })?;
            Ok(Mutation::Applied {
                value: one_of(&user_id, &key.id)?,
            })
        })
    }

    fn delete(key: ProfileKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let user_id = caller_id(ctx)?;
            let current = owned(&user_id, &key.id)?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.delete.name,
                    format!("profile `{}` would be deleted", current.name),
                    PlannedChange::new(format!("profiles/{}", key.id), "delete"),
                ));
            }
            db::pool::Db::process()
                .write(|conn| namespace::profiles::delete(conn, key.id.as_str()).map(drop))?;
            tracing::info!(target: "audit", user_id = %user_id, profile = %key.id, "profile delete");
            Ok(Mutation::Applied { value: current })
        })
    }
}
