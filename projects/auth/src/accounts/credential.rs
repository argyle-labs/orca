use anyhow::Result;
use contract::OrcaError;
use contract::account::AccountKind;
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::secret::Secret;

use super::rotate::{self, RotateStatus, RotateStep};
use super::store::{self, Account};

pub const SCOPE: &str = "credential";

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AccountCredentialArgs {
    #[arg(long)]
    pub account_id: Id,
}

impl contract::OwnedTarget for AccountCredentialArgs {
    fn owned_target(&self) -> String {
        self.account_id.to_string()
    }
}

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

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CredentialRotation {
    pub account_id: Id,
    pub status: RotateStatus,
    pub failed_step: Option<RotateStep>,
    pub reason: Option<String>,
    pub new_value: Option<RevealedCredential>,
}

fn owner_of(target: &str) -> Result<Option<String>> {
    let id: Id = target.parse()?;
    let account = db::pool::Db::process().read(|c| store::get(c, &id))?;
    Ok(account
        .filter(|a| a.kind == AccountKind::AppUser)
        .and_then(|a| a.owner_user_id)
        .map(String::from))
}

inventory::submit! {
    tool_registry::ownership::OwnershipScope { scope: SCOPE, owner_of }
}

fn caller_id(ctx: &contract::ToolCtx) -> Result<String> {
    ctx.verified_caller()
        .filter(|_| !ctx.relayed())
        .map(|c| c.user_id.clone())
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            OrcaError::forbidden("a credential belongs to a signed-in person; sign in first")
                .with_code("credential.caller_required")
                .into()
        })
}

fn owned(account: &Account, user_id: &str) -> bool {
    account.kind == AccountKind::AppUser
        && account
            .owner_user_id
            .as_ref()
            .is_some_and(|o| o.as_str() == user_id)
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

fn for_caller(reason: &str, ctx: &contract::ToolCtx) -> String {
    let scrubbed = utils::scrub::redact_values(reason, &[]);
    if ctx
        .relay_caller()
        .is_some_and(|c| contract::roles::satisfies(&c.role, "admin"))
    {
        scrubbed
    } else {
        utils::scrub::without_locations(&scrubbed)
    }
}

pub fn owned_for(ctx: &contract::ToolCtx) -> Result<OwnedCredentialList> {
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
    role = "super-admin",
    owner = "credential",
    sensitive = true,
    local_only = true,
    execute_gated = false,
    data_mutation = false,
    description = "Shows a person their own credential for one app account, signed in themselves. Owning the account is the authority; a delegated token is not the owner acting. Every reveal is audited."
)]
async fn account_credential_reveal(
    args: AccountCredentialArgs,
    ctx: &contract::ToolCtx,
) -> Result<RevealedCredential> {
    let account = super::audit_failure(
        ctx,
        "account credential reveal",
        args.account_id.as_str(),
        super::load(&args.account_id),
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
    role = "admin",
    owner = "credential",
    sensitive = true,
    local_only = true,
    risk = "medium",
    execute_gated = true,
    data_mutation = false,
    description = "Rotate one app account's credential: a new value is stored, applied in the app, and verified. Its owner, signed in themselves, or an admin may rotate it. The new value is returned once, in this answer, and is never kept in a plan. dryRun returns the plan to pass to plan.apply."
)]
async fn account_credential_rotate(
    args: AccountCredentialArgs,
    ctx: &contract::ToolCtx,
) -> Result<CredentialRotation> {
    let rotated = async {
        let account = super::load(&args.account_id)?;
        super::ensure_secret_exists(&account.secret_ref)?;
        let secret_ref = account.secret_ref.clone();
        let username = account.name.clone();
        let report = rotate::rotate(account, false).await?;
        let new_value = if report.status == RotateStatus::Rotated {
            let (_, value) = crate::secrets::get_secret(&secret_ref).await?;
            Some(RevealedCredential {
                account_id: report.account_id.clone(),
                username,
                value,
            })
        } else {
            None
        };
        Ok(CredentialRotation {
            account_id: report.account_id,
            status: report.status,
            failed_step: report.failure.as_ref().map(|f| f.step),
            reason: report.failure.map(|f| for_caller(&f.error, ctx)),
            new_value,
        })
    }
    .await;
    let rotation = super::audit_failure(
        ctx,
        "account credential rotate",
        args.account_id.as_str(),
        rotated,
    )?;
    tracing::info!(target: "audit", caller = %super::caller_name(ctx), account_id = %args.account_id, status = ?rotation.status, "account credential rotate");
    Ok(rotation)
}

#[cfg(test)]
mod tests {
    use contract::account::AccountKind;

    use super::super::store::{Account, AccountState};

    fn account(kind: AccountKind, owner: Option<&utils::id::Id>) -> Account {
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
            owner_user_id: owner.cloned(),
        }
    }

    #[test]
    fn only_the_owners_app_accounts_are_listed() {
        let maria: utils::id::Id = utils::id::new().parse().unwrap();
        let sam: utils::id::Id = utils::id::new().parse().unwrap();
        let mine = account(AccountKind::AppUser, Some(&maria));
        let theirs = account(AccountKind::AppUser, Some(&sam));
        let unowned = account(AccountKind::AppUser, None);
        let key = account(AccountKind::ApiKey, Some(&maria));
        let listed = super::owned_by(vec![mine.clone(), theirs, unowned, key], maria.as_str());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].account_id, mine.id);
    }

    #[test]
    fn an_admin_is_not_an_owner() {
        let maria: utils::id::Id = utils::id::new().parse().unwrap();
        let mine = account(AccountKind::AppUser, Some(&maria));
        assert!(!super::owned(&mine, &utils::id::new()));
        assert!(super::owned(&mine, maria.as_str()));
    }

    #[test]
    fn a_non_admin_sees_no_addresses_in_a_reason() {
        let ctx = tool_registry::test_ctx();
        let reason = super::for_caller(
            "jellyfin at http://10.0.0.5:8096 refused: jellyfin.lab.example.net timed out",
            &ctx,
        );
        assert!(!reason.contains("10.0.0.5"));
        assert!(!reason.contains("example.net"));
    }
}
