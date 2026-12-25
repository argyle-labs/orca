use anyhow::Result;
use contract::OrcaError;
use contract::account::AccountKind;
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::secret::Secret;

use super::rotate::{self, AccountRotateReport};
use super::store::{self, Account};

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountCredentialArgs {
    #[arg(long)]
    pub account_id: Id,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoCredentialArgs {}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OwnedCredential {
    pub account_id: Id,
    pub unit_id: Id,
    pub username: String,
    pub provider: String,
    pub managed: bool,
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct OwnedCredentialList {
    pub credentials: Vec<OwnedCredential>,
}

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RevealedCredential {
    pub account_id: Id,
    pub username: String,
    #[serde(serialize_with = "Secret::serialize_exposed")]
    #[schemars(with = "String")]
    pub value: Secret<String>,
}

fn caller_id(ctx: &contract::ToolCtx) -> Result<String> {
    ctx.verified_caller()
        .map(|c| c.user_id.clone())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            OrcaError::forbidden("a credential belongs to a signed-in person; sign in first")
                .with_code("credential.caller_required")
                .into()
        })
}

fn owned(account: &Account, user_id: &str) -> bool {
    account.kind == AccountKind::AppUser && account.owner_user_id.as_deref() == Some(user_id)
}

fn own_account(id: &Id, ctx: &contract::ToolCtx) -> Result<Account> {
    let user_id = caller_id(ctx)?;
    let account = db::pool::Db::process().read(|c| store::get(c, id))?;
    match account {
        Some(a) if owned(&a, &user_id) => Ok(a),
        Some(_) | None => Err(OrcaError::forbidden(
            "only the person a credential belongs to can use it, and this one is not yours",
        )
        .with_code("credential.not_owner")
        .into()),
    }
}

#[must_use]
pub fn owned_by(accounts: Vec<Account>, user_id: &str) -> Vec<OwnedCredential> {
    accounts
        .into_iter()
        .filter(|a| owned(a, user_id))
        .map(|a| OwnedCredential {
            account_id: a.id,
            unit_id: a.unit_id,
            username: a.name,
            provider: a.provider,
            managed: a.managed,
            enabled: a.enabled,
        })
        .collect()
}

#[orca_tool(
    id = "01a2ae9f-9865-7eb2-98d1-e79a1e28d0fa",
    domain = "account.credential",
    verb = "list",
    role = "read",
    local_only = true,
    description = "The app accounts that belong to the signed-in person. Never returns a credential value."
)]
fn account_credential_list(
    _args: NoCredentialArgs,
    ctx: &contract::ToolCtx,
) -> Result<OwnedCredentialList> {
    let user_id = caller_id(ctx)?;
    let accounts =
        db::pool::Db::process().read(|c| store::list(c, &store::AccountFilter::default()))?;
    Ok(OwnedCredentialList {
        credentials: owned_by(accounts, &user_id),
    })
}

#[orca_tool(
    id = "019b57b0-1432-71e0-a463-451e52d1bd7a",
    domain = "account.credential",
    verb = "reveal",
    role = "read",
    sensitive = true,
    local_only = true,
    execute_gated = false,
    data_mutation = false,
    description = "Shows the signed-in person their own credential for one app account. Only its owner may reveal it, whatever their role, and every reveal is audited."
)]
async fn account_credential_reveal(
    args: AccountCredentialArgs,
    ctx: &contract::ToolCtx,
) -> Result<RevealedCredential> {
    let account = super::audit_failure(
        ctx,
        "account credential reveal",
        args.account_id.as_str(),
        own_account(&args.account_id, ctx),
    )?;
    super::ensure_secret_exists(&account.secret_ref)?;
    let (_, value) = crate::secrets::get_secret(&account.secret_ref).await?;
    tracing::info!(target: "audit", caller = %super::caller_name(ctx), account_id = %account.id, "account credential reveal");
    Ok(RevealedCredential {
        account_id: account.id,
        username: account.name,
        value,
    })
}

#[orca_tool(
    id = "019b57ab-a1a2-710b-b630-234c54b0964a",
    domain = "account.credential",
    verb = "rotate",
    role = "read",
    sensitive = true,
    local_only = true,
    risk = "medium",
    execute_gated = true,
    data_mutation = false,
    description = "Rotate the signed-in person's own credential for one app account: a new value is stored, applied in the app, and verified. Only its owner may rotate it. dryRun returns the plan to pass to plan.apply."
)]
async fn account_credential_rotate(
    args: AccountCredentialArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccountRotateReport> {
    let rotated = async {
        let account = own_account(&args.account_id, ctx)?;
        super::ensure_secret_exists(&account.secret_ref)?;
        rotate::rotate(account, ctx.dry_run()).await
    }
    .await;
    let report = super::audit_failure(
        ctx,
        "account credential rotate",
        args.account_id.as_str(),
        rotated,
    )?;
    tracing::info!(target: "audit", caller = %super::caller_name(ctx), account_id = %args.account_id, status = ?report.status, "account credential rotate");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use contract::account::AccountKind;

    use super::super::store::{Account, AccountState};

    fn account(kind: AccountKind, owner: Option<&str>) -> Account {
        Account {
            id: utils::id::new().parse().unwrap(),
            unit_id: utils::id::new().parse().unwrap(),
            name: "maria".to_owned(),
            kind,
            provider: "jellyfin".to_owned(),
            roles: Vec::new(),
            secret_ref: "jellyfin.maria".to_owned(),
            managed: true,
            enabled: true,
            state: AccountState::Active,
            tags: Vec::new(),
            created_at: 0,
            updated_at: 0,
            owner_user_id: owner.map(str::to_owned),
        }
    }

    #[test]
    fn only_the_owners_app_accounts_are_listed() {
        let mine = account(AccountKind::AppUser, Some("u-maria"));
        let theirs = account(AccountKind::AppUser, Some("u-sam"));
        let unowned = account(AccountKind::AppUser, None);
        let key = account(AccountKind::ApiKey, Some("u-maria"));
        let listed = super::owned_by(vec![mine.clone(), theirs, unowned, key], "u-maria");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].account_id, mine.id);
    }

    #[test]
    fn an_admin_is_not_an_owner() {
        let mine = account(AccountKind::AppUser, Some("u-maria"));
        assert!(!super::owned(&mine, "u-admin"));
        assert!(super::owned(&mine, "u-maria"));
    }
}
