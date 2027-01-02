use anyhow::{Result, anyhow, bail};
use contract::account::{AccountKind, CreateRequest, DeleteRequest, NonEmpty, UpdateRequest};
use contract::api::{Mutation, Singleton};
use contract::paging::{Page, PageParams};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{
    Listed, Resource, ResourceDecl, ResourceStore, SubList, SubResource, SubResourceDecl,
};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;
use utils::id::Id;

use super::rotate::{self, AccountRotateReport, AccountVerifyReport, Scrub};
use super::store::{
    self, Account, AccountHolder, AccountListFilter, AccountSortKey, AccountState, Rotation,
};

#[orca::object(args, no_default, description = "Address an account by id.")]
pub struct AccountKey {
    #[arg(long)]
    pub id: Id,
}

fn parse_kind(s: &str) -> Result<AccountKind, String> {
    match serde_json::from_value(serde_json::Value::String(s.to_owned())) {
        Ok(AccountKind::Unknown) | Err(_) => Err(format!(
            "unknown account kind '{s}' (os_user, app_user, api_key, service_token, ssh_key)"
        )),
        Ok(kind) => Ok(kind),
    }
}

#[orca::object(args, no_default, description = "A new account on a unit.")]
pub struct AccountDraft {
    #[arg(long)]
    pub unit_id: Id,
    #[arg(long)]
    pub name: String,
    #[arg(long, value_parser = parse_kind)]
    pub kind: AccountKind,
    #[arg(long)]
    pub provider: String,
    #[arg(long)]
    pub secret_ref: String,
    #[arg(long = "role", action = clap::ArgAction::Append)]
    #[orca(default)]
    pub roles: Vec<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "The provider creates it on the unit from the secret's current value."
    )]
    pub managed: bool,
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[orca(default)]
    pub tags: Vec<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The orca user this app login belongs to. Owning it is the authority to reveal or rotate it through `users/{id}/credentials`. Only an `app_user` account can have an owner."
    )]
    pub owner_user_id: Option<Id>,
}

#[orca::object(
    args,
    default,
    description = "The account fields to set; every omitted field is left as it is."
)]
pub struct AccountChanges {
    #[arg(long = "role", action = clap::ArgAction::Append)]
    #[orca(optional)]
    pub roles: Option<Vec<String>>,
    #[arg(long)]
    #[orca(optional)]
    pub enabled: Option<bool>,
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[orca(optional)]
    pub tags: Option<Vec<String>>,
    #[arg(long)]
    #[orca(optional, description = "Hand this app login to another orca user.")]
    pub owner_user_id: Option<Id>,
    #[arg(long)]
    #[orca(default, description = "Take this app login away from its owner.")]
    pub clear_owner: bool,
}

#[orca::object(
    args,
    no_default,
    description = "A unit that holds the account's credential in a provider setting."
)]
pub struct AccountHolderBody {
    #[arg(long)]
    pub consumer_unit_id: Id,
    #[arg(long)]
    pub provider: String,
    #[arg(long)]
    pub setting: String,
}

#[orca::object(
    args,
    no_default,
    description = "The holder binding to forget. The unit's setting is not changed."
)]
pub struct AccountUnbindBody {
    #[arg(long)]
    pub consumer_unit_id: Id,
    #[arg(long)]
    pub setting: String,
}

#[orca::object(copy, description = "Whether the holder binding was forgotten.")]
pub struct AccountUnbound {
    pub deleted: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct AccountRotate;

#[derive(Debug, Clone, Copy)]
pub struct AccountRecover;

#[derive(Debug, Clone, Copy)]
pub struct AccountVerify;

#[derive(Debug, Clone, Copy)]
pub struct AccountBind;

#[derive(Debug, Clone, Copy)]
pub struct AccountUnbind;

#[derive(Debug, Clone, Copy)]
pub struct AccountHolders;

#[derive(Debug, Clone, Copy)]
pub struct AccountRotations;

fn caller_name(ctx: &ToolCtx) -> String {
    ctx.relay_caller().map(|c| c.username).unwrap_or_default()
}

pub(crate) fn load(id: &Id) -> Result<Account> {
    store::require(id)
}

fn insert_foreign_holder(holder: &AccountHolder) -> Result<()> {
    let account = store::require(&holder.account_id)?;
    if account.unit_id == holder.consumer_unit_id {
        return Err(OrcaError::invalid_field(
            "consumerUnitId",
            "the owning unit cannot also hold its own account",
        ));
    }
    store::insert_holder(holder)
}

fn now() -> utils::time::Timestamp {
    utils::time::now()
}

pub(crate) fn audit_failure<T>(
    ctx: &ToolCtx,
    action: &str,
    id: &str,
    result: Result<T>,
) -> Result<T> {
    if let Err(e) = &result {
        let error = scrub::redact_values(&format!("{e:#}"), &[]);
        tracing::warn!(target: "audit", caller = %caller_name(ctx), id = %id, error = %error, "{action} failed");
    }
    result
}

async fn scrub_for(secret_ref: &str) -> Scrub {
    match crate::secrets::get_secret(secret_ref, None).await {
        Ok((_, value)) => Scrub::of([&value]),
        Err(_) => Scrub::of([]),
    }
}

pub(crate) fn ensure_secret_exists(secret_ref: &str) -> Result<()> {
    if db::pool::Db::process()
        .read(|c| secrets::get(c, secret_ref))?
        .is_none()
    {
        bail!("the secret '{secret_ref}' this account references no longer exists");
    }
    Ok(())
}

async fn ensure_provider_serves(provider: &str, kind: AccountKind) -> Result<()> {
    let decl = rotate::provider_named(provider)?.decl().await?;
    if !decl.account_kinds.contains(&kind) {
        return Err(OrcaError::invalid_field(
            "kind",
            format!("account provider '{provider}' does not manage {kind:?} accounts"),
        ));
    }
    Ok(())
}

fn ensure_owner_allowed(kind: AccountKind, owner: &Id) -> Result<()> {
    if kind != AccountKind::AppUser {
        return Err(OrcaError::invalid_field(
            "ownerUserId",
            "only an app_user account can belong to a person",
        ));
    }
    if db::pool::Db::process()
        .read(|c| identities::users::find_by_id(c, owner.as_str()))?
        .is_none()
    {
        return Err(OrcaError::invalid_field(
            "ownerUserId",
            format!("no orca user has the id {owner}"),
        ));
    }
    Ok(())
}

fn plan<T>(tool: &str, id: &str, summary: String, changes: Vec<PlannedChange>) -> Mutation<T> {
    let plan = ExecutionPlan::generic(tool, serde_json::json!({ "id": id }).into())
        .detailed(summary, changes);
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

async fn create(draft: AccountDraft) -> Result<Account> {
    let name: NonEmpty = draft.name.parse().map_err(anyhow::Error::msg)?;
    if let Some(owner) = &draft.owner_user_id {
        ensure_owner_allowed(draft.kind, owner)?;
    }
    ensure_provider_serves(&draft.provider, draft.kind).await?;
    let created_at = now();
    let mut account = Account {
        id: Id::mint(),
        unit_id: draft.unit_id,
        name: name.to_string(),
        kind: draft.kind,
        provider: draft.provider,
        roles: draft.roles,
        secret_ref: draft.secret_ref,
        managed: draft.managed,
        enabled: true,
        state: if draft.managed {
            AccountState::Pending
        } else {
            AccountState::Active
        },
        tags: draft.tags,
        created_at,
        updated_at: created_at,
        owner_user_id: draft.owner_user_id,
    };
    db::table::in_transaction(|_| {
        db::pool::Db::process()
            .read(|c| {
                secrets::ensure_write_allowed(c, &account.secret_ref)?;
                secrets::get(c, &account.secret_ref)
            })?
            .ok_or_else(|| anyhow!("no secret named '{}'", account.secret_ref))?;
        if let Some(clash) = store::conflict(&account.unit_id, &account.name, &account.secret_ref)?
        {
            bail!(clash);
        }
        store::insert(&account)
    })?;
    if !account.managed {
        return Ok(account);
    }
    let created = async {
        let (_, value) = crate::secrets::get_secret(&account.secret_ref, None).await?;
        let scrub = Scrub::of([&value]);
        rotate::provider_named(&account.provider)?
            .create(CreateRequest {
                account: account.owner_ref()?,
                kind: account.kind,
                roles: account.roles.clone(),
                secret: Some(value),
                dry_run: false,
            })
            .await
            .map_err(|e| anyhow!(scrub.error(&e)))
    }
    .await;
    if let Err(e) = created {
        return match store::delete(&account.id) {
            Ok(_) => Err(e),
            Err(db) => Err(anyhow!(
                "{e:#}; the pending account record {} could not be removed: {db:#}",
                account.id
            )),
        };
    }
    account.state = AccountState::Active;
    account.updated_at = now();
    store::update(&account).map_err(|e| {
        anyhow!(
            "the account was created on unit {} but its orca record {} is still pending: {e:#}",
            account.unit_id,
            account.id
        )
    })?;
    Ok(account)
}

async fn update(id: &Id, changes: AccountChanges, ctx: &ToolCtx) -> Result<Account> {
    let mut account = load(id)?;
    if changes.clear_owner && changes.owner_user_id.is_some() {
        return Err(OrcaError::invalid_field(
            "clearOwner",
            "give an owner or clear it, not both",
        ));
    }
    if let Some(owner) = &changes.owner_user_id {
        ensure_owner_allowed(account.kind, owner)?;
    }
    let unit_change = changes.roles.as_ref().is_some_and(|r| *r != account.roles)
        || changes.enabled.is_some_and(|e| e != account.enabled);
    let applied_on_unit = account.managed && unit_change;
    if applied_on_unit {
        let scrub = scrub_for(&account.secret_ref).await;
        rotate::provider_named(&account.provider)?
            .update(UpdateRequest {
                account: account.owner_ref()?,
                roles: changes.roles.clone(),
                enabled: changes.enabled,
                dry_run: false,
            })
            .await
            .map_err(|e| anyhow!(scrub.error(&e)))?;
    }
    if let Some(roles) = changes.roles {
        account.roles = roles;
    }
    if let Some(enabled) = changes.enabled {
        account.enabled = enabled;
    }
    if let Some(tags) = changes.tags {
        account.tags = tags;
    }
    let owner_from = account.owner_user_id.clone();
    if changes.clear_owner {
        account.owner_user_id = None;
    } else if let Some(owner) = changes.owner_user_id {
        account.owner_user_id = Some(owner);
    }
    if owner_from != account.owner_user_id {
        tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, owner_from = ?owner_from, owner_to = ?account.owner_user_id, "account owner change");
    }
    account.updated_at = now();
    store::update(&account).map_err(|e| {
        if applied_on_unit {
            anyhow!(
                "unit {} was updated but the orca record for account {} was not: {e:#}",
                account.unit_id,
                account.id
            )
        } else {
            e
        }
    })?;
    Ok(account)
}

async fn delete(id: &Id) -> Result<Account> {
    let account = load(id)?;
    let holders = store::holders_of(&account.id)?;
    let running = store::running_rotation(&account.id)?;
    if let Some(r) = running {
        bail!(
            "account {} has an unfinished rotation {}; recover it first",
            account.id,
            r.id
        );
    }
    if !holders.is_empty() {
        let list: Vec<String> = holders
            .iter()
            .map(|h| {
                format!(
                    "unit {} ({}, {})",
                    h.consumer_unit_id, h.provider, h.setting
                )
            })
            .collect();
        bail!(
            "account {} is still held by {}; unbind those holders first",
            account.id,
            list.join(", ")
        );
    }
    if account.managed {
        let scrub = scrub_for(&account.secret_ref).await;
        rotate::provider_named(&account.provider)?
            .delete(DeleteRequest {
                account: account.owner_ref()?,
                dry_run: false,
            })
            .await
            .map_err(|e| anyhow!(scrub.error(&e)))?;
    }
    store::delete(&account.id).map_err(|e| {
        if account.managed {
            anyhow!(
                "account {} was deleted from unit {} but its orca record remains: {e:#}",
                account.id,
                account.unit_id
            )
        } else {
            e
        }
    })?;
    Ok(account)
}

impl ResourceStore<Self> for Account {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async {
            let accounts = store::list(&store::AccountFilter::default())?;
            Ok((accounts, Vec::new()))
        })
    }
}

impl Resource for Account {
    type Item = Self;
    type Filter = AccountListFilter;
    type SortKey = AccountSortKey;
    type Store = Self;
    type Key = AccountKey;
    type Draft = AccountDraft;
    type Changes = AccountChanges;
    const READ_ROLE: &'static str = "admin";
    const WRITE_ROLE: &'static str = "super-admin";

    fn get(key: AccountKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { load(&key.id) })
    }

    fn create(draft: AccountDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let label = format!("{}/{}", draft.unit_id, draft.name);
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.create.name,
                    &label,
                    format!("account `{label}` would be recorded"),
                    vec![PlannedChange::new("accounts", "create")],
                ));
            }
            let value = audit_failure(ctx, "account create", &label, create(draft).await)?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %value.id, unit_id = %value.unit_id, account = %value.name, provider = %value.provider, managed = value.managed, "account create");
            Ok(Mutation::Applied { value })
        })
    }

    fn patch(
        key: AccountKey,
        changes: AccountChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.patch.name,
                    &id,
                    format!("account `{id}` would change as listed"),
                    vec![PlannedChange::new(format!("accounts/{id}"), "patch")],
                ));
            }
            let value = audit_failure(
                ctx,
                "account update",
                &id,
                update(&key.id, changes, ctx).await,
            )?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %value.id, "account update");
            Ok(Mutation::Applied { value })
        })
    }

    fn delete(key: AccountKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOLS.delete.name,
                    &id,
                    format!("account `{id}` would be forgotten; its secret is kept"),
                    vec![PlannedChange::new(format!("accounts/{id}"), "delete")],
                ));
            }
            let value = audit_failure(ctx, "account delete", &id, delete(&key.id).await)?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %id, "account delete");
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for AccountRotate {
    type Of = Account;
    type Body = Singleton;
    type Output = AccountRotateReport;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn preview(report: &AccountRotateReport) -> Option<ExecutionPlan> {
        let mut changes = vec![PlannedChange::new(
            format!("accounts/{}", report.account_id),
            "rotate",
        )];
        changes.extend(report.targets.iter().map(|target| {
            PlannedChange::new(format!("units/{}", target.unit_id), "update credential")
                .with_detail(target.provider.clone())
        }));
        Some(
            ExecutionPlan::generic(Self::TOOL.name, contract::JsonAny::default()).detailed(
                format!("the credential of `{}` would be replaced", report.name),
                changes,
            ),
        )
    }

    fn post(
        key: AccountKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<AccountRotateReport>>> {
        Box::pin(async move {
            let rotated = async {
                let account = load(&key.id)?;
                ensure_secret_exists(&account.secret_ref)?;
                rotate::rotate(account, ctx.dry_run()).await
            }
            .await;
            let value = audit_failure(ctx, "account rotate", key.id.as_str(), rotated)?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %key.id, status = ?value.status, targets = value.targets.len(), "account rotate");
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for AccountRecover {
    type Of = Account;
    type Body = Singleton;
    type Output = AccountRotateReport;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: AccountKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<AccountRotateReport>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOL.name,
                    key.id.as_str(),
                    format!(
                        "the interrupted rotation of `{}` would be recovered",
                        key.id
                    ),
                    vec![PlannedChange::new(
                        format!("accounts/{}", key.id),
                        "recover",
                    )],
                ));
            }
            let recovered = async { rotate::recover(&load(&key.id)?).await }.await;
            let value = audit_failure(ctx, "account recover", key.id.as_str(), recovered)?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %key.id, status = ?value.status, "account recover");
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for AccountVerify {
    type Of = Account;
    type Body = Singleton;
    type Output = AccountVerifyReport;

    fn post(
        key: AccountKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<AccountVerifyReport>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                let account = load(&key.id)?;
                return Ok(plan(
                    Self::TOOL.name,
                    key.id.as_str(),
                    format!("the credential of `{}` would be checked", account.name),
                    vec![PlannedChange::new(format!("accounts/{}", key.id), "verify")],
                ));
            }
            let verified = async {
                let account = load(&key.id)?;
                ensure_secret_exists(&account.secret_ref)?;
                rotate::verify(&account).await
            }
            .await;
            let value = audit_failure(ctx, "account verify", key.id.as_str(), verified)?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %key.id, in_sync = value.in_sync, "account verify");
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for AccountBind {
    type Of = Account;
    type Body = AccountHolderBody;
    type Output = AccountHolder;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: AccountKey,
        body: AccountHolderBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<AccountHolder>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOL.name,
                    key.id.as_str(),
                    format!(
                        "unit `{}` would be recorded as holding `{}`",
                        body.consumer_unit_id, key.id
                    ),
                    vec![PlannedChange::new(
                        format!("accounts/{}/holders", key.id),
                        "create",
                    )],
                ));
            }
            let created = async {
                let setting: NonEmpty = body.setting.parse().map_err(anyhow::Error::msg)?;
                rotate::provider_named(&body.provider)?;
                let holder = AccountHolder {
                    account_id: key.id.clone(),
                    consumer_unit_id: body.consumer_unit_id,
                    provider: body.provider,
                    setting: setting.to_string(),
                    created_at: now(),
                };
                db::table::in_transaction(|_| insert_foreign_holder(&holder))?;
                Ok(holder)
            }
            .await;
            let value = audit_failure(ctx, "account holder create", key.id.as_str(), created)?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %value.account_id, unit_id = %value.consumer_unit_id, provider = %value.provider, setting = %value.setting, "account holder create");
            Ok(Mutation::Applied { value })
        })
    }
}

impl SubResource for AccountUnbind {
    type Of = Account;
    type Body = AccountUnbindBody;
    type Output = AccountUnbound;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: AccountKey,
        body: AccountUnbindBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<AccountUnbound>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(plan(
                    Self::TOOL.name,
                    key.id.as_str(),
                    format!(
                        "unit `{}` would stop being recorded as holding `{}`",
                        body.consumer_unit_id, key.id
                    ),
                    vec![PlannedChange::new(
                        format!("accounts/{}/holders", key.id),
                        "delete",
                    )],
                ));
            }
            let deleted = store::delete_holder(&key.id, &body.consumer_unit_id, &body.setting);
            let deleted = audit_failure(ctx, "account holder delete", key.id.as_str(), deleted)?;
            tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %key.id, unit_id = %body.consumer_unit_id, setting = %body.setting, deleted, "account holder delete");
            Ok(Mutation::Applied {
                value: AccountUnbound { deleted },
            })
        })
    }
}

impl SubList for AccountHolders {
    type Of = Account;
    type Item = AccountHolder;

    fn list(
        key: AccountKey,
        page: PageParams,
        _ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<AccountHolder>>> {
        Box::pin(async move {
            let holders = store::holders_of(&key.id)?;
            Ok(Page::from_slice(holders, &page))
        })
    }
}

impl SubList for AccountRotations {
    type Of = Account;
    type Item = Rotation;

    fn list(
        key: AccountKey,
        page: PageParams,
        _ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<Rotation>>> {
        Box::pin(async move {
            let rotations = store::rotations_of(&key.id)?;
            Ok(Page::from_slice(rotations, &page))
        })
    }
}
