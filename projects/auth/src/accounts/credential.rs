use anyhow::Result;
use contract::OrcaError;
use contract::account::AccountKind;
use utils::id::Id;

use super::store::{self, Account};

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
    let accounts =
        db::pool::Db::process().read(|c| store::list(c, &store::AccountFilter::default()))?;
    Ok(OwnedCredentialList {
        credentials: owned_by(accounts, &user_id),
    })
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
}
