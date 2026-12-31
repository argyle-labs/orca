use std::marker::PhantomData;

use anyhow::Result;
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{OptionalExtension, ToSql, params_from_iter};

use crate::pool::Db;

pub use rusqlite as sqlite;
pub use rusqlite::Row as SqlRow;
pub use rusqlite::types::{FromSql, Value as SqlValue};
pub use serde_json as json;

pub trait TableRow: Sized + Send + 'static {
    const TABLE: &'static str;
    const KEY: &'static str;
    const COLUMNS: &'static [&'static str];
    const WRITTEN: &'static [&'static str];

    fn key(&self) -> rusqlite::Result<Value>;
    fn written(&self) -> rusqlite::Result<Vec<Value>>;
    fn read(row: &SqlRow<'_>) -> rusqlite::Result<Self>;
}

pub fn value<T: ToSql + ?Sized>(field: &T) -> rusqlite::Result<Value> {
    Ok(match field.to_sql()? {
        ToSqlOutput::Owned(v) => v,
        ToSqlOutput::Borrowed(r) => match r {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(i) => Value::Integer(i),
            ValueRef::Real(f) => Value::Real(f),
            ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Value::Blob(b.to_vec()),
        },
        other @ (ToSqlOutput::Arg(_) | _) => {
            return Err(rusqlite::Error::ToSqlConversionFailure(
                format!("unsupported column value {other:?}").into(),
            ));
        }
    })
}

#[macro_export]
macro_rules! text_column {
    ($ty:ty) => {
        impl $crate::table::sqlite::ToSql for $ty {
            fn to_sql(
                &self,
            ) -> $crate::table::sqlite::Result<$crate::table::sqlite::types::ToSqlOutput<'_>> {
                let text = $crate::table::json::to_value(self)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .ok_or_else(|| {
                        $crate::table::sqlite::Error::ToSqlConversionFailure(
                            format!("{} is not a text column", stringify!($ty)).into(),
                        )
                    })?;
                Ok($crate::table::sqlite::types::ToSqlOutput::from(text))
            }
        }

        impl $crate::table::sqlite::types::FromSql for $ty {
            fn column_result(
                value: $crate::table::sqlite::types::ValueRef<'_>,
            ) -> $crate::table::sqlite::types::FromSqlResult<Self> {
                let text = value.as_str()?;
                $crate::table::json::from_value($crate::table::json::Value::String(text.to_owned()))
                    .map_err(|e| $crate::table::sqlite::types::FromSqlError::Other(Box::new(e)))
            }
        }
    };
}

#[macro_export]
macro_rules! json_column {
    ($ty:ty) => {
        impl $crate::table::sqlite::ToSql for $ty {
            fn to_sql(
                &self,
            ) -> $crate::table::sqlite::Result<$crate::table::sqlite::types::ToSqlOutput<'_>> {
                $crate::table::json::to_string(self)
                    .map($crate::table::sqlite::types::ToSqlOutput::from)
                    .map_err(|e| $crate::table::sqlite::Error::ToSqlConversionFailure(Box::new(e)))
            }
        }

        impl $crate::table::sqlite::types::FromSql for $ty {
            fn column_result(
                value: $crate::table::sqlite::types::ValueRef<'_>,
            ) -> $crate::table::sqlite::types::FromSqlResult<Self> {
                $crate::table::json::from_str(value.as_str()?)
                    .map_err(|e| $crate::table::sqlite::types::FromSqlError::Other(Box::new(e)))
            }
        }
    };
}

#[derive(Debug)]
pub struct Table<R>(PhantomData<R>);

fn select<R: TableRow>() -> String {
    format!("SELECT {} FROM {}", R::COLUMNS.join(", "), R::TABLE)
}

impl<R: TableRow> Table<R> {
    pub fn all() -> Result<Vec<R>> {
        Self::matching(&[])
    }

    pub fn matching(columns: &[(&str, Value)]) -> Result<Vec<R>> {
        let clause = columns
            .iter()
            .enumerate()
            .map(|(i, (col, _))| Ok(format!("{} = ?{}", checked::<R>(col)?, i + 1)))
            .collect::<Result<Vec<_>>>()?;
        let sql = if clause.is_empty() {
            select::<R>()
        } else {
            format!("{} WHERE {}", select::<R>(), clause.join(" AND "))
        };
        let values: Vec<Value> = columns.iter().map(|(_, v)| v.clone()).collect();
        Db::process().read(|conn| {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(values), |r| R::read(r))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn get<K: ToSql>(key: &K) -> Result<Option<R>> {
        let sql = format!("{} WHERE {} = ?1", select::<R>(), R::KEY);
        let key = value(key)?;
        Db::process().read(|conn| Ok(conn.query_row(&sql, [key], |r| R::read(r)).optional()?))
    }

    pub fn insert(row: &R) -> Result<()> {
        let sql = format!(
            "INSERT INTO {} ({}) VALUES ({})",
            R::TABLE,
            R::WRITTEN.join(", "),
            placeholders(R::WRITTEN.len())
        );
        let values = row.written()?;
        Db::process().write(|conn| {
            conn.execute(&sql, params_from_iter(values))?;
            Ok(())
        })
    }

    pub fn upsert(row: &R) -> Result<()> {
        let sets = R::WRITTEN
            .iter()
            .filter(|c| **c != R::KEY)
            .map(|c| format!("{c} = excluded.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT({}) DO UPDATE SET {sets}",
            R::TABLE,
            R::WRITTEN.join(", "),
            placeholders(R::WRITTEN.len()),
            R::KEY
        );
        let values = row.written()?;
        Db::process().write(|conn| {
            conn.execute(&sql, params_from_iter(values))?;
            Ok(())
        })
    }

    pub fn update(row: &R) -> Result<bool> {
        let sets = R::WRITTEN
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c} = ?{}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "UPDATE {} SET {sets} WHERE {} = ?{}",
            R::TABLE,
            R::KEY,
            R::WRITTEN.len() + 1
        );
        let mut values = row.written()?;
        values.push(row.key()?);
        Db::process().write(|conn| Ok(conn.execute(&sql, params_from_iter(values))? > 0))
    }

    pub fn set(columns: &[(&str, Value)], wherever: &[(&str, Value)]) -> Result<usize> {
        let sets = columns
            .iter()
            .enumerate()
            .map(|(i, (c, _))| Ok(format!("{} = ?{}", checked::<R>(c)?, i + 1)))
            .collect::<Result<Vec<_>>>()?;
        let clause = wherever
            .iter()
            .enumerate()
            .map(|(i, (c, _))| Ok(format!("{} = ?{}", checked::<R>(c)?, columns.len() + i + 1)))
            .collect::<Result<Vec<_>>>()?;
        let mut sql = format!("UPDATE {} SET {}", R::TABLE, sets.join(", "));
        if !clause.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clause.join(" AND "));
        }
        let values: Vec<Value> = columns
            .iter()
            .chain(wherever)
            .map(|(_, v)| v.clone())
            .collect();
        Db::process().write(|conn| Ok(conn.execute(&sql, params_from_iter(values))?))
    }

    pub fn delete<K: ToSql>(key: &K) -> Result<bool> {
        let sql = format!("DELETE FROM {} WHERE {} = ?1", R::TABLE, R::KEY);
        let key = value(key)?;
        Db::process().write(|conn| Ok(conn.execute(&sql, [key])? > 0))
    }
}

fn checked<R: TableRow>(column: &str) -> Result<&'static str> {
    R::COLUMNS
        .iter()
        .copied()
        .find(|c| *c == column)
        .ok_or_else(|| anyhow::anyhow!("`{column}` is not a column of {}", R::TABLE))
}

fn placeholders(n: usize) -> String {
    (1..=n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}
