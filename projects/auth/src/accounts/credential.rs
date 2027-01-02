use anyhow::Result;
use contract::OrcaError;
use contract::account::AccountKind;
use utils::id::Id;

use contract::api::Mutation;
use contract::resource::{SubResource, SubResourceDecl};
use utils::BoxFuture;

use super::rotate::{self, RotateStatus, RotateStep};
use super::store::{self, Account};
use crate::users::{OrcaUser, UserKey};

pub const SCOPE: &str = "credential";

#[orca::object(aliases = snake, args, no_clone, no_default)]
pub struct AccountCredentialArgs {
    #[arg(long)]
    pub account_id: Id,
}

impl contract::OwnedTarget for AccountCredentialArgs {
    fn owned_target(&self) -> String {
        self.account_id.to_string()
    }
}

#[orca::object(aliases = snake, eq)]
pub struct OwnedCredential {
    pub account_id: Id,
    pub unit_id: Id,
    pub username: String,
    pub provider: String,
    pub managed: bool,
    pub enabled: bool,
}

#[orca::object(eq, verbatim)]
pub struct OwnedCredentialList {
    pub credentials: Vec<OwnedCredential>,
}

fn owner_of(target: &str) -> Result<Option<String>> {
    let id: Id = target.parse()?;
    let account = store::get(&id)?;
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
                .with_code(contract::ErrorCode::CredentialCallerRequired)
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

pub fn owned_for(ctx: &contract::ToolCtx) -> Result<OwnedCredentialList> {
    let user_id = caller_id(ctx)?;
    let accounts = store::list(&store::AccountFilter::default())?;
    Ok(OwnedCredentialList {
        credentials: owned_by(accounts, &user_id),
    })
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "`reveal` returns the value; `rotate` stores, applies and verifies a new one and returns it once."
)]
pub enum CredentialAction {
    Reveal,
    Rotate,
}

#[orca::object(
    args,
    no_default,
    description = "Which of your app logins, and what to do with its credential."
)]
pub struct CredentialBody {
    #[arg(long)]
    pub account_id: Id,
    #[arg(long, value_enum)]
    pub action: CredentialAction,
}

#[orca::object(
    no_debug,
    description = "An app login's credential, shown to the person who owns it. It needs a fresh step-up and second factor on the session."
)]
pub struct UserCredential {
    pub account_id: Id,
    pub username: String,
    #[orca(optional, description = "How a `rotate` ended.")]
    pub status: Option<RotateStatus>,
    #[orca(optional)]
    pub failed_step: Option<RotateStep>,
    #[orca(
        optional,
        description = "Why a `rotate` failed; addresses are removed for a non-admin."
    )]
    pub reason: Option<String>,
    #[orca(optional)]
    #[schemars(extend("x-orca-secret" = true))]
    pub value: Option<String>,
}

impl std::fmt::Debug for UserCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserCredential")
            .field("account_id", &self.account_id)
            .field("username", &self.username)
            .field("status", &self.status)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

fn for_caller(reason: &str, ctx: &contract::ToolCtx) -> String {
    let scrubbed = scrub::redact_values(reason, &[]);
    if ctx.relay_caller().is_some_and(|c| {
        contract::roles::satisfies(&c.role, contract::roles::RoleName::Admin.as_str())
    }) {
        scrubbed
    } else {
        scrub::without_locations(&scrubbed)
    }
}

async fn current_value(secret_ref: &str) -> Result<String> {
    let (_, value) = crate::secrets::get_secret(secret_ref, None).await?;
    Ok(value.expose_secret().clone())
}

fn owned_account(user: &UserKey, account_id: &Id, ctx: &contract::ToolCtx) -> Result<Account> {
    let caller = caller_id(ctx)?;
    if caller != user.id.as_str() {
        return Err(
            OrcaError::forbidden("a credential is shown only to the person who owns it").into(),
        );
    }
    let account = super::resource::load(account_id)?;
    if !owned(&account, &caller) {
        return Err(OrcaError::forbidden("this app login is not yours").into());
    }
    Ok(account)
}

async fn act(
    user: &UserKey,
    body: CredentialBody,
    ctx: &contract::ToolCtx,
) -> Result<UserCredential> {
    let account = owned_account(user, &body.account_id, ctx)?;
    super::resource::ensure_secret_exists(&account.secret_ref)?;
    let secret_ref = account.secret_ref.clone();
    let username = account.name.clone();
    match body.action {
        CredentialAction::Reveal => Ok(UserCredential {
            account_id: account.id,
            username,
            status: None,
            failed_step: None,
            reason: None,
            value: Some(current_value(&secret_ref).await?),
        }),
        CredentialAction::Rotate => {
            let report = rotate::rotate(account, false).await?;
            let value = if report.status == RotateStatus::Rotated {
                Some(current_value(&secret_ref).await?)
            } else {
                None
            };
            Ok(UserCredential {
                account_id: report.account_id,
                username,
                status: Some(report.status),
                failed_step: report.failure.as_ref().map(|f| f.step),
                reason: report.failure.map(|f| for_caller(&f.error, ctx)),
                value,
            })
        }
    }
}

impl SubResource for UserCredential {
    type Of = OrcaUser;
    type Body = CredentialBody;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: UserKey,
        body: CredentialBody,
        ctx: &contract::ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                let account = owned_account(&key, &body.account_id, ctx)?;
                let (summary, action) = match body.action {
                    CredentialAction::Reveal => ("would be shown", "reveal"),
                    CredentialAction::Rotate => ("would be replaced", "rotate"),
                };
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "accounts",
                    account.id.as_str(),
                    format!("the credential of `{}` {summary}", account.name),
                    action,
                ));
            }
            let account_id = body.account_id.to_string();
            let action = body.action;
            let value = super::resource::audit_failure(
                ctx,
                "account credential",
                &account_id,
                act(&key, body, ctx).await,
            )?;
            tracing::info!(target: "audit", user_id = %key.id.as_str(), account_id = %account_id, action = ?action, "account credential");
            Ok(Mutation::Applied { value })
        })
    }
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
            created_at: utils::time::Timestamp::at_unix_millis(0),
            updated_at: utils::time::Timestamp::at_unix_millis(0),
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
}
