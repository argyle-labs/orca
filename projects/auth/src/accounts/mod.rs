pub mod rotate;
pub mod store;

use anyhow::{Result, bail};
use contract::account::{AccountKind, CreateRequest, DeleteRequest, UpdateRequest};
use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::secret::Secret;

pub use rotate::{AccountRotateReport, AccountVerifyReport};
pub use store::Account;

fn parse_kind(s: &str) -> Result<AccountKind, String> {
    match serde_json::from_value(serde_json::Value::String(s.to_string())) {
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

async fn ensure_provider_serves(provider: &str, kind: AccountKind) -> Result<()> {
    let decl = rotate::provider_named(provider)?.decl().await?;
    if !decl.account_kinds.contains(&kind) {
        bail!("account provider '{provider}' does not manage {kind:?} accounts");
    }
    Ok(())
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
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
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountListOutput {
    pub accounts: Vec<Account>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct AccountIdArgs {
    pub id: Id,
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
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
}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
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
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct AccountDeleteOutput {
    pub deleted: bool,
}

#[orca_tool(domain = "account", verb = "list", role = "admin")]
async fn account_list(
    args: AccountListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<AccountListOutput> {
    let accounts = db::pool::Db::process().read(|c| {
        store::list(
            c,
            &store::Filter {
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

#[orca_tool(domain = "account", verb = "detail", role = "admin")]
async fn account_detail(args: AccountIdArgs, _ctx: &contract::ToolCtx) -> Result<Account> {
    load(&args.id)
}

#[orca_tool(
    domain = "account",
    verb = "create",
    role = "admin",
    execute_gated = true,
    data_mutation = false
)]
async fn account_create(args: AccountCreateArgs, ctx: &contract::ToolCtx) -> Result<Account> {
    let name: contract::account::NonEmpty = args.name.parse().map_err(anyhow::Error::msg)?;
    ensure_provider_serves(&args.provider, args.kind).await?;
    db::pool::Db::process().read(|c| {
        if secrets::get(c, &args.secret_ref)?.is_none() {
            bail!("no secret named '{}'", args.secret_ref);
        }
        if store::exists_on_unit(c, &args.unit_id, name.as_str())? {
            bail!(
                "unit {} already has an account named '{name}'",
                args.unit_id
            );
        }
        Ok(())
    })?;
    if args.managed {
        let (_, value) = crate::secrets::get_secret(&args.secret_ref).await?;
        let known = [value.expose_secret().as_str()];
        rotate::provider_named(&args.provider)?
            .create(CreateRequest {
                account: contract::account::AccountRef {
                    unit_id: args.unit_id.clone(),
                    account: name.clone(),
                },
                kind: args.kind,
                roles: args.roles.clone(),
                secret: Some(Secret::new(value.expose_secret().clone())),
                dry_run: false,
            })
            .await
            .map_err(|e| anyhow::anyhow!(utils::scrub::redact_values(&format!("{e:#}"), &known)))?;
    }
    let now = utils::time::now_millis_since_epoch();
    let account = Account {
        id: utils::id::new().parse()?,
        unit_id: args.unit_id,
        name: name.to_string(),
        kind: args.kind,
        provider: args.provider,
        roles: args.roles,
        secret_ref: args.secret_ref,
        managed: args.managed,
        enabled: true,
        tags: args.tags,
        created_at: now,
        updated_at: now,
    };
    db::pool::Db::process().write(|c| store::insert(c, &account))?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, unit_id = %account.unit_id, account = %account.name, provider = %account.provider, managed = account.managed, "account create");
    Ok(account)
}

#[orca_tool(
    domain = "account",
    verb = "update",
    role = "admin",
    execute_gated = true,
    data_mutation = false
)]
async fn account_update(args: AccountUpdateArgs, ctx: &contract::ToolCtx) -> Result<Account> {
    let mut account = load(&args.id)?;
    let unit_change = args.roles.as_ref().is_some_and(|r| *r != account.roles)
        || args.enabled.is_some_and(|e| e != account.enabled);
    if account.managed && unit_change {
        rotate::provider_named(&account.provider)?
            .update(UpdateRequest {
                account: account.owner_ref()?,
                roles: args.roles.clone(),
                enabled: args.enabled,
                dry_run: false,
            })
            .await?;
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
    account.updated_at = utils::time::now_millis_since_epoch();
    db::pool::Db::process().write(|c| store::update(c, &account))?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, "account update");
    Ok(account)
}

#[orca_tool(
    domain = "account",
    verb = "delete",
    role = "admin",
    execute_gated = true,
    data_mutation = false
)]
async fn account_delete(
    args: AccountIdArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountDeleteOutput> {
    let account = load(&args.id)?;
    if account.managed {
        rotate::provider_named(&account.provider)?
            .delete(DeleteRequest {
                account: account.owner_ref()?,
                dry_run: false,
            })
            .await?;
    }
    let deleted = db::pool::Db::process().write(|c| store::delete(c, &account.id))?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, deleted, "account delete");
    Ok(AccountDeleteOutput { deleted })
}

#[orca_tool(
    domain = "account",
    verb = "rotate",
    role = "admin",
    risk = "high",
    execute_gated = false,
    dry_run_aware = true,
    data_mutation = false
)]
async fn account_rotate(
    args: AccountIdArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountRotateReport> {
    let account = load(&args.id)?;
    let report = rotate::rotate(&account, ctx.dry_run()).await?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, status = ?report.status, targets = report.targets.len(), "account rotate");
    Ok(report)
}

#[orca_tool(domain = "account", verb = "verify", role = "admin")]
async fn account_verify(
    args: AccountIdArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountVerifyReport> {
    let account = load(&args.id)?;
    let report = rotate::verify(&account).await?;
    tracing::info!(target: "audit", caller = %caller_name(ctx), account_id = %account.id, in_sync = report.in_sync, "account verify");
    Ok(report)
}

#[cfg(test)]
mod tests;
