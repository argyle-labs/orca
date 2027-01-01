use anyhow::{Result, bail};
use contract::account::{AccountKind, AccountRef, NonEmpty};
use rusqlite::{Connection, OptionalExtension, params};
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

const COLUMNS: &str = "id, unit_id, name, kind, provider, roles, secret_ref, managed, enabled, state, tags, created_at, updated_at, owner_user_id";

fn conversion(i: usize, e: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
}

fn json_col<T: serde::de::DeserializeOwned>(i: usize, s: &str) -> rusqlite::Result<T> {
    serde_json::from_str(s).map_err(|e| conversion(i, e))
}

fn text_col<T: serde::de::DeserializeOwned>(i: usize, s: String) -> rusqlite::Result<T> {
    serde_json::from_value(serde_json::Value::String(s)).map_err(|e| conversion(i, e))
}

fn id_col(i: usize, s: &str) -> rusqlite::Result<Id> {
    s.parse()
        .map_err(|e: utils::id::InvalidId| conversion(i, e))
}

fn kind_text(kind: AccountKind) -> Result<String> {
    match serde_json::to_value(kind)? {
        serde_json::Value::String(s) => Ok(s),
        other @ (serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_)) => bail!("account kind encodes as {other}"),
    }
}

fn row_to_account(r: &rusqlite::Row<'_>) -> rusqlite::Result<Account> {
    let id: String = r.get(0)?;
    let unit_id: String = r.get(1)?;
    let roles: String = r.get(5)?;
    let tags: String = r.get(10)?;
    Ok(Account {
        id: id_col(0, &id)?,
        unit_id: id_col(1, &unit_id)?,
        name: r.get(2)?,
        kind: text_col(3, r.get(3)?)?,
        provider: r.get(4)?,
        roles: json_col(5, &roles)?,
        secret_ref: r.get(6)?,
        managed: r.get(7)?,
        enabled: r.get(8)?,
        state: text_col(9, r.get(9)?)?,
        tags: json_col(10, &tags)?,
        created_at: Timestamp::at_unix_millis(r.get(11)?),
        updated_at: Timestamp::at_unix_millis(r.get(12)?),
        owner_user_id: r
            .get::<_, Option<String>>(13)?
            .map(|o| id_col(13, &o))
            .transpose()?,
    })
}

pub fn insert(conn: &Connection, a: &Account) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO accounts ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
        ),
        params![
            a.id.as_str(),
            a.unit_id.as_str(),
            a.name,
            kind_text(a.kind)?,
            a.provider,
            serde_json::to_string(&a.roles)?,
            a.secret_ref,
            a.managed,
            a.enabled,
            a.state.as_str(),
            serde_json::to_string(&a.tags)?,
            a.created_at.unix_millis(),
            a.updated_at.unix_millis(),
            a.owner_user_id.as_ref().map(Id::as_str),
        ],
    )?;
    Ok(())
}

pub fn get(conn: &Connection, id: &Id) -> Result<Option<Account>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM accounts WHERE id = ?1"),
            params![id.as_str()],
            row_to_account,
        )
        .optional()?)
}

pub fn require(conn: &Connection, id: &Id) -> Result<Account> {
    get(conn, id)?.ok_or_else(|| anyhow::anyhow!("no account with id {id}"))
}

pub fn conflict(
    conn: &Connection,
    unit_id: &Id,
    name: &str,
    secret_ref: &str,
) -> Result<Option<String>> {
    let clash: Option<(String, String)> = conn
        .query_row(
            "SELECT unit_id, name FROM accounts WHERE (unit_id = ?1 AND name = ?2) OR secret_ref = ?3",
            params![unit_id.as_str(), name, secret_ref],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(clash.map(|(unit, existing)| {
        if unit == unit_id.as_str() && existing == name {
            format!("unit {unit_id} already has an account named '{name}'")
        } else {
            format!("secret '{secret_ref}' already backs account '{existing}' on unit {unit}")
        }
    }))
}

pub fn list(conn: &Connection, filter: &AccountFilter<'_>) -> Result<Vec<Account>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM accounts ORDER BY unit_id, name"
    ))?;
    let all = stmt
        .query_map([], row_to_account)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(all
        .into_iter()
        .filter(|a| filter.unit_id.is_none_or(|u| &a.unit_id == u))
        .filter(|a| filter.kind.is_none_or(|k| a.kind == k))
        .filter(|a| filter.tag.is_none_or(|t| a.tags.iter().any(|x| x == t)))
        .collect())
}

pub fn update(conn: &Connection, a: &Account) -> Result<()> {
    conn.execute(
        "UPDATE accounts SET roles = ?2, enabled = ?3, tags = ?4, state = ?5, updated_at = ?6, owner_user_id = ?7 WHERE id = ?1",
        params![
            a.id.as_str(),
            serde_json::to_string(&a.roles)?,
            a.enabled,
            serde_json::to_string(&a.tags)?,
            a.state.as_str(),
            a.updated_at.unix_millis(),
            a.owner_user_id.as_ref().map(Id::as_str),
        ],
    )?;
    Ok(())
}

pub fn delete(conn: &Connection, id: &Id) -> Result<bool> {
    Ok(conn.execute("DELETE FROM accounts WHERE id = ?1", params![id.as_str()])? > 0)
}

fn row_to_holder(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccountHolder> {
    let account: String = r.get(0)?;
    let unit: String = r.get(1)?;
    Ok(AccountHolder {
        account_id: id_col(0, &account)?,
        consumer_unit_id: id_col(1, &unit)?,
        provider: r.get(2)?,
        setting: r.get(3)?,
        created_at: Timestamp::at_unix_millis(r.get(4)?),
    })
}

pub fn holders_of(conn: &Connection, account_id: &Id) -> Result<Vec<AccountHolder>> {
    let mut stmt = conn.prepare(
        "SELECT account_id, consumer_unit_id, provider, setting, created_at FROM account_holders
         WHERE account_id = ?1 ORDER BY consumer_unit_id, setting",
    )?;
    Ok(stmt
        .query_map(params![account_id.as_str()], row_to_holder)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn insert_holder(conn: &Connection, h: &AccountHolder) -> Result<()> {
    conn.execute(
        "INSERT INTO account_holders (account_id, consumer_unit_id, provider, setting, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            h.account_id.as_str(),
            h.consumer_unit_id.as_str(),
            h.provider,
            h.setting,
            h.created_at.unix_millis(),
        ],
    )?;
    Ok(())
}

pub fn delete_holder(conn: &Connection, account_id: &Id, unit: &Id, setting: &str) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM account_holders WHERE account_id = ?1 AND consumer_unit_id = ?2 AND setting = ?3",
        params![account_id.as_str(), unit.as_str(), setting],
    )? > 0)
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

fn enum_text<T: Serialize>(v: T) -> Result<String> {
    match serde_json::to_value(v)? {
        serde_json::Value::String(s) => Ok(s),
        other @ (serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_)) => bail!("journal value encodes as {other}"),
    }
}

fn row_to_rotation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Rotation> {
    let id: String = r.get(0)?;
    let account: String = r.get(1)?;
    Ok(Rotation {
        id: id_col(0, &id)?,
        account_id: id_col(1, &account)?,
        secret_ref: r.get(2)?,
        step: text_col(3, r.get(3)?)?,
        status: text_col(4, r.get(4)?)?,
        error: r.get(5)?,
        started_at: Timestamp::at_unix_millis(r.get(6)?),
        updated_at: Timestamp::at_unix_millis(r.get(7)?),
    })
}

pub fn begin_rotation(conn: &Connection, account: &Account, now: i64) -> Result<Rotation> {
    if let Some(open) = running_rotation(conn, &account.id)? {
        bail!(
            "account {} has an unfinished rotation {} (step {:?}); run `account recover` once no rotation is in progress",
            account.id,
            open.id,
            open.step
        );
    }
    let rotation = Rotation {
        id: Id::mint(),
        account_id: account.id.clone(),
        secret_ref: account.secret_ref.clone(),
        step: JournalStep::Started,
        status: JournalStatus::Running,
        error: None,
        started_at: Timestamp::at_unix_millis(now),
        updated_at: Timestamp::at_unix_millis(now),
    };
    conn.execute(
        "INSERT INTO account_rotations (id, account_id, secret_ref, step, status, started_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![
            rotation.id.as_str(),
            rotation.account_id.as_str(),
            rotation.secret_ref,
            enum_text(rotation.step)?,
            enum_text(rotation.status)?,
            now,
        ],
    )?;
    Ok(rotation)
}

#[derive(Debug, Clone, Copy)]
pub struct RotationJournalEntry<'a> {
    pub step: JournalStep,
    pub status: JournalStatus,
    pub error: Option<&'a str>,
}

pub fn record_rotation(
    conn: &Connection,
    id: &Id,
    entry: RotationJournalEntry<'_>,
    now: i64,
) -> Result<()> {
    let RotationJournalEntry {
        step,
        status,
        error,
    } = entry;
    conn.execute(
        "UPDATE account_rotations SET step = ?2, status = ?3, error = COALESCE(?4, error), updated_at = ?5 WHERE id = ?1",
        params![id.as_str(), enum_text(step)?, enum_text(status)?, error, now],
    )?;
    Ok(())
}

pub fn running_rotation(conn: &Connection, account_id: &Id) -> Result<Option<Rotation>> {
    Ok(conn
        .query_row(
            "SELECT id, account_id, secret_ref, step, status, error, started_at, updated_at
             FROM account_rotations WHERE status = 'running' AND (account_id = ?1
               OR secret_ref = (SELECT secret_ref FROM accounts WHERE id = ?1))",
            params![account_id.as_str()],
            row_to_rotation,
        )
        .optional()?)
}

pub fn rotations_of(conn: &Connection, account_id: &Id) -> Result<Vec<Rotation>> {
    let mut stmt = conn.prepare(
        "SELECT id, account_id, secret_ref, step, status, error, started_at, updated_at
         FROM account_rotations WHERE account_id = ?1 ORDER BY started_at DESC, id DESC",
    )?;
    Ok(stmt
        .query_map(params![account_id.as_str()], row_to_rotation)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}
