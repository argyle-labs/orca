use anyhow::{Result, bail};
use contract::account::{AccountKind, AccountRef, NonEmpty};
use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;

#[derive::snake_aliases]
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: Id,
    pub unit_id: Id,
    pub name: String,
    pub kind: AccountKind,
    pub provider: String,
    pub roles: Vec<String>,
    pub secret_ref: String,
    pub managed: bool,
    pub enabled: bool,
    pub tags: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Account {
    pub fn owner_ref(&self) -> Result<AccountRef> {
        Ok(AccountRef {
            unit_id: self.unit_id.clone(),
            account: self.name.parse::<NonEmpty>().map_err(anyhow::Error::msg)?,
        })
    }
}

#[derive(Default)]
pub struct Filter<'a> {
    pub unit_id: Option<&'a Id>,
    pub kind: Option<AccountKind>,
    pub tag: Option<&'a str>,
}

const COLUMNS: &str = "id, unit_id, name, kind, provider, roles, secret_ref, managed, enabled, tags, created_at, updated_at";

fn json_col<T: serde::de::DeserializeOwned>(i: usize, s: &str) -> rusqlite::Result<T> {
    serde_json::from_str(s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn id_col(i: usize, s: &str) -> rusqlite::Result<Id> {
    s.parse().map_err(|e: utils::id::InvalidId| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn kind_text(kind: AccountKind) -> Result<String> {
    match serde_json::to_value(kind)? {
        serde_json::Value::String(s) => Ok(s),
        other => bail!("account kind encodes as {other}"),
    }
}

fn kind_col(i: usize, s: String) -> rusqlite::Result<AccountKind> {
    serde_json::from_value(serde_json::Value::String(s)).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn row_to_account(r: &rusqlite::Row<'_>) -> rusqlite::Result<Account> {
    let id: String = r.get(0)?;
    let unit_id: String = r.get(1)?;
    let kind: String = r.get(3)?;
    let roles: String = r.get(5)?;
    let tags: String = r.get(9)?;
    Ok(Account {
        id: id_col(0, &id)?,
        unit_id: id_col(1, &unit_id)?,
        name: r.get(2)?,
        kind: kind_col(3, kind)?,
        provider: r.get(4)?,
        roles: json_col(5, &roles)?,
        secret_ref: r.get(6)?,
        managed: r.get(7)?,
        enabled: r.get(8)?,
        tags: json_col(9, &tags)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

pub fn insert(conn: &Connection, a: &Account) -> Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO accounts ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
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
            serde_json::to_string(&a.tags)?,
            a.created_at,
            a.updated_at,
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

pub fn exists_on_unit(conn: &Connection, unit_id: &Id, name: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM accounts WHERE unit_id = ?1 AND name = ?2",
            params![unit_id.as_str(), name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn list(conn: &Connection, filter: &Filter<'_>) -> Result<Vec<Account>> {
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
        "UPDATE accounts SET roles = ?2, enabled = ?3, tags = ?4, updated_at = ?5 WHERE id = ?1",
        params![
            a.id.as_str(),
            serde_json::to_string(&a.roles)?,
            a.enabled,
            serde_json::to_string(&a.tags)?,
            a.updated_at,
        ],
    )?;
    Ok(())
}

pub fn delete(conn: &Connection, id: &Id) -> Result<bool> {
    Ok(conn.execute("DELETE FROM accounts WHERE id = ?1", params![id.as_str()])? > 0)
}

pub fn units_managed_by(conn: &Connection) -> Result<Vec<(String, Id)>> {
    let mut stmt = conn.prepare("SELECT DISTINCT provider, unit_id FROM accounts")?;
    let rows = stmt
        .query_map([], |r| {
            let unit: String = r.get(1)?;
            Ok((r.get::<_, String>(0)?, id_col(1, &unit)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
