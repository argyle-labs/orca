use anyhow::{Result, bail};
use contract::account::{AccountKind, AccountRef, NonEmpty};
use db::table::{Json, Table, Where};
use serde::Serialize;
use utils::id::Id;
use utils::time::Timestamp;

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum AccountState {
    Pending,
    Active,
}

#[orca::object(
    aliases = snake,
    eq,
    description = "A login on a unit, backed by an orca secret no other account uses. A credential value is never returned.",
    filter(name = AccountListFilter, description = "Which accounts a list returns."),
    sort(name = AccountSortKey, description = "What an account list is ordered by."),
    resource = "accounts",
    view(group = Access, order = 3),
    verbs(list, get, create, patch, delete),
    sub(
        rotate = super::resource::AccountRotate,
        recover = super::resource::AccountRecover,
        verify = super::resource::AccountVerify,
        holders = super::resource::AccountBind,
        unbind = super::resource::AccountUnbind,
    ),
    sublist(
        holders = super::resource::AccountHolders,
        rotations = super::resource::AccountRotations,
    ),
)]
pub struct Account {
    pub id: Id,
    #[orca(filter)]
    pub unit_id: Id,
    #[orca(sort(default), search)]
    pub name: String,
    pub kind: AccountKind,
    #[orca(filter, sort)]
    pub provider: String,
    pub roles: Vec<String>,
    pub secret_ref: String,
    pub managed: bool,
    pub enabled: bool,
    pub state: AccountState,
    pub tags: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    #[orca(optional)]
    pub owner_user_id: Option<Id>,
}

impl Account {
    pub fn owner_ref(&self) -> Result<AccountRef> {
        Ok(AccountRef {
            unit_id: self.unit_id.clone(),
            account: self.name.parse::<NonEmpty>().map_err(anyhow::Error::msg)?,
        })
    }
}

#[orca::object(aliases = snake, eq)]
pub struct AccountHolder {
    pub account_id: Id,
    pub consumer_unit_id: Id,
    pub provider: String,
    pub setting: String,
    pub created_at: Timestamp,
}

#[derive(Default, Debug)]
pub struct AccountFilter<'a> {
    pub unit_id: Option<&'a Id>,
    pub kind: Option<AccountKind>,
    pub tag: Option<&'a str>,
}

#[orca::object(
    table = "accounts",
    index(name = "idx_accounts_unit", columns = ["unit_id"])
)]
#[derive(Debug, Clone)]
pub struct AccountRow {
    #[orca(key)]
    pub id: Id,
    pub unit_id: Id,
    pub name: String,
    pub kind: String,
    pub provider: String,
    #[orca(default = "[]")]
    pub roles: Json<Vec<String>>,
    #[orca(unique)]
    pub secret_ref: String,
    #[orca(default = false)]
    pub managed: bool,
    #[orca(default = true)]
    pub enabled: bool,
    pub state: String,
    #[orca(default = "[]")]
    pub tags: Json<Vec<String>>,
    pub created_at: i64,
    pub updated_at: i64,
    #[orca(clear)]
    pub owner_user_id: Option<Id>,
}

#[orca::object(
    table = "account_holders",
    key = ["account_id", "consumer_unit_id", "setting"]
)]
#[derive(Debug, Clone)]
pub struct AccountHolderRow {
    #[orca(references = AccountRow)]
    pub account_id: Id,
    pub consumer_unit_id: Id,
    pub provider: String,
    pub setting: String,
    pub created_at: i64,
}

fn text<T: Serialize>(v: T) -> Result<String> {
    match serde_json::to_value(v)? {
        serde_json::Value::String(s) => Ok(s),
        other @ (serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_)) => bail!("value encodes as {other}"),
    }
}

fn parsed<T: serde::de::DeserializeOwned>(s: String) -> Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(s))?)
}

impl AccountRow {
    fn of(a: &Account) -> Result<Self> {
        Ok(Self {
            id: a.id.clone(),
            unit_id: a.unit_id.clone(),
            name: a.name.clone(),
            kind: text(a.kind)?,
            provider: a.provider.clone(),
            roles: Json(a.roles.clone()),
            secret_ref: a.secret_ref.clone(),
            managed: a.managed,
            enabled: a.enabled,
            state: a.state.as_str().to_owned(),
            tags: Json(a.tags.clone()),
            created_at: a.created_at.unix_millis(),
            updated_at: a.updated_at.unix_millis(),
            owner_user_id: a.owner_user_id.clone(),
        })
    }

    fn account(self) -> Result<Account> {
        Ok(Account {
            id: self.id,
            unit_id: self.unit_id,
            name: self.name,
            kind: parsed(self.kind)?,
            provider: self.provider,
            roles: self.roles.0,
            secret_ref: self.secret_ref,
            managed: self.managed,
            enabled: self.enabled,
            state: parsed(self.state)?,
            tags: self.tags.0,
            created_at: Timestamp::at_unix_millis(self.created_at),
            updated_at: Timestamp::at_unix_millis(self.updated_at),
            owner_user_id: self.owner_user_id,
        })
    }
}

pub fn insert(a: &Account) -> Result<()> {
    Table::<AccountRow>::insert(&AccountRow::of(a)?)
}

pub fn get(id: &Id) -> Result<Option<Account>> {
    Table::<AccountRow>::get(id)?
        .map(AccountRow::account)
        .transpose()
}

pub fn require(id: &Id) -> Result<Account> {
    get(id)?
        .ok_or_else(|| contract::OrcaError::not_found(format!("no account with id {id}")).into())
}

pub fn conflict(unit_id: &Id, name: &str, secret_ref: &str) -> Result<Option<String>> {
    let named = Where::<AccountRow>::new()
        .is(AccountRowColumn::UnitId, unit_id)?
        .is(AccountRowColumn::Name, name)?;
    if !Table::<AccountRow>::matching(&named)?.is_empty() {
        return Ok(Some(format!(
            "unit {unit_id} already has an account named '{name}'"
        )));
    }
    let backing = Where::<AccountRow>::new().is(AccountRowColumn::SecretRef, secret_ref)?;
    Ok(Table::<AccountRow>::matching(&backing)?.pop().map(|row| {
        format!(
            "secret '{secret_ref}' already backs account '{}' on unit {}",
            row.name, row.unit_id
        )
    }))
}

pub fn list(filter: &AccountFilter<'_>) -> Result<Vec<Account>> {
    let mut rows = match filter.unit_id {
        Some(unit) => Table::<AccountRow>::matching(
            &Where::<AccountRow>::new().is(AccountRowColumn::UnitId, unit)?,
        )?,
        None => Table::<AccountRow>::all()?,
    };
    rows.sort_by(|a, b| (a.unit_id.as_str(), &a.name).cmp(&(b.unit_id.as_str(), &b.name)));
    let accounts = rows
        .into_iter()
        .map(AccountRow::account)
        .collect::<Result<Vec<_>>>()?;
    Ok(accounts
        .into_iter()
        .filter(|a| filter.kind.is_none_or(|k| a.kind == k))
        .filter(|a| filter.tag.is_none_or(|t| a.tags.iter().any(|x| x == t)))
        .collect())
}

pub fn update(a: &Account) -> Result<()> {
    Table::<AccountRow>::update(
        &a.id,
        &AccountRowChanges {
            roles: Some(Json(a.roles.clone())),
            enabled: Some(a.enabled),
            tags: Some(Json(a.tags.clone())),
            state: Some(a.state.as_str().to_owned()),
            updated_at: Some(a.updated_at.unix_millis()),
            owner_user_id: Some(a.owner_user_id.clone()),
            ..AccountRowChanges::default()
        },
    )
    .map(drop)
}

pub fn delete(id: &Id) -> Result<bool> {
    Table::<AccountRow>::delete(id)
}

pub fn holders_of(account_id: &Id) -> Result<Vec<AccountHolder>> {
    let mut rows = Table::<AccountHolderRow>::matching(
        &Where::<AccountHolderRow>::new().is(AccountHolderRowColumn::AccountId, account_id)?,
    )?;
    rows.sort_by(|a, b| {
        (a.consumer_unit_id.as_str(), &a.setting).cmp(&(b.consumer_unit_id.as_str(), &b.setting))
    });
    Ok(rows
        .into_iter()
        .map(|r| AccountHolder {
            account_id: r.account_id,
            consumer_unit_id: r.consumer_unit_id,
            provider: r.provider,
            setting: r.setting,
            created_at: Timestamp::at_unix_millis(r.created_at),
        })
        .collect())
}

pub fn insert_holder(h: &AccountHolder) -> Result<()> {
    Table::<AccountHolderRow>::insert(&AccountHolderRow {
        account_id: h.account_id.clone(),
        consumer_unit_id: h.consumer_unit_id.clone(),
        provider: h.provider.clone(),
        setting: h.setting.clone(),
        created_at: h.created_at.unix_millis(),
    })
}

pub fn delete_holder(account_id: &Id, unit: &Id, setting: &str) -> Result<bool> {
    Table::<AccountHolderRow>::delete(&(account_id, unit, setting))
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum JournalStep {
    Started,
    Stored,
    Applied,
    Verified,
    RollingBack,
    Done,
}

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum JournalStatus {
    Running,
    Rotated,
    Failed,
    RolledBack,
    RollbackIncomplete,
    Recovered,
}

#[orca::object(aliases = snake, eq)]
pub struct Rotation {
    pub id: Id,
    pub account_id: Id,
    pub secret_ref: String,
    pub step: JournalStep,
    pub status: JournalStatus,
    #[orca(optional)]
    pub error: Option<String>,
    pub started_at: Timestamp,
    pub updated_at: Timestamp,
}

#[orca::object(
    table = "account_rotations",
    index(name = "idx_account_rotations_running_account", columns = ["account_id"], unique, filter = "status = 'running'"),
    index(name = "idx_account_rotations_running_secret", columns = ["secret_ref"], unique, filter = "status = 'running'")
)]
#[derive(Debug, Clone)]
pub struct RotationRow {
    #[orca(key)]
    pub id: Id,
    pub account_id: Id,
    pub secret_ref: String,
    pub step: String,
    pub status: String,
    pub error: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
}

impl RotationRow {
    fn rotation(self) -> Result<Rotation> {
        Ok(Rotation {
            id: self.id,
            account_id: self.account_id,
            secret_ref: self.secret_ref,
            step: parsed(self.step)?,
            status: parsed(self.status)?,
            error: self.error,
            started_at: Timestamp::at_unix_millis(self.started_at),
            updated_at: Timestamp::at_unix_millis(self.updated_at),
        })
    }
}

pub fn begin_rotation(account: &Account, now: i64) -> Result<Rotation> {
    if let Some(open) = running_rotation(&account.id)? {
        bail!(
            "account {} has an unfinished rotation {} (step {:?}); run `account recover` once no rotation is in progress",
            account.id,
            open.id,
            open.step
        );
    }
    let row = RotationRow {
        id: Id::mint(),
        account_id: account.id.clone(),
        secret_ref: account.secret_ref.clone(),
        step: text(JournalStep::Started)?,
        status: text(JournalStatus::Running)?,
        error: None,
        started_at: now,
        updated_at: now,
    };
    Table::<RotationRow>::insert(&row)?;
    row.rotation()
}

#[derive(Debug, Clone, Copy)]
pub struct RotationJournalEntry<'a> {
    pub step: JournalStep,
    pub status: JournalStatus,
    pub error: Option<&'a str>,
}

pub fn record_rotation(id: &Id, entry: RotationJournalEntry<'_>, now: i64) -> Result<()> {
    Table::<RotationRow>::update(
        id,
        &RotationRowChanges {
            step: Some(text(entry.step)?),
            status: Some(text(entry.status)?),
            error: entry.error.map(ToOwned::to_owned),
            updated_at: Some(now),
            ..RotationRowChanges::default()
        },
    )
    .map(drop)
}

pub fn running_rotation(account_id: &Id) -> Result<Option<Rotation>> {
    let secret_ref = Table::<AccountRow>::get(account_id)?.map(|a| a.secret_ref);
    Table::<RotationRow>::matching(
        &Where::<RotationRow>::new()
            .is(RotationRowColumn::Status, &text(JournalStatus::Running)?)?,
    )?
    .into_iter()
    .find(|r| &r.account_id == account_id || secret_ref.as_ref() == Some(&r.secret_ref))
    .map(RotationRow::rotation)
    .transpose()
}

pub fn rotations_of(account_id: &Id) -> Result<Vec<Rotation>> {
    let mut rows = Table::<RotationRow>::matching(
        &Where::<RotationRow>::new().is(RotationRowColumn::AccountId, account_id)?,
    )?;
    rows.sort_by(|a, b| (b.started_at, b.id.as_str()).cmp(&(a.started_at, a.id.as_str())));
    rows.into_iter().map(RotationRow::rotation).collect()
}
