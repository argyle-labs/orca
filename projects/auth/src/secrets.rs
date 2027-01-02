use anyhow::{anyhow, bail};
use contract::api::{Mutation, parse_json};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{
    Listed, Resource, ResourceDecl, ResourceStore, StdinField, SubResource, SubResourceAudit,
    SubResourceDecl,
};
use contract::{OrcaError, ToolCtx};
use secrets::vault_policy::{self, ToolDomain};
use tool_registry::resource::SubResourceAuditStore;
use utils::BoxFuture;
use utils::id::Id;
use utils::sync::LockExt;

const INLINE: &str = "inline";

#[orca::object(eq, description = "Who a grant lets read a secret.")]
#[orca(tag = "kind")]
pub enum GrantPrincipal {
    #[orca(description = "A user, by id.")]
    User { id: Id },
    #[orca(description = "A workload, by name; a plugin is the workload named by its plugin id.")]
    Workload { name: String },
    #[orca(other, description = "A kind of principal this client does not know.")]
    Unknown,
}

#[orca::object(copy, eq, description = "What a grant allows.")]
pub enum GrantAccess {
    #[orca(description = "Read the value.")]
    Read,
    #[orca(other, description = "An access this client does not know.")]
    Unknown,
}

#[orca::object(eq, description = "One principal's access to a secret.")]
pub struct SecretAccessGrant {
    pub principal: GrantPrincipal,
    pub access: GrantAccess,
}

#[orca::object(
    description = "A reference to a secret: the source that holds the value and its path there. The value is read only through a reveal.",
    filter(name = SecretFilter, description = "Filter secrets."),
    sort(name = SecretSortKey, description = "What a list of secrets is ordered by."),
    resource = "secrets",
    view(group = Access, order = 4),
    verbs(list, get, create, patch, delete, upsert(step_up)),
    sub(reveals = SecretReveal),
)]
pub struct OrcaSecret {
    pub id: Id,
    #[orca(filter, sort, search)]
    pub name: String,
    #[orca(
        description = "The source holding the value: `inline` (orca's encrypted store) or a registered secrets backend such as `onepassword`.",
        filter(description = "Only secrets held by this source.")
    )]
    pub source: String,
    #[orca(
        description = "The value's path in its source, e.g. `op://orca/gitea/token`; empty for `inline`.",
        search
    )]
    pub path: String,
    #[orca(optional, search)]
    pub description: Option<String>,
    #[orca(sort)]
    pub updated_at: utils::time::Timestamp,
    #[orca(
        default,
        description = "Who may read the value besides the plugin whose namespace holds it."
    )]
    pub grants: Vec<SecretAccessGrant>,
}

#[orca::object(args, no_default, description = "Address a secret by id.")]
pub struct SecretKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(args, no_debug, description = "A new secret reference.")]
pub struct SecretDraft {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    #[orca(
        default = "inline",
        description = "The source holding the value; `inline` when omitted."
    )]
    pub source: String,
    #[arg(long)]
    #[orca(
        optional,
        description = "The value's path in its source; required for every source but `inline`."
    )]
    pub path: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The value of an `inline` secret. Write-only: it is never returned."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub value: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub description: Option<String>,
    #[arg(long = "grant", value_parser = parse_json::<SecretAccessGrant>)]
    #[orca(optional, description = "Who may read the value.")]
    pub grants: Option<Vec<SecretAccessGrant>>,
}

#[orca::object(
    args,
    default,
    no_debug,
    description = "The secret fields to set; every omitted field is left as it is."
)]
pub struct SecretChanges {
    #[arg(long)]
    #[orca(optional)]
    pub source: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub path: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "A new value, written through the source; set only by a PATCH of one secret, never a bulk patch. Write-only: it is never returned."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub value: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub description: Option<String>,
    #[arg(long = "grant", value_parser = parse_json::<SecretAccessGrant>)]
    #[orca(
        optional,
        description = "Every grant the secret should have; replaces the current grants."
    )]
    pub grants: Option<Vec<SecretAccessGrant>>,
}

fn redacted(value: Option<&String>) -> Option<&'static str> {
    value.is_some().then_some("<redacted>")
}

impl std::fmt::Debug for SecretDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretDraft")
            .field("name", &self.name)
            .field("source", &self.source)
            .field("path", &self.path)
            .field("value", &redacted(self.value.as_ref()))
            .field("description", &self.description)
            .field("grants", &self.grants)
            .finish()
    }
}

impl std::fmt::Debug for SecretChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretChanges")
            .field("source", &self.source)
            .field("path", &self.path)
            .field("value", &redacted(self.value.as_ref()))
            .field("description", &self.description)
            .field("grants", &self.grants)
            .finish()
    }
}

#[orca::object(
    args,
    description = "Why the value is being read; recorded with the reveal."
)]
pub struct SecretRevealBody {
    #[arg(long)]
    pub reason: String,
}

#[orca::object(
    no_debug,
    description = "A secret's value, read for the stated reason."
)]
pub struct SecretReveal {
    pub id: Id,
    pub name: String,
    pub source: String,
    #[schemars(extend("x-orca-secret" = true))]
    pub value: String,
}

impl std::fmt::Debug for SecretReveal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretReveal")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("source", &self.source)
            .field("value", &"<redacted>")
            .finish()
    }
}

pub async fn get_secret(
    name: &str,
    caller: Option<&ToolDomain>,
) -> anyhow::Result<(String, utils::secret::Secret<String>)> {
    let row = db::pool::Db::process()
        .read(|c| secrets::get(c, name))?
        .ok_or_else(|| anyhow!("no secret named '{name}'"))?;
    let value = if row.backend == INLINE {
        db::pool::Db::process()
            .read(|_| secrets::read_inline_value(&row.name))?
            .ok_or_else(|| anyhow!("inline secret '{}' has no stored value", row.name))?
    } else {
        authorize_vault(&row.backend, &row.ref_path, caller)?;
        secrets::holders::resolve(&row.backend, &row.ref_path, caller).await?
    };
    Ok((row.backend, utils::secret::Secret::new(value)))
}

type WriteLocks = std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>;

static WRITE_LOCKS: std::sync::LazyLock<std::sync::Mutex<WriteLocks>> =
    std::sync::LazyLock::new(Default::default);

struct SecretWriteGuard {
    name: String,
    local: Option<tokio::sync::OwnedMutexGuard<()>>,
    _file: Option<std::fs::File>,
}

impl Drop for SecretWriteGuard {
    fn drop(&mut self) {
        self.local.take();
        let mut locks = WRITE_LOCKS.locked();
        if locks
            .get(&self.name)
            .is_some_and(|l| std::sync::Arc::strong_count(l) == 1)
        {
            locks.remove(&self.name);
        }
    }
}

async fn lock_secret(name: &str) -> anyhow::Result<SecretWriteGuard> {
    let lock = std::sync::Arc::clone(WRITE_LOCKS.locked().entry(name.to_owned()).or_default());
    let local = lock.lock_owned().await;
    let file = match utils::home::orca_home() {
        Some(home) => {
            let path = home.join("locks").join(format!(
                "secret-{}.lock",
                utils::hash::sha256_hex(name.as_bytes())
            ));
            Some(
                utils::task::blocking(
                    || "secret lock".to_owned(),
                    move || -> anyhow::Result<std::fs::File> {
                        if let Some(dir) = path.parent() {
                            std::fs::create_dir_all(dir)?;
                        }
                        let file = std::fs::OpenOptions::new()
                            .create(true)
                            .truncate(false)
                            .write(true)
                            .open(&path)?;
                        file.lock()?;
                        Ok(file)
                    },
                )
                .await??,
            )
        }
        None => None,
    };
    Ok(SecretWriteGuard {
        name: name.to_owned(),
        local: Some(local),
        _file: file,
    })
}

fn backend_epoch(backend: &str) -> anyhow::Result<String> {
    contract::secrets_backend::provider_epoch(backend)
        .ok_or_else(|| anyhow!("no secrets backend '{backend}' is registered on this host"))
}

fn registered(name: &str) -> anyhow::Result<Option<secrets::SecretRecord>> {
    db::pool::Db::process().read(|c| secrets::get(c, name))
}

fn record_in(name: &str) -> anyhow::Result<secrets::SecretRecord> {
    registered(name)?.ok_or_else(|| anyhow!("no secret named '{name}'"))
}

fn ensure_unchanged(before: &secrets::SecretRecord) -> anyhow::Result<()> {
    let after = registered(&before.name)?;
    if after
        .as_ref()
        .map(|r| (&r.backend, &r.ref_path, &r.updated_at))
        != Some((&before.backend, &before.ref_path, &before.updated_at))
    {
        tracing::warn!(
            secret = %before.name,
            backend = %before.backend,
            "secret registration changed during a backend write"
        );
        bail!(
            "secret '{}' was re-registered while its backend write ran; refusing to record it",
            before.name
        );
    }
    Ok(())
}

pub async fn put_secret(name: &str, value: &str) -> anyhow::Result<String> {
    if value.is_empty() {
        bail!("refusing to write an empty value to secret '{name}'");
    }
    let _guard = lock_secret(name).await?;
    let row = db::pool::Db::process().tx(|c| {
        let row = record_in(name)?;
        secrets::ensure_write_allowed(c, name)?;
        if row.backend == "inline" {
            secrets::put_inline_value(c, name, value)?;
        }
        Ok(row)
    })?;
    if row.backend != "inline" {
        let epoch = backend_epoch(&row.backend)?;
        contract::secrets_backend::put(&row.backend, &row.ref_path, value).await?;
        db::pool::Db::process().tx(|c| {
            ensure_unchanged(&row)?;
            secrets::arm_external_restore(c, &row, &epoch)
        })?;
    }
    Ok(row.backend)
}

pub async fn restore_secret(name: &str) -> anyhow::Result<String> {
    let _guard = lock_secret(name).await?;
    let row = db::pool::Db::process().tx(|c| {
        let row = record_in(name)?;
        if row.backend == "inline" {
            secrets::restore_inline_value(c, name)?;
        } else {
            secrets::ensure_external_restore_armed(c, &row, &backend_epoch(&row.backend)?)?;
        }
        Ok(row)
    })?;
    if row.backend != "inline" {
        contract::secrets_backend::restore_previous(&row.backend, &row.ref_path).await?;
        db::pool::Db::process().tx(|_| {
            secrets::disarm_external_restore(name)?;
            ensure_unchanged(&row)
        })?;
    }
    Ok(row.backend)
}

pub(crate) fn authorize_vault(
    backend: &str,
    ref_path: &str,
    caller: Option<&ToolDomain>,
) -> anyhow::Result<()> {
    let policies = vault_policy::load(backend)?;
    if vault_policy::authorize(backend, &policies, ref_path, caller)?
        == vault_policy::VaultAccess::Operator
    {
        tracing::info!(target: "audit", backend = %backend, ref_path = %ref_path, "operator secret resolve");
    }
    Ok(())
}

pub(crate) struct SecretRegistration<'a> {
    pub(crate) id: &'a str,
    pub(crate) source: &'a str,
    pub(crate) path: Option<&'a str>,
    pub(crate) value: Option<&'a str>,
    pub(crate) description: Option<&'a str>,
    pub(crate) caller: Option<&'a ToolDomain>,
}

pub(crate) async fn register(registration: SecretRegistration<'_>) -> anyhow::Result<()> {
    let SecretRegistration {
        id,
        source,
        path,
        value,
        description,
        caller,
    } = registration;
    let stored_path = if source == INLINE {
        ""
    } else {
        let path = path.filter(|p| !p.is_empty()).ok_or_else(|| {
            OrcaError::invalid_field(
                "path",
                format!(
                    "`path` is required for source `{source}`, e.g. `op://orca/<item>/<field>`"
                ),
            )
        })?;
        authorize_vault(source, path, caller)?;
        secrets::ensure_backend_registered(source)?;
        path
    };
    let _guard = lock_secret(id).await?;
    let previous = secrets::refs::get(id)?;
    secrets::refs::publish(&secrets::refs::SecretLocation {
        name: id.to_owned(),
        backend: source.to_owned(),
        ref_path: stored_path.to_owned(),
        description: description.map(str::to_owned),
    })?;
    let stored = db::pool::Db::process().tx(|conn| {
        secrets::upsert(conn, id, source, stored_path, description)?;
        if let Some(value) = value.filter(|_| source == INLINE) {
            secrets::write_inline_value(conn, id, value)?;
        }
        Ok(())
    });
    if let Err(e) = stored {
        if let Err(undo) = secrets::refs::restore(id, previous.as_ref()) {
            tracing::warn!(secret = %id, "the replicated ref could not be rolled back: {undo:#}");
        }
        return Err(e);
    }
    Ok(())
}

fn not_found(key: &str) -> anyhow::Error {
    OrcaError::not_found(format!("no secret '{key}'")).into()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Holders {
    workloads: Vec<String>,
    users: Vec<String>,
}

fn holders(grants: &[SecretAccessGrant]) -> anyhow::Result<Holders> {
    let mut holders = Holders::default();
    for grant in grants {
        match (&grant.principal, grant.access) {
            (GrantPrincipal::Workload { name }, GrantAccess::Read) => {
                holders.workloads.push(name.clone());
            }
            (GrantPrincipal::User { id }, GrantAccess::Read) => {
                holders.users.push(id.as_str().to_owned());
            }
            _ => {
                return Err(OrcaError::invalid_field(
                    "grants",
                    "a grant needs a known principal and `read` access",
                ));
            }
        }
    }
    for list in [&mut holders.workloads, &mut holders.users] {
        list.sort();
        list.dedup();
    }
    Ok(holders)
}

const fn workload_read(holder: String) -> SecretAccessGrant {
    SecretAccessGrant {
        principal: GrantPrincipal::Workload { name: holder },
        access: GrantAccess::Read,
    }
}

const fn user_read(id: Id) -> SecretAccessGrant {
    SecretAccessGrant {
        principal: GrantPrincipal::User { id },
        access: GrantAccess::Read,
    }
}

fn caller_name(ctx: &ToolCtx) -> anyhow::Result<String> {
    ctx.relay_caller()
        .map(|c| c.username)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| anyhow!("no caller identity"))
}

fn set_grants(id: &str, wanted: &Holders, by: &str) -> anyhow::Result<()> {
    db::pool::Db::process().tx(|conn| {
        let current: Vec<String> = secrets::list_grants(conn)?
            .into_iter()
            .filter(|g| g.secret_name == id)
            .map(|g| g.holder)
            .collect();
        for holder in current.iter().filter(|h| !wanted.workloads.contains(h)) {
            secrets::revoke(conn, holder, id)?;
        }
        for holder in wanted.workloads.iter().filter(|h| !current.contains(h)) {
            secrets::grant_checked(conn, holder, id, by)?;
        }
        let users: Vec<String> = secrets::list_user_grants(conn)?
            .into_iter()
            .filter(|(_, name)| name == id)
            .map(|(user, _)| user)
            .collect();
        for user in users.iter().filter(|u| !wanted.users.contains(u)) {
            secrets::revoke_user(conn, user, id)?;
        }
        for user in wanted.users.iter().filter(|u| !users.contains(u)) {
            if identities::users::find_by_id(conn, user)?.is_none() {
                return Err(OrcaError::invalid_field(
                    "grants",
                    format!("no user has the id `{user}`"),
                ));
            }
            secrets::grant_user(conn, user, id, by)?;
        }
        Ok(())
    })?;
    tracing::info!(target: "audit", caller = %by, secret = %id, holders = ?wanted.workloads, users = ?wanted.users, "secret grants set");
    Ok(())
}

fn load_all() -> anyhow::Result<Vec<OrcaSecret>> {
    let store = db::pool::Db::process();
    let (rows, mut ids) = store.read(|conn| Ok((secrets::list(conn)?, secrets::ids(conn)?)))?;
    if rows.iter().any(|row| !ids.contains_key(&row.name)) {
        ids = store.write(|conn| {
            secrets::assign_missing_ids(conn)?;
            secrets::ids(conn)
        })?;
    }
    let grants = store.read(secrets::list_grants)?;
    let user_grants = store.read(secrets::list_user_grants)?;
    rows.into_iter()
        .map(|row| {
            Ok(OrcaSecret {
                id: ids.remove(&row.name).ok_or_else(|| not_found(&row.name))?,
                grants: grants
                    .iter()
                    .filter(|g| g.secret_name == row.name)
                    .map(|g| workload_read(g.holder.clone()))
                    .chain(
                        user_grants
                            .iter()
                            .filter(|(_, name)| *name == row.name)
                            .filter_map(|(user, _)| user.parse().ok().map(user_read)),
                    )
                    .collect(),
                name: row.name,
                source: row.backend,
                path: row.ref_path,
                description: row.description,
                updated_at: row.updated_at,
            })
        })
        .collect()
}

fn load(id: &Id) -> anyhow::Result<OrcaSecret> {
    load_all()?
        .into_iter()
        .find(|secret| secret.id == *id)
        .ok_or_else(|| not_found(id))
}

fn load_named(name: &str) -> anyhow::Result<OrcaSecret> {
    load_all()?
        .into_iter()
        .find(|secret| secret.name == name)
        .ok_or_else(|| not_found(name))
}

pub fn id_named(name: &str) -> anyhow::Result<Id> {
    db::pool::Db::process()
        .read(|c| secrets::id_of(c, name))?
        .ok_or_else(|| not_found(name))
}

fn plan<T>(
    tool: &str,
    field: &str,
    key: &str,
    summary: String,
    changes: Vec<PlannedChange>,
) -> Mutation<T> {
    let plan = ExecutionPlan::generic(tool, serde_json::json!({ field: key }).into())
        .detailed(summary, changes);
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

fn change(id: &str, field: &str, detail: impl Into<String>) -> PlannedChange {
    PlannedChange::new(format!("secrets/{id}.{field}"), "set").with_detail(detail)
}

fn planned_changes(
    id: &str,
    current: Option<&OrcaSecret>,
    changes: &SecretChanges,
) -> Vec<PlannedChange> {
    let mut planned = Vec::new();
    let was = |field: Option<&String>| field.map_or_else(String::new, Clone::clone);
    if let Some(source) = &changes.source {
        planned.push(change(
            id,
            "source",
            format!("{} -> {source}", was(current.map(|c| &c.source))),
        ));
    }
    if let Some(path) = &changes.path {
        planned.push(change(
            id,
            "path",
            format!("{} -> {path}", was(current.map(|c| &c.path))),
        ));
    }
    if changes.description.is_some() {
        planned.push(change(id, "description", "replaced"));
    }
    if changes.value.is_some() {
        planned.push(change(id, "value", "a new value is written"));
    }
    if let Some(grants) = &changes.grants {
        planned.push(change(id, "grants", format!("{} grants", grants.len())));
    }
    planned
}

impl From<SecretDraft> for SecretChanges {
    fn from(draft: SecretDraft) -> Self {
        Self {
            source: Some(draft.source),
            path: draft.path,
            value: draft.value,
            description: draft.description,
            grants: draft.grants,
        }
    }
}

async fn apply(
    id: &str,
    current: Option<OrcaSecret>,
    changes: SecretChanges,
    ctx: &ToolCtx,
) -> anyhow::Result<OrcaSecret> {
    let wanted = changes.grants.as_deref().map(holders).transpose()?;
    let caller_domain = ctx.caller().and_then(|caller| caller.tool_domain);
    let source = changes
        .source
        .clone()
        .or_else(|| current.as_ref().map(|c| c.source.clone()))
        .unwrap_or_else(SecretDraft::orca_default_source);
    let becomes_inline = source == INLINE && current.as_ref().is_none_or(|c| c.source != INLINE);
    if becomes_inline && changes.value.is_none() {
        return Err(OrcaError::invalid_field(
            "value",
            "`value` is required for an `inline` secret",
        ));
    }
    let registers = current.is_none()
        || changes.source.is_some()
        || changes.path.is_some()
        || changes.description.is_some();
    if registers {
        let path = changes
            .path
            .clone()
            .or_else(|| current.as_ref().map(|c| c.path.clone()));
        let description = changes
            .description
            .clone()
            .or_else(|| current.as_ref().and_then(|c| c.description.clone()));
        register(SecretRegistration {
            id,
            source: &source,
            path: path.as_deref(),
            value: changes.value.as_deref(),
            description: description.as_deref(),
            caller: caller_domain.as_ref(),
        })
        .await?;
    }
    if let Some(value) = changes
        .value
        .as_deref()
        .filter(|_| !(registers && source == INLINE))
    {
        put_secret(id, value).await?;
    }
    if let Some(wanted) = wanted {
        set_grants(id, &wanted, &caller_name(ctx)?)?;
    }
    load_named(id)
}

impl ResourceStore<Self> for OrcaSecret {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((load_all()?, Vec::new())) })
    }
}

impl Resource for OrcaSecret {
    type Item = Self;
    type Filter = SecretFilter;
    type SortKey = SecretSortKey;
    type Store = Self;
    type Key = SecretKey;
    type Draft = SecretDraft;
    type Changes = SecretChanges;
    const READ_ROLE: &'static str = "admin";
    const WRITE_ROLE: &'static str = "super-admin";
    const STDIN_FIELDS: &'static [StdinField] = &[StdinField {
        field: "value",
        flag: "value-stdin",
    }];

    fn check_bulk_changes(changes: &SecretChanges) -> anyhow::Result<()> {
        if changes.value.is_some() {
            return Err(OrcaError::invalid_field(
                "value",
                "a value is set by a PATCH of one secret, never a bulk patch",
            ));
        }
        Ok(())
    }

    fn get(key: SecretKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { load(&key.id) })
    }

    fn create(draft: SecretDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            secrets::ensure_valid_name(&draft.name)
                .map_err(|e| OrcaError::invalid_field("name", e.to_string()))?;
            if load_named(&draft.name).is_ok() {
                return Err(OrcaError::conflict(format!(
                    "a secret named '{}' already exists; patch it instead",
                    draft.name
                ))
                .into());
            }
            let id = draft.name.clone();
            let changes = SecretChanges::from(draft);
            if let Some(grants) = &changes.grants {
                holders(grants)?;
            }
            if ctx.dry_run() {
                let planned = planned_changes(&id, None, &changes);
                return Ok(plan(
                    Self::TOOLS.create.name,
                    "name",
                    &id,
                    format!("secret `{id}` would be created"),
                    planned,
                ));
            }
            Ok(Mutation::Applied {
                value: apply(&id, None, changes, ctx).await?,
            })
        })
    }

    fn upsert(draft: SecretDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            secrets::ensure_valid_name(&draft.name)
                .map_err(|e| OrcaError::invalid_field("name", e.to_string()))?;
            let id = draft.name.clone();
            let current = load_named(&id).ok();
            let changes = SecretChanges::from(draft);
            if let Some(grants) = &changes.grants {
                holders(grants)?;
            }
            if ctx.dry_run() {
                let planned = planned_changes(&id, current.as_ref(), &changes);
                let verdict = if current.is_some() {
                    "replaced"
                } else {
                    "created"
                };
                return Ok(plan(
                    Self::TOOLS.upsert.name,
                    "name",
                    &id,
                    format!("secret `{id}` would be {verdict}"),
                    planned,
                ));
            }
            Ok(Mutation::Applied {
                value: apply(&id, current, changes, ctx).await?,
            })
        })
    }

    fn patch(
        key: SecretKey,
        changes: SecretChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = load(&key.id)?;
            let name = current.name.clone();
            if let Some(grants) = &changes.grants {
                holders(grants)?;
            }
            if ctx.dry_run() {
                let planned = planned_changes(&name, Some(&current), &changes);
                return Ok(plan(
                    Self::TOOLS.patch.name,
                    "id",
                    &key.id,
                    format!("secret `{name}` would change as listed"),
                    planned,
                ));
            }
            Ok(Mutation::Applied {
                value: apply(&name, Some(current), changes, ctx).await?,
            })
        })
    }

    fn delete(key: SecretKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = load(&key.id)?;
            let name = current.name.clone();
            if ctx.dry_run() {
                let removed = PlannedChange::new(format!("secrets/{name}"), "delete");
                return Ok(plan(
                    Self::TOOLS.delete.name,
                    "id",
                    &key.id,
                    format!("secret `{name}` would be deleted; an external source keeps its value"),
                    vec![removed],
                ));
            }
            let _guard = lock_secret(&name).await?;
            secrets::refs::forget(&name)?;
            db::pool::Db::process().tx(|conn| secrets::delete(conn, &name))?;
            Ok(Mutation::Applied { value: current })
        })
    }
}

impl SubResource for SecretReveal {
    type Of = OrcaSecret;
    type Body = SecretRevealBody;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "super-admin";
    const SENSITIVE: bool = true;

    fn reason(body: &SecretRevealBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: SecretKey,
        _body: SecretRevealBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = load(&key.id)?.name;
            let row = db::pool::Db::process()
                .read(|c| secrets::get(c, &name))?
                .ok_or_else(|| not_found(&name))?;
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOL.name,
                    "id",
                    &key.id,
                    format!("the value of `{name}` would be read"),
                    Vec::new(),
                ));
            }
            if row.backend != INLINE {
                crate::secret_refs::authorize_ref(&row.backend, &row.ref_path, None).await?;
            }
            let (source, value) = get_secret(&name, None).await?;
            Ok(Mutation::Applied {
                value: Self {
                    id: key.id,
                    name,
                    source,
                    value: value.expose_secret().clone(),
                },
            })
        })
    }
}

fn record_reveal(audit: SubResourceAudit) -> BoxFuture<'static, anyhow::Result<()>> {
    Box::pin(db::pool::Db::process().write_async(move |conn| {
        let audit = SubResourceAudit {
            id: secrets::name_of(conn, &audit.id)?.unwrap_or_else(|| audit.id.clone()),
            ..audit
        };
        secrets::reveals::record(conn, &audit)
    }))
}

inventory::submit! {
    SubResourceAuditStore { tool: SecretReveal::TOOL.name, record: record_reveal }
}

#[cfg(test)]
mod tests {
    use contract::resource::Query;

    use super::*;

    fn inline(id: &'static str, value: &'static str) -> SecretRegistration<'static> {
        SecretRegistration {
            id,
            source: INLINE,
            path: None,
            value: Some(value),
            description: None,
            caller: None,
        }
    }

    fn external(
        id: &'static str,
        source: &'static str,
        path: &'static str,
    ) -> SecretRegistration<'static> {
        SecretRegistration {
            id,
            source,
            path: Some(path),
            value: None,
            description: None,
            caller: None,
        }
    }

    #[tokio::test]
    async fn lock_file_path_never_escapes_the_locks_dir() {
        let home = utils::home::orca_home().expect("orca home");
        for name in ["../escape-x", "a/b", "w"] {
            let guard = lock_secret(name).await.expect("lock");
            let expected = home.join("locks").join(format!(
                "secret-{}.lock",
                utils::hash::sha256_hex(name.as_bytes())
            ));
            assert!(expected.is_file(), "{name}: {}", expected.display());
            drop(guard);
        }
        assert!(!home.join("escape-x.lock").exists());
        assert!(!home.join("locks").join("secret-a").exists());
    }

    #[test]
    fn secret_reads_need_admin_and_writes_super_admin() {
        use contract::OrcaToolDef;
        use tool_registry::resource::{
            CreateTool, DeleteTool, GetTool, ListTool, PatchTool, SubPostTool,
        };
        assert_eq!(
            <ListTool<OrcaSecret> as OrcaToolDef>::REQUIRED_ROLE,
            "admin"
        );
        assert_eq!(<GetTool<OrcaSecret> as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(
            <CreateTool<OrcaSecret> as OrcaToolDef>::REQUIRED_ROLE,
            "super-admin"
        );
        assert_eq!(
            <PatchTool<OrcaSecret> as OrcaToolDef>::REQUIRED_ROLE,
            "super-admin"
        );
        assert_eq!(
            <DeleteTool<OrcaSecret> as OrcaToolDef>::REQUIRED_ROLE,
            "super-admin"
        );
        assert_eq!(
            <SubPostTool<SecretReveal> as OrcaToolDef>::NAME,
            "secrets.reveals.create"
        );
        assert_eq!(
            <SubPostTool<SecretReveal> as OrcaToolDef>::REQUIRED_ROLE,
            "super-admin"
        );
        const { assert!(<SubPostTool<SecretReveal> as OrcaToolDef>::SENSITIVE) };
        const { assert!(!<CreateTool<OrcaSecret> as OrcaToolDef>::REMOTE_OK) };
        const { assert!(!<SubPostTool<SecretReveal> as OrcaToolDef>::REMOTE_OK) };
    }

    #[test]
    fn a_bulk_patch_refuses_a_value_at_its_field() {
        let changes = SecretChanges {
            value: Some("hunter2".to_owned()),
            ..SecretChanges::default()
        };
        let field = OrcaSecret::check_bulk_changes(&changes)
            .err()
            .and_then(|e| e.downcast_ref::<OrcaError>().and_then(|e| e.field.clone()));
        assert_eq!(field.as_deref(), Some("value"));
        let described = SecretChanges {
            description: Some("d".to_owned()),
            ..SecretChanges::default()
        };
        assert!(OrcaSecret::check_bulk_changes(&described).is_ok());
    }

    #[tokio::test]
    async fn onepassword_refs_outside_a_served_vault_are_refused() {
        let registration = external(
            "lidarr.lidarr.api_key",
            "onepassword",
            "op://Homelab/jomfhaddllyuwp2yiibfsn4eba/api key",
        );
        let Err(err) = register(registration).await else {
            panic!("a ref outside the orca vault must be refused");
        };
        assert!(err.to_string().contains("no vault 'Homelab'"), "{err}");
    }

    #[tokio::test]
    async fn registering_an_unknown_source_is_refused() {
        let Err(err) = register(external("s", "nope", "x://y")).await else {
            panic!("unregistered backend must be rejected");
        };
        let err = err.to_string();
        assert!(err.contains("'nope' is not registered"), "{err}");
    }

    #[tokio::test]
    async fn external_backend_upserts_and_reports_missing_registry_on_read() {
        struct Upsertable;
        #[async_trait::async_trait]
        impl contract::secrets_backend::SecretsBackend for Upsertable {
            fn name(&self) -> &'static str {
                "upsert-test-backend"
            }
            async fn resolve(&self, _ref_path: &str) -> anyhow::Result<String> {
                anyhow::bail!("unused")
            }
        }
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            contract::secrets_backend::register_provider(std::sync::Arc::new(Upsertable)).unwrap();
            register(external(
                "gh",
                "upsert-test-backend",
                "op://Personal/orca-gh/token",
            ))
            .await
            .expect("external-backend registration succeeds");
            assert!(contract::secrets_backend::deregister_provider(
                "upsert-test-backend"
            ));

            let err = get_secret("gh", None)
                .await
                .expect_err("no backend registered");
            assert!(
                err.to_string().contains("no secrets backend"),
                "unexpected error: {err}"
            );
        })
        .await;
    }

    struct WriteBackend {
        caps: contract::secrets_backend::BackendCapabilities,
        puts: std::sync::Mutex<Vec<(String, String)>>,
        restores: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for WriteBackend {
        fn name(&self) -> &str {
            if self.caps.put.is_available() {
                "auth-test-writable"
            } else {
                "auth-test-readonly"
            }
        }
        async fn resolve(&self, _ref_path: &str) -> anyhow::Result<String> {
            Ok(String::new())
        }
        async fn capabilities(&self) -> contract::secrets_backend::BackendCapabilities {
            self.caps.clone()
        }
        async fn put(&self, ref_path: &str, value: &str) -> anyhow::Result<()> {
            self.puts
                .lock()
                .unwrap()
                .push((ref_path.to_owned(), value.to_owned()));
            Ok(())
        }
        async fn restore_previous(&self, ref_path: &str) -> anyhow::Result<()> {
            self.restores.lock().unwrap().push(ref_path.to_owned());
            Ok(())
        }
    }

    fn write_backend(
        caps: contract::secrets_backend::BackendCapabilities,
    ) -> std::sync::Arc<WriteBackend> {
        std::sync::Arc::new(WriteBackend {
            caps,
            puts: std::sync::Mutex::default(),
            restores: std::sync::Mutex::default(),
        })
    }

    #[tokio::test]
    async fn put_and_restore_route_through_the_secret_backend() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            inline_put_and_restore_round_trip().await;
            let (writable, readonly) = seed_external_backends().await;
            writable_backend_puts_and_restores(&writable).await;
            readonly_backend_refuses_puts(&readonly).await;
            secure_mode_blocks_writes(&writable).await;
            contract::secrets_backend::deregister_provider("auth-test-writable");
            contract::secrets_backend::deregister_provider("auth-test-readonly");
        })
        .await;
    }

    async fn inline_put_and_restore_round_trip() {
        register(inline("s", "one")).await.expect("seed inline");
        assert_eq!(put_secret("s", "two").await.unwrap(), "inline");
        assert_eq!(
            get_secret("s", None).await.unwrap().1.expose_secret(),
            "two"
        );
        restore_secret("s").await.unwrap();
        assert_eq!(
            get_secret("s", None).await.unwrap().1.expose_secret(),
            "one"
        );
        assert!(restore_secret("s").await.is_err());
        assert_eq!(
            get_secret("s", None).await.unwrap().1.expose_secret(),
            "one"
        );
        put_secret("s", "two").await.unwrap();
        register(inline("s", "three"))
            .await
            .expect("re-register inline");
        assert!(restore_secret("s").await.is_err());
        assert_eq!(
            get_secret("s", None).await.unwrap().1.expose_secret(),
            "three"
        );
        assert!(put_secret("s", "").await.is_err());
    }

    async fn seed_external_backends() -> (std::sync::Arc<WriteBackend>, std::sync::Arc<WriteBackend>)
    {
        use contract::secrets_backend::BackendCapabilities;
        let writable = write_backend(BackendCapabilities::writable());
        contract::secrets_backend::register_provider(std::sync::Arc::<WriteBackend>::clone(
            &writable,
        ))
        .unwrap();
        let readonly = write_backend(BackendCapabilities::write_unavailable(
            "service account is read-only",
        ));
        contract::secrets_backend::register_provider(std::sync::Arc::<WriteBackend>::clone(
            &readonly,
        ))
        .unwrap();
        for (name, backend) in [("w", "auth-test-writable"), ("r", "auth-test-readonly")] {
            let path = format!("op://v/{name}/password");
            register(SecretRegistration {
                id: name,
                source: backend,
                path: Some(&path),
                value: None,
                description: None,
                caller: None,
            })
            .await
            .expect("seed external");
        }
        (writable, readonly)
    }

    async fn writable_backend_puts_and_restores(writable: &std::sync::Arc<WriteBackend>) {
        assert!(restore_secret("w").await.is_err());
        put_secret("w", "new").await.unwrap();
        restore_secret("w").await.unwrap();
        let err = restore_secret("w").await.unwrap_err().to_string();
        assert!(err.contains("no previous value"), "{err}");
        put_secret("w", "again").await.unwrap();
        register(external("w", "auth-test-writable", "op://v/w/password"))
            .await
            .expect("re-register external");
        assert!(restore_secret("w").await.is_err());
        writable.puts.lock().unwrap().pop();
        put_secret("w", "epoch").await.unwrap();
        assert!(contract::secrets_backend::deregister_provider(
            "auth-test-writable"
        ));
        contract::secrets_backend::register_provider(std::sync::Arc::<WriteBackend>::clone(
            writable,
        ))
        .unwrap();
        let err = restore_secret("w").await.unwrap_err().to_string();
        assert!(err.contains("no previous value"), "{err}");
        writable.puts.lock().unwrap().pop();
        assert!(!WRITE_LOCKS.lock().unwrap().contains_key("w"));
        assert_eq!(
            *writable.puts.lock().unwrap(),
            vec![("op://v/w/password".to_owned(), "new".to_owned())]
        );
        assert_eq!(
            *writable.restores.lock().unwrap(),
            vec!["op://v/w/password"]
        );
    }

    async fn readonly_backend_refuses_puts(readonly: &WriteBackend) {
        let err = put_secret("r", "new").await.unwrap_err().to_string();
        assert!(err.contains("service account is read-only"), "{err}");
        assert!(readonly.puts.lock().unwrap().is_empty());
        let caps = secrets::backend_capabilities("auth-test-readonly")
            .await
            .unwrap();
        assert!(!caps.put.is_available());
        assert!(
            secrets::backend_capabilities("inline")
                .await
                .unwrap()
                .put
                .is_available()
        );
    }

    async fn secure_mode_blocks_writes(writable: &WriteBackend) {
        db::pool::Db::process()
            .write(|c| {
                c.execute(
                    "INSERT INTO mesh_self (id, secure, set_at) VALUES (1, 0, 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(put_secret("w", "blocked").await.is_err());
        assert!(restore_secret("w").await.is_err());
        assert!(put_secret("s", "blocked").await.is_err());
        assert_eq!(writable.puts.lock().unwrap().len(), 1);
        assert_eq!(writable.restores.lock().unwrap().len(), 1);
    }

    fn admin(role: &str) -> ToolCtx {
        let mut ctx = ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()));
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: format!("u_{role}"),
            username: role.to_owned(),
            role: role.to_owned(),
            can_mutate: true,
            tool_domain: None,
        }));
        ctx
    }

    fn draft(name: &str, value: &str, grants: Option<Vec<SecretAccessGrant>>) -> SecretDraft {
        SecretDraft {
            name: name.to_owned(),
            source: INLINE.to_owned(),
            path: None,
            value: Some(value.to_owned()),
            description: Some("probe".to_owned()),
            grants,
        }
    }

    fn applied<T>(mutation: anyhow::Result<Mutation<T>>) -> T {
        match mutation {
            Ok(Mutation::Applied { value }) => value,
            Ok(Mutation::Plan { .. } | Mutation::Unknown) => panic!("expected an applied change"),
            Err(e) => panic!("{e:#}"),
        }
    }

    fn key(name: &str) -> SecretKey {
        SecretKey {
            id: id_named(name).unwrap(),
        }
    }

    fn reveal_args(
        name: &str,
        reason: &str,
    ) -> tool_registry::resource::PostArgs<SecretKey, SecretRevealBody> {
        tool_registry::resource::PostArgs {
            key: key(name),
            body: SecretRevealBody {
                reason: reason.to_owned(),
            },
        }
    }

    #[tokio::test]
    async fn a_secret_is_created_listed_patched_and_deleted_without_its_value() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            let ctx = admin("super-admin");
            let created = applied(OrcaSecret::create(draft("app.token", "v1", None), &ctx).await);
            assert_eq!(
                (created.name.as_str(), created.source.as_str()),
                ("app.token", INLINE)
            );

            let listed = serde_json::to_string(
                &OrcaSecret::list(
                    Query::<OrcaSecret> {
                        cursor: None,
                        limit: None,
                        q: Some("app".to_owned()),
                        filter: SecretFilter::default(),
                        sort: None,
                    },
                    &ctx,
                )
                .await
                .unwrap(),
            )
            .unwrap();
            assert!(
                listed.contains("app.token") && !listed.contains("v1"),
                "{listed}"
            );
            assert!(
                OrcaSecret::create(draft("app.token", "v2", None), &ctx)
                    .await
                    .is_err()
            );
            let changes = SecretChanges {
                value: Some("v2".to_owned()),
                ..SecretChanges::default()
            };
            applied(OrcaSecret::patch(key("app.token"), changes, &ctx).await);
            assert_eq!(
                get_secret("app.token", None)
                    .await
                    .unwrap()
                    .1
                    .expose_secret(),
                "v2"
            );
            restore_secret("app.token").await.unwrap();
            assert_eq!(
                get_secret("app.token", None)
                    .await
                    .unwrap()
                    .1
                    .expose_secret(),
                "v1"
            );
            applied(OrcaSecret::delete(key("app.token"), &ctx).await);
            assert!(
                OrcaSecret::get(
                    SecretKey {
                        id: created.id.clone()
                    },
                    &ctx
                )
                .await
                .is_err()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_created_secret_has_a_uuid_found_by_id_and_by_name() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            let ctx = admin("super-admin");
            let created = applied(OrcaSecret::create(draft("app.token", "v1", None), &ctx).await);
            assert!(utils::id::is_uuidv7(&created.id));
            let got = OrcaSecret::get(
                SecretKey {
                    id: created.id.clone(),
                },
                &ctx,
            )
            .await
            .unwrap();
            assert_eq!(got.name, "app.token");
            let by_name = OrcaSecret::list(
                Query::<OrcaSecret> {
                    cursor: None,
                    limit: None,
                    q: None,
                    filter: SecretFilter {
                        name: Some("app.token".to_owned()),
                        ..SecretFilter::default()
                    },
                    sort: None,
                },
                &ctx,
            )
            .await
            .unwrap();
            assert_eq!(
                by_name.items.iter().map(|s| &s.id).collect::<Vec<_>>(),
                vec![&created.id]
            );
            assert_eq!(id_named("app.token").unwrap(), created.id);
        })
        .await;
    }

    #[tokio::test]
    async fn a_dry_run_plans_without_writing_or_echoing_the_value() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            let mut ctx = admin("super-admin");
            ctx.set_dry_run(true);
            let planned = OrcaSecret::create(draft("dry.token", "hunter2", None), &ctx).await;
            let Ok(Mutation::Plan { plan }) = planned else {
                panic!("expected a plan");
            };
            assert!(!serde_json::to_string(&plan).unwrap().contains("hunter2"));
            assert!(id_named("dry.token").is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn grants_are_a_field_patched_on_the_secret() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            let ctx = admin("super-admin");
            applied(OrcaSecret::create(draft("shared.token", "v", None), &ctx).await);
            let shared = || key("shared.token");
            let grant = |id: &str| workload_read(id.to_owned());
            let set = |grants: Vec<SecretAccessGrant>| SecretChanges {
                grants: Some(grants),
                ..SecretChanges::default()
            };
            let granted = applied(
                OrcaSecret::patch(shared(), set(vec![grant("plex"), grant("sonarr")]), &ctx).await,
            );
            assert_eq!(granted.grants, vec![grant("plex"), grant("sonarr")]);
            let narrowed =
                applied(OrcaSecret::patch(shared(), set(vec![grant("sonarr")]), &ctx).await);
            assert_eq!(narrowed.grants, vec![grant("sonarr")]);
            let to_user = SecretAccessGrant {
                principal: GrantPrincipal::User { id: Id::mint() },
                access: GrantAccess::Read,
            };
            let err = OrcaSecret::patch(shared(), set(vec![to_user]), &ctx)
                .await
                .err();
            let field = err
                .as_ref()
                .and_then(|e| e.downcast_ref::<OrcaError>())
                .and_then(|e| e.field.clone());
            assert_eq!(field.as_deref(), Some("grants"));
            assert_eq!(
                load_named("shared.token").unwrap().grants,
                vec![grant("sonarr")]
            );
            let user = Id::mint();
            db::pool::Db::process()
                .write(|conn| {
                    identities::users::insert(
                        conn,
                        &identities::users::NewUser {
                            id: user.as_str(),
                            username: "amy",
                            password_hash: "h",
                            role: "user",
                            now: "t",
                        },
                    )
                })
                .unwrap();
            let amy = user_read(user);
            let both = applied(
                OrcaSecret::patch(shared(), set(vec![grant("sonarr"), amy.clone()]), &ctx).await,
            );
            assert_eq!(both.grants, vec![grant("sonarr"), amy]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_reveal_returns_the_value_and_records_who_why_and_which() {
        use contract::OrcaTool as _;
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            let ctx = admin("super-admin");
            applied(OrcaSecret::create(draft("seen.token", "s3cret", None), &ctx).await);
            let revealed = applied(
                tool_registry::resource::SubPostTool::<SecretReveal>::run(
                    reveal_args("seen.token", "orca secrets run make"),
                    &ctx,
                )
                .await,
            );
            assert_eq!(revealed.value, "s3cret");
            assert!(!format!("{revealed:?}").contains("s3cret"));
            let audits = db::pool::Db::process()
                .read(|c| secrets::reveals::list(c, "seen.token"))
                .unwrap();
            assert_eq!(audits.len(), 1);
            assert_eq!(audits[0].actor, "super-admin");
            assert_eq!(audits[0].reason, "orca secrets run make");
            assert_eq!(
                audits[0].outcome,
                contract::resource::RevealOutcome::Allowed
            );
            let unexplained = tool_registry::resource::SubPostTool::<SecretReveal>::run(
                reveal_args("seen.token", ""),
                &ctx,
            )
            .await;
            assert!(unexplained.is_err());
            for mcp in [true, false] {
                let mut below = admin("admin");
                below.set_via_mcp(mcp);
                let refused = tool_registry::resource::SubPostTool::<SecretReveal>::run(
                    reveal_args("seen.token", "curious"),
                    &below,
                )
                .await;
                assert!(refused.is_err());
            }
            let audits = db::pool::Db::process()
                .read(|c| secrets::reveals::list(c, "seen.token"))
                .unwrap();
            assert_eq!(audits.len(), 3);
            assert!(
                audits[1..]
                    .iter()
                    .all(|a| a.outcome == contract::resource::RevealOutcome::Denied
                        && a.actor == "admin")
            );
        })
        .await;
    }
}
