use anyhow::{Result, anyhow, bail};

use crate::abi::{DbOp, DbReply, DbValue, SecretOp, SecretReply};
use crate::capsink::cap_route;

pub fn db_op(op: &DbOp) -> Result<DbReply> {
    if let Some(reply_json) = cap_route("db.op", &serde_json::to_string(op)?) {
        return Ok(serde_json::from_str(&reply_json?)?);
    }
    #[cfg(feature = "db-incore")]
    {
        db::plugin_tables::exec_db_op_pooled(op)
    }
    #[cfg(not(feature = "db-incore"))]
    Err(anyhow!(
        "core DB service not installed (no capability sink)"
    ))
}

pub(crate) fn db_op_as(op: &DbOp, principal: &str) -> Result<DbReply> {
    if let Some(reply_json) = cap_route("db.op", &serde_json::to_string(op)?) {
        return Ok(serde_json::from_str(&reply_json?)?);
    }
    #[cfg(feature = "db-incore")]
    {
        db::pool::Db::process()
            .write(|conn| db::plugin_db_policy::exec_db_op_policed(conn, op, principal))
    }
    #[cfg(not(feature = "db-incore"))]
    {
        let _ = principal;
        Err(anyhow!(
            "core DB service not installed (no capability sink)"
        ))
    }
}

pub(crate) fn secret_op(op: &SecretOp) -> Result<SecretReply> {
    secret_op_as(
        op,
        #[cfg(feature = "db-incore")]
        &secrets::Principal::Core,
    )
}

pub(crate) fn secret_op_as(
    op: &SecretOp,
    #[cfg(feature = "db-incore")] principal: &secrets::Principal,
) -> Result<SecretReply> {
    if let Some(reply_json) = cap_route("secret.op", &serde_json::to_string(op)?) {
        return Ok(serde_json::from_str(&reply_json?)?);
    }
    #[cfg(feature = "db-incore")]
    {
        secrets::exec_secret_op_pooled(principal, op)
    }
    #[cfg(not(feature = "db-incore"))]
    Err(anyhow!(
        "core secrets service not installed (no capability sink)"
    ))
}

pub trait ToDbValue {
    fn to_dbvalue(&self) -> DbValue;
}

pub trait FromDbValue: Sized {
    fn from_dbvalue(v: &DbValue) -> Result<Self>;
}

macro_rules! int_dbvalue {
    ($($t:ty),*) => { $(
        impl ToDbValue for $t {
            fn to_dbvalue(&self) -> DbValue { DbValue::Int(i64::from(*self)) }
        }
        impl FromDbValue for $t {
            fn from_dbvalue(v: &DbValue) -> Result<Self> {
                match v {
                    DbValue::Int(n) => <$t>::try_from(*n).map_err(|_| {
                        anyhow!(concat!("integer out of range for ", stringify!($t), ": {}"), n)
                    }),
                    DbValue::Bool(b) => Ok(<$t>::from(*b)),
                    other @ (DbValue::Null | DbValue::Real(_) | DbValue::Text(_) | DbValue::Blob(_)) => {
                        bail!(concat!("expected integer for ", stringify!($t), ", got {:?}"), other)
                    }
                }
            }
        }
    )* };
}
int_dbvalue!(i64, i32, i16, i8, u32, u16, u8);

impl ToDbValue for u64 {
    fn to_dbvalue(&self) -> DbValue {
        DbValue::Int(i64::from_ne_bytes(self.to_ne_bytes()))
    }
}
impl FromDbValue for u64 {
    fn from_dbvalue(v: &DbValue) -> Result<Self> {
        match v {
            DbValue::Int(n) => Ok(Self::from_ne_bytes(n.to_ne_bytes())),
            DbValue::Bool(b) => Ok(Self::from(*b)),
            other @ (DbValue::Null | DbValue::Real(_) | DbValue::Text(_) | DbValue::Blob(_)) => {
                bail!("expected integer for u64, got {other:?}")
            }
        }
    }
}

impl ToDbValue for String {
    fn to_dbvalue(&self) -> DbValue {
        DbValue::Text(self.clone())
    }
}
impl FromDbValue for String {
    fn from_dbvalue(v: &DbValue) -> Result<Self> {
        match v {
            DbValue::Text(s) => Ok(s.clone()),
            other @ (DbValue::Null
            | DbValue::Int(_)
            | DbValue::Real(_)
            | DbValue::Bool(_)
            | DbValue::Blob(_)) => bail!("expected text, got {other:?}"),
        }
    }
}

impl ToDbValue for bool {
    fn to_dbvalue(&self) -> DbValue {
        DbValue::Bool(*self)
    }
}
impl FromDbValue for bool {
    fn from_dbvalue(v: &DbValue) -> Result<Self> {
        match v {
            DbValue::Bool(b) => Ok(*b),
            DbValue::Int(n) => Ok(*n != 0),
            other @ (DbValue::Null | DbValue::Real(_) | DbValue::Text(_) | DbValue::Blob(_)) => {
                bail!("expected bool, got {other:?}")
            }
        }
    }
}

pub(crate) fn int_to_real(n: i64) -> f64 {
    let high = i32::try_from(n >> 32).unwrap_or_default();
    let low = u32::try_from(n & 0xFFFF_FFFF).unwrap_or_default();
    f64::from(high).mul_add(4_294_967_296.0, f64::from(low))
}

impl ToDbValue for f64 {
    fn to_dbvalue(&self) -> DbValue {
        DbValue::Real(*self)
    }
}
impl FromDbValue for f64 {
    fn from_dbvalue(v: &DbValue) -> Result<Self> {
        match v {
            DbValue::Real(f) => Ok(*f),
            DbValue::Int(n) => Ok(int_to_real(*n)),
            other @ (DbValue::Null | DbValue::Text(_) | DbValue::Bool(_) | DbValue::Blob(_)) => {
                bail!("expected real, got {other:?}")
            }
        }
    }
}

impl<T: ToDbValue> ToDbValue for Option<T> {
    fn to_dbvalue(&self) -> DbValue {
        self.as_ref().map_or(DbValue::Null, ToDbValue::to_dbvalue)
    }
}
impl<T: FromDbValue> FromDbValue for Option<T> {
    fn from_dbvalue(v: &DbValue) -> Result<Self> {
        match v {
            DbValue::Null => Ok(None),
            other @ (DbValue::Int(_)
            | DbValue::Real(_)
            | DbValue::Text(_)
            | DbValue::Bool(_)
            | DbValue::Blob(_)) => Ok(Some(T::from_dbvalue(other)?)),
        }
    }
}

pub fn field_from_row<T: FromDbValue>(row: &crate::abi::DbRow, col: &str) -> Result<T> {
    T::from_dbvalue(row.get(col).unwrap_or(&DbValue::Null))
}

#[must_use]
pub fn map_insert_conflict(err: anyhow::Error, plugin: &str, name: &str) -> anyhow::Error {
    let msg = format!("{err:#}");
    if msg.contains("UNIQUE") || msg.contains("PRIMARY") {
        anyhow!("{plugin} endpoint '{name}' already exists; use {plugin}.update")
    } else {
        err
    }
}

pub fn validate_endpoint_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if !ok {
        bail!("invalid endpoint name {name:?}: must match ^[a-z0-9][a-z0-9_-]{{0,63}}$");
    }
    Ok(())
}

#[must_use]
pub fn missing_row_error(plugin: &str, name: &str) -> anyhow::Error {
    anyhow!("{plugin} endpoint '{name}' not registered; use {plugin}.create")
}
