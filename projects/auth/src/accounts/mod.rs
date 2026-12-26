pub mod credential;
pub mod lock;
pub mod rotate;
pub mod store;

use anyhow::{Result, anyhow, bail};
use contract::account::{AccountKind, CreateRequest, DeleteRequest, NonEmpty, UpdateRequest};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;

pub use rotate::{AccountRotateReport, AccountVerifyReport, Scrub};
pub use store::{Account, AccountHolder, AccountState, Rotation};

fn parse_kind(s: &str) -> Result<AccountKind, String> {
    match serde_json::from_value(serde_json::Value::String(s.to_owned())) {
        Ok(AccountKind::Unknown) | Err(_) => Err(format!(
            "unknown account kind '{s}' (os_user, app_user, api_key, service_token, ssh_key)"
        )),
        Ok(kind) => Ok(kind),
    }
}

fn caller_name(ctx: &contract::ToolCtx) -> String {
    ctx.relay_caller().map(|c| c.username).unwrap_or_default()
}

fn load(id: &Id) -> Result<Account> {
    db::pool::Db::process().read(|c| store::require(c, id))
}

fn now() -> i64 {
    utils::time::now_millis_since_epoch()
}

fn audit_failure<T>(
    ctx: &contract::ToolCtx,
    action: &str,
    id: &str,
    result: Result<T>,
) -> Result<T> {
    if let Err(e) = &result {
        let error = utils::scrub::redact_values(&format!("{e:#}"), &[]);
        tracing::warn!(target: "audit", caller = %caller_name(ctx), id = %id, error = %error, "{action} failed");
    }
    result
}

async fn scrub_for(secret_ref: &str) -> Scrub {
    match crate::secrets::get_secret(secret_ref).await {
        Ok((_, value)) => Scrub::of([&value]),
        Err(_) => Scrub::of([]),
    }
}

fn ensure_secret_exists(secret_ref: &str) -> Result<()> {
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
        bail!("account provider '{provider}' does not manage {kind:?} accounts");
    }
    Ok(())
}

#[derive::snake_aliases]
#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct AccountListArgs {
    #[arg(long)]
    pub unit_id: Option<Id>,
    #[arg(long, value_parser = parse_kind)]
    pub kind: Option<AccountKind>,
    #[arg(long)]
    pub tag: Option<String>,
    #[arg(long)]
    pub limit: Option<u32>,
    #[arg(long)]
    pub cursor: Option<String>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountListOutput {
    pub accounts: Vec<Account>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct AccountIdArgs {
    pub id: Id,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
pub struct AccountRotateArgs {
    pub id: Id,
    #[arg(skip)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
}

const fn neutralize_rotate(args: &mut AccountRotateArgs) {
    args.preview = true;
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountCreateArgs {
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
    #[serde(default)]
    pub roles: Vec<String>,
    #[arg(long)]
    #[serde(default)]
    pub managed: bool,
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[serde(default)]
    pub tags: Vec<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The orca user this app login belongs to. Owning it is the authority to reveal or rotate it through `account.credential.*`. Only an `app_user` account can have an owner."
    )]
    pub owner_user_id: Option<Id>,
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountUpdateArgs {
    pub id: Id,
    #[arg(long = "role", action = clap::ArgAction::Append)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<String>>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Hand this app login to another orca user.")]
    pub owner_user_id: Option<Id>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(description = "Take this app login away from its owner.")]
    pub clear_owner: bool,
}

fn ensure_owner_allowed(kind: AccountKind, owner: &Id) -> Result<()> {
    if kind != AccountKind::AppUser {
        bail!("only an app_user account can belong to a person");
    }
    if db::pool::Db::process()
        .read(|c| identities::users::find_by_id(c, owner.as_str()))?
        .is_none()
    {
        bail!("no orca user has the id {owner}");
    }
    Ok(())
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountDeleteOutput {
    pub deleted: bool,
    pub secret_ref: String,
    pub secret_exists: bool,
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountHolderArgs {
    #[arg(long)]
    pub account_id: Id,
    #[arg(long)]
    pub consumer_unit_id: Id,
    #[arg(long)]
    pub provider: String,
    #[arg(long)]
    pub setting: String,
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountHolderListArgs {
    #[arg(long)]
    pub account_id: Id,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct AccountHolderListOutput {
    pub holders: Vec<AccountHolder>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy)]
pub struct AccountHolderDeleteOutput {
    pub deleted: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct AccountRotationListOutput {
    pub rotations: Vec<Rotation>,
}

#[orca_tool(
    id = "2c3e2303-879b-7042-bb47-f602a8d5d6c5",
    domain = "account",
    verb = "list",
    role = "admin",
    description = "List accounts on every unit, filtered by unit, kind or tag. Never returns a credential value."
)]
fn account_list(args: AccountListArgs, _ctx: &contract::ToolCtx) -> Result<AccountListOutput> {
    let accounts = db::pool::Db::process().read(|c| {
        store::list(
            c,
            &store::AccountFilter {
                unit_id: args.unit_id.as_ref(),
                kind: args.kind,
                tag: args.tag.as_deref(),
            },
        )
    })?;
    let page = contract::paging::Page::from_slice(
        accounts,
        &contract::paging::PageParams {
            limit: args.limit,
            cursor: args.cursor,
        },
    );
    Ok(AccountListOutput {
        accounts: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[orca_tool(
    id = "af3400f9-800a-7cd7-8689-1924362bf6a8",
    domain = "account",
    verb = "detail",
    role = "admin",
    description = "One account by id. Never returns a credential value."
)]
fn account_detail(
    AccountIdArgs { id }: AccountIdArgs,
    _ctx: &contract::ToolCtx,
) -> Result<Account> {
    load(&id)
}

async fn create(args: AccountCreateArgs) -> Result<Account> {
    let name: NonEmpty = args.name.parse().map_err(anyhow::Error::msg)?;
    if let Some(owner) = &args.owner_user_id {
        ensure_owner_allowed(args.kind, owner)?;
    }
    ensure_provider_serves(&args.provider, args.kind).await?;
    let now = now();
    let mut account = Account {
        id: utils::id::new().parse()?,
        unit_id: args.unit_id,
        name: name.to_string(),
        kind: args.kind,
        provider: args.provider,
        roles: args.roles,
        secret_ref: args.secret_ref,
        managed: args.managed,
        enabled: true,
        state: if args.managed {
            AccountState::Pending
        } else {
            AccountState::Active
        },
        tags: args.tags,
        created_at: now,
        updated_at: now,
        owner_user_id: args.owner_user_id,
    };
    db::pool::Db::process().tx(|c| {
        secrets::ensure_write_allowed(c, &account.secret_ref)?;
        if secrets::get(c, &account.secret_ref)?.is_none() {
            bail!("no secret named '{}'", account.secret_ref);
        }
        if let Some(clash) =
            store::conflict(c, &account.unit_id, &account.name, &account.secret_ref)?
        {
            bail!(clash);
        }
        store::insert(c, &account)
    })?;
    if !account.managed {
        return Ok(account);
    }
    let created = async {
        let (_, value) = crate::secrets::get_secret(&account.secret_ref).await?;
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
        return match db::pool::Db::process().write(|c| store::delete(c, &account.id)) {
            Ok(_) => Err(e),
            Err(db) => Err(anyhow!(
                "{e:#}; the pending account record {} could not be removed: {db:#}",
                account.id
            )),
        };
    }
    account.state = AccountState::Active;
    account.updated_at = utils::time::now_millis_since_epoch();
    db::pool::Db::process()
        .write(|c| store::update(c, &account))
        .map_err(|e| {
            anyhow!(
                "the account was created on unit {} but its orca record {} is still pending: {e:#}",
                account.unit_id,
                account.id
            )
        })?;
    Ok(account)
}

#[orca_tool(
    id = "b8d048e1-cd74-75f2-9bb8-bfd146bec0e9",
    domain = "account",
    verb = "create",
    role = "super-admin",
    sensitive = true,
    local_only = true,
    execute_gated = true,
    data_mutation = false,
    description = "Record an account on a unit, backed by an orca secret no other account uses. With managed, the provider creates it on the unit from the secret's current value."
)]
async fn account_create(args: AccountCreateArgs, ctx: &contract::ToolCtx) -> Result<Account> {
    let label = format!("{}/{}", args.unit_id, args.name);
    let account = audit_failure(ctx, "account create", &label, create(args).await)?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, unit_id = %account.unit_id, account = %account.name, provider = %account.provider, managed = account.managed, "account create");
    Ok(account)
}

async fn update(args: AccountUpdateArgs, ctx: &contract::ToolCtx) -> Result<Account> {
    let mut account = load(&args.id)?;
    if args.clear_owner && args.owner_user_id.is_some() {
        bail!("give an owner or clear it, not both");
    }
    if let Some(owner) = &args.owner_user_id {
        ensure_owner_allowed(account.kind, owner)?;
    }
    let unit_change = args.roles.as_ref().is_some_and(|r| *r != account.roles)
        || args.enabled.is_some_and(|e| e != account.enabled);
    let applied_on_unit = account.managed && unit_change;
    if applied_on_unit {
        let scrub = scrub_for(&account.secret_ref).await;
        rotate::provider_named(&account.provider)?
            .update(UpdateRequest {
                account: account.owner_ref()?,
                roles: args.roles.clone(),
                enabled: args.enabled,
                dry_run: false,
            })
            .await
            .map_err(|e| anyhow!(scrub.error(&e)))?;
    }
    if let Some(roles) = args.roles {
        account.roles = roles;
    }
    if let Some(enabled) = args.enabled {
        account.enabled = enabled;
    }
    if let Some(tags) = args.tags {
        account.tags = tags;
    }
    let owner_from = account.owner_user_id.clone();
    if args.clear_owner {
        account.owner_user_id = None;
    } else if let Some(owner) = args.owner_user_id {
        account.owner_user_id = Some(owner);
    }
    if owner_from != account.owner_user_id {
        tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, owner_from = ?owner_from, owner_to = ?account.owner_user_id, "account owner change");
    }
    account.updated_at = now();
    db::pool::Db::process()
        .write(|c| store::update(c, &account))
        .map_err(|e| {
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

#[orca_tool(
    id = "9c914353-7c26-7b5f-aa9c-9ed442917db8",
    domain = "account",
    verb = "update",
    role = "super-admin",
    local_only = true,
    execute_gated = true,
    data_mutation = false,
    description = "Change an account's roles, enabled state or tags. A managed account's roles and enabled state are applied on its unit first."
)]
async fn account_update(args: AccountUpdateArgs, ctx: &contract::ToolCtx) -> Result<Account> {
    let id = args.id.to_string();
    let account = audit_failure(ctx, "account update", &id, update(args, ctx).await)?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, "account update");
    Ok(account)
}

async fn delete(id: &Id) -> Result<AccountDeleteOutput> {
    let account = load(id)?;
    let (holders, running) = db::pool::Db::process().read(|c| {
        Ok((
            store::holders_of(c, &account.id)?,
            store::running_rotation(c, &account.id)?,
        ))
    })?;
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
            "account {} is still held by {}; delete those holder bindings first",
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
    let deleted = db::pool::Db::process()
        .write(|c| store::delete(c, &account.id))
        .map_err(|e| {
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
    let secret_exists = db::pool::Db::process()
        .read(|c| secrets::get(c, &account.secret_ref))?
        .is_some();
    Ok(AccountDeleteOutput {
        deleted,
        secret_ref: account.secret_ref,
        secret_exists,
    })
}

#[orca_tool(
    id = "0b5b1735-04af-7751-a36a-f1ddc193693e",
    domain = "account",
    verb = "delete",
    role = "super-admin",
    local_only = true,
    execute_gated = true,
    data_mutation = false,
    description = "Forget an account. Refused while other units hold it or a rotation is unfinished. A managed account is deleted from its unit first. The secret is left in place and reported."
)]
async fn account_delete(
    args: AccountIdArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountDeleteOutput> {
    let out = audit_failure(
        ctx,
        "account delete",
        args.id.as_str(),
        delete(&args.id).await,
    )?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %args.id, deleted = out.deleted, "account delete");
    Ok(out)
}

#[orca_tool(
    id = "50fcf7ea-92a7-7025-a6d3-1777db58f9ae",
    domain = "account",
    verb = "rotate",
    role = "super-admin",
    sensitive = true,
    local_only = true,
    risk = "high",
    execute_gated = false,
    dry_run_aware = true,
    dry_run_neutralize = neutralize_rotate,
    data_mutation = false,
    description = "Rotate a managed account's credential: store a new value keeping the previous one restorable, apply it on the owning unit and every bound holder, then verify all of them. Any failure restores every unit and the stored value. dryRun lists the units that would change."
)]
async fn account_rotate(
    args: AccountRotateArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountRotateReport> {
    let rotated = async {
        let account = load(&args.id)?;
        ensure_secret_exists(&account.secret_ref)?;
        rotate::rotate(account, ctx.dry_run() || args.preview).await
    }
    .await;
    let report = audit_failure(ctx, "account rotate", args.id.as_str(), rotated)?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %args.id, status = ?report.status, targets = report.targets.len(), "account rotate");
    Ok(report)
}

#[orca_tool(
    id = "6f1da8dd-ea82-7092-af9d-a1df62155567",
    domain = "account",
    verb = "recover",
    role = "super-admin",
    sensitive = true,
    local_only = true,
    risk = "high",
    execute_gated = true,
    data_mutation = false,
    description = "Finish an interrupted rotation: restore the stored value held before it and push that value to the owning unit and every bound holder. Refused while any orca process on this host is still rotating the account."
)]
async fn account_recover(
    args: AccountIdArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountRotateReport> {
    let recovered = async { rotate::recover(&load(&args.id)?).await }.await;
    let report = audit_failure(ctx, "account recover", args.id.as_str(), recovered)?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %args.id, status = ?report.status, "account recover");
    Ok(report)
}

#[orca_tool(
    id = "42f03e67-b68e-7417-8990-bb69d26b8760",
    domain = "account",
    verb = "verify",
    role = "admin",
    description = "Check that the live credential on the owning unit and every bound holder matches the stored value. Reports drift per unit; never returns a value."
)]
async fn account_verify(
    args: AccountIdArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountVerifyReport> {
    let verified = async {
        let account = load(&args.id)?;
        ensure_secret_exists(&account.secret_ref)?;
        rotate::verify(&account).await
    }
    .await;
    let report = audit_failure(ctx, "account verify", args.id.as_str(), verified)?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %args.id, in_sync = report.in_sync, "account verify");
    Ok(report)
}

#[orca_tool(
    id = "b0314c13-8cc4-7a02-80bf-3b14ad246fb7",
    domain = "account.rotation",
    verb = "list",
    role = "admin",
    description = "The rotation journal of one account, newest first: each rotation's last step and outcome."
)]
fn account_rotation_list(
    AccountHolderListArgs { account_id }: AccountHolderListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<AccountRotationListOutput> {
    Ok(AccountRotationListOutput {
        rotations: db::pool::Db::process().read(|c| store::rotations_of(c, &account_id))?,
    })
}

#[orca_tool(
    id = "34657d26-8ec2-70e2-b93a-0a74af79d51f",
    domain = "account.holder",
    verb = "list",
    role = "admin",
    description = "The units recorded as holding an account's credential, with the provider and setting each holds it in."
)]
fn account_holder_list(
    AccountHolderListArgs { account_id }: AccountHolderListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<AccountHolderListOutput> {
    Ok(AccountHolderListOutput {
        holders: db::pool::Db::process().read(|c| store::holders_of(c, &account_id))?,
    })
}

#[orca_tool(
    id = "5b36d626-3dbe-7892-8ab3-901d645b6d5f",
    domain = "account.holder",
    verb = "create",
    role = "super-admin",
    local_only = true,
    execute_gated = true,
    data_mutation = false,
    description = "Record that a unit holds an account's credential in a provider setting. Rotation pushes new values only to recorded holders and refuses when a provider declares an unrecorded one."
)]
async fn account_holder_create(
    args: AccountHolderArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountHolder> {
    let label = args.account_id.to_string();
    let created = async {
        let setting: NonEmpty = args.setting.parse().map_err(anyhow::Error::msg)?;
        rotate::provider_named(&args.provider)?;
        let holder = AccountHolder {
            account_id: args.account_id,
            consumer_unit_id: args.consumer_unit_id,
            provider: args.provider,
            setting: setting.to_string(),
            created_at: now(),
        };
        db::pool::Db::process().tx(|c| {
            let account = store::require(c, &holder.account_id)?;
            if account.unit_id == holder.consumer_unit_id {
                bail!("the owning unit cannot also hold its own account");
            }
            store::insert_holder(c, &holder)
        })?;
        Ok(holder)
    }
    .await;
    let holder = audit_failure(ctx, "account holder create", &label, created)?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %holder.account_id, unit_id = %holder.consumer_unit_id, provider = %holder.provider, setting = %holder.setting, "account holder create");
    Ok(holder)
}

#[orca_tool(
    id = "adc1a479-74f9-79f1-9c58-8052aad9a064",
    domain = "account.holder",
    verb = "delete",
    role = "super-admin",
    local_only = true,
    execute_gated = true,
    data_mutation = false,
    description = "Forget that a unit holds an account's credential. The unit's setting is not changed."
)]
fn account_holder_delete(
    AccountHolderArgs {
        account_id,
        consumer_unit_id,
        setting,
        ..
    }: AccountHolderArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountHolderDeleteOutput> {
    let deleted = db::pool::Db::process()
        .write(|c| store::delete_holder(c, &account_id, &consumer_unit_id, &setting));
    let deleted = audit_failure(ctx, "account holder delete", account_id.as_str(), deleted)?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account_id, unit_id = %consumer_unit_id, setting = %setting, deleted, "account holder delete");
    Ok(AccountHolderDeleteOutput { deleted })
}

#[cfg(test)]
mod tests;
