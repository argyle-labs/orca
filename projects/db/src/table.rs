use std::marker::PhantomData;

use anyhow::Result;
use contract::api::SortDir;
use contract::paging::{ListCursor, Page, sort_field, sort_value};
use contract::resource::{
    ColumnMatch, ColumnValue, Filterable, Query, Resource, SortColumn, Sortable,
};
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{OptionalExtension, ToSql, params_from_iter};

use crate::pool::Db;

pub use rusqlite as sqlite;
pub use rusqlite::Row as SqlRow;
pub use rusqlite::types::{FromSql, Value as SqlValue};
pub use serde_json as json;

pub trait TableRow: Sized + Send + 'static {
    const TABLE: &'static str;
    const KEY: &'static [&'static str];
    const COLUMNS: &'static [&'static str];
    const WRITTEN: &'static [&'static str];
    const CONFLICT: &'static [&'static str] = &[];

    fn key(&self) -> rusqlite::Result<Vec<Value>>;
    fn written(&self) -> rusqlite::Result<Vec<Value>>;
    fn read(row: &SqlRow<'_>) -> rusqlite::Result<Self>;
}

pub trait Changeable: TableRow {
    type Changes: Default;

    fn changed(changes: &Self::Changes) -> rusqlite::Result<Vec<(&'static str, Value)>>;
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

pub trait KeyPart {
    fn part(&self) -> rusqlite::Result<Value>;
}

macro_rules! key_parts {
    ($($ty:ty),*) => {
        $(impl KeyPart for $ty {
            fn part(&self) -> rusqlite::Result<Value> {
                value(self)
            }
        })*
    };
}

key_parts!(str, String, i32, i64, u32, bool);

impl<M> KeyPart for utils::id::Id<M> {
    fn part(&self) -> rusqlite::Result<Value> {
        value(self)
    }
}

impl<T: KeyPart + ?Sized> KeyPart for &T {
    fn part(&self) -> rusqlite::Result<Value> {
        (**self).part()
    }
}

pub trait TableKey {
    fn values(&self) -> rusqlite::Result<Vec<Value>>;
}

impl<T: KeyPart + ?Sized> TableKey for T {
    fn values(&self) -> rusqlite::Result<Vec<Value>> {
        Ok(vec![self.part()?])
    }
}

impl<A: KeyPart, B: KeyPart> TableKey for (A, B) {
    fn values(&self) -> rusqlite::Result<Vec<Value>> {
        Ok(vec![self.0.part()?, self.1.part()?])
    }
}

impl<A: KeyPart, B: KeyPart, C: KeyPart> TableKey for (A, B, C) {
    fn values(&self) -> rusqlite::Result<Vec<Value>> {
        Ok(vec![self.0.part()?, self.1.part()?, self.2.part()?])
    }
}

fn keyed<R: TableRow>(first: usize) -> String {
    R::KEY
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{c} = ?{}", first + i))
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn key_values<R: TableRow, K: TableKey + ?Sized>(key: &K) -> Result<Vec<Value>> {
    let values = key.values()?;
    anyhow::ensure!(
        values.len() == R::KEY.len(),
        "{} is keyed by {}",
        R::TABLE,
        R::KEY.join(", ")
    );
    Ok(values)
}

#[doc(hidden)]
#[macro_export]
macro_rules! stored_text_column {
    ($ty:ty, |$this:ident| $to_sql:expr, |$value:ident| $from_sql:expr) => {
        impl $crate::schema::Column for $ty {
            const KIND: $crate::schema::ColumnKind = $crate::schema::ColumnKind::Text;
        }

        impl $crate::table::sqlite::ToSql for $ty {
            fn to_sql(
                &self,
            ) -> $crate::table::sqlite::Result<$crate::table::sqlite::types::ToSqlOutput<'_>> {
                let $this = self;
                $to_sql
            }
        }

        impl $crate::table::sqlite::types::FromSql for $ty {
            fn column_result(
                $value: $crate::table::sqlite::types::ValueRef<'_>,
            ) -> $crate::table::sqlite::types::FromSqlResult<Self> {
                $from_sql
            }
        }
    };
}

#[macro_export]
macro_rules! text_column {
    ($ty:ty) => {
        $crate::stored_text_column!(
            $ty,
            |this| {
                let text = $crate::table::json::to_value(this)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .ok_or_else(|| {
                        $crate::table::sqlite::Error::ToSqlConversionFailure(
                            format!("{} is not a text column", stringify!($ty)).into(),
                        )
                    })?;
                Ok($crate::table::sqlite::types::ToSqlOutput::from(text))
            },
            |value| {
                let text = value.as_str()?;
                $crate::table::json::from_value($crate::table::json::Value::String(text.to_owned()))
                    .map_err(|e| $crate::table::sqlite::types::FromSqlError::Other(Box::new(e)))
            }
        );
    };
}

#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct Json<T>(pub T);

impl<T> std::ops::Deref for Json<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> crate::schema::Column for Json<T> {
    const KIND: crate::schema::ColumnKind = crate::schema::ColumnKind::Text;
}

impl<T: serde::Serialize> ToSql for Json<T> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        serde_json::to_string(&self.0)
            .map(ToSqlOutput::from)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
    }
}

impl<T: serde::de::DeserializeOwned> FromSql for Json<T> {
    fn column_result(value: ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        serde_json::from_str(value.as_str()?)
            .map(Json)
            .map_err(|e| rusqlite::types::FromSqlError::Other(Box::new(e)))
    }
}

#[derive(Debug)]
pub struct Table<R>(PhantomData<R>);

fn select<R: TableRow>() -> String {
    format!("SELECT {} FROM {}", R::COLUMNS.join(", "), R::TABLE)
}

fn conflict<R: TableRow>() -> String {
    if R::CONFLICT.is_empty() {
        R::KEY.join(", ")
    } else {
        R::CONFLICT.join(", ")
    }
}

impl<R: TableRow> Table<R> {
    pub fn all() -> Result<Vec<R>> {
        Self::matching(&[])
    }

    pub fn matching(columns: &[(&str, Value)]) -> Result<Vec<R>> {
        reading(|tx| tx.matching(columns))
    }

    pub fn get<K: TableKey + ?Sized>(key: &K) -> Result<Option<R>> {
        reading(|tx| tx.get(key))
    }

    pub fn writing<T>(f: impl FnOnce(Tx<'_>) -> Result<T>) -> Result<T> {
        announced::<R, _>(in_transaction(f))
    }

    pub fn count(columns: &[(&str, Value)]) -> Result<usize> {
        reading(|tx| tx.count::<R>(columns))
    }

    pub fn insert(row: &R) -> Result<()> {
        announced::<R, _>(in_transaction(|tx| tx.insert(row)))
    }

    pub fn insert_new(row: &R) -> Result<bool> {
        announced::<R, _>(in_transaction(|tx| tx.insert_new(row)))
    }

    pub fn insert_returning(row: &R) -> Result<R> {
        announced::<R, _>(in_transaction(|tx| tx.insert_returning(row)))
    }

    pub fn delete_matching(columns: &[(&str, Value)]) -> Result<usize> {
        announced::<R, _>(in_transaction(|tx| tx.delete_matching::<R>(columns)))
    }

    pub fn replace_matching(columns: &[(&str, Value)], rows: &[R]) -> Result<()> {
        announced::<R, _>(in_transaction(|tx| tx.replace_matching(columns, rows)))
    }

    pub fn overwrite(row: &R) -> Result<bool> {
        announced::<R, _>(in_transaction(|tx| tx.overwrite(row)))
    }

    pub fn upsert(row: &R) -> Result<()> {
        announced::<R, _>(in_transaction(|tx| tx.upsert(row)))
    }

    pub fn update<K: TableKey + ?Sized>(key: &K, changes: &R::Changes) -> Result<bool>
    where
        R: Changeable,
    {
        announced::<R, _>(in_transaction(|tx| tx.update::<R, K>(key, changes)))
    }

    pub fn update_returning<K: TableKey + ?Sized>(
        key: &K,
        changes: &R::Changes,
    ) -> Result<Option<R>>
    where
        R: Changeable,
    {
        announced::<R, _>(in_transaction(|tx| {
            tx.update_returning::<R, K>(key, changes)
        }))
    }

    pub fn update_matching(columns: &[(&str, Value)], changes: &R::Changes) -> Result<usize>
    where
        R: Changeable,
    {
        announced::<R, _>(in_transaction(|tx| {
            tx.update_matching::<R>(columns, changes)
        }))
    }

    pub fn delete<K: TableKey + ?Sized>(key: &K) -> Result<bool> {
        announced::<R, _>(in_transaction(|tx| tx.delete::<R, K>(key)))
    }

    pub fn take_matching(columns: &[(&str, Value)]) -> Result<Option<R>> {
        announced::<R, _>(in_transaction(|tx| tx.take_matching::<R>(columns)))
    }

    pub fn delete_below(column: &str, bound: Value) -> Result<usize> {
        Self::delete_below_matching(&[], column, bound)
    }

    pub fn delete_below_matching(
        columns: &[(&str, Value)],
        column: &str,
        bound: Value,
    ) -> Result<usize> {
        announced::<R, _>(in_transaction(|tx| {
            tx.delete_below_matching::<R>(columns, column, bound)
        }))
    }

    pub fn latest(columns: &[(&str, Value)], by: &str, limit: usize) -> Result<Vec<R>> {
        reading(|tx| tx.latest(columns, by, limit))
    }

    pub fn latest_per(group_by: &str, order_by: &str) -> Result<Vec<R>> {
        reading(|tx| tx.latest_per(group_by, order_by))
    }

    pub fn count_above(column: &str, bound: Value) -> Result<usize> {
        let sql = format!(
            "SELECT COUNT(*) FROM {} WHERE {} > ?1",
            R::TABLE,
            checked::<R>(column)?
        );
        Db::process().read(|conn| {
            let count: i64 = conn.query_row(&sql, [bound], |r| r.get(0))?;
            Ok(usize::try_from(count)?)
        })
    }
}

impl<R: TableRow + Clone + Sync> Table<R> {
    pub fn held() -> Result<std::sync::Arc<[R]>> {
        crate::held::rows(R::TABLE, Self::all)
    }
}

fn announced<R: TableRow, T>(written: Result<T>) -> Result<T> {
    if written.is_ok() {
        crate::replicate::announce(R::TABLE);
    }
    written
}

#[derive(Debug, Clone, Copy)]
pub struct Tx<'a>(pub(crate) &'a rusqlite::Connection);

pub fn in_transaction<T>(f: impl FnOnce(Tx<'_>) -> Result<T>) -> Result<T> {
    Db::process().tx(|tx| f(Tx(tx)))
}

pub fn writing_tables<T>(
    tables: &[&'static str],
    f: impl FnOnce(Tx<'_>) -> Result<T>,
) -> Result<T> {
    let written = in_transaction(f)?;
    for table in tables {
        crate::replicate::announce(table);
    }
    Ok(written)
}

pub fn reading<T>(f: impl FnOnce(Tx<'_>) -> Result<T>) -> Result<T> {
    Db::process().read(|conn| f(Tx(conn)))
}

pub async fn reading_async<T: Send + 'static>(
    f: impl FnOnce(Tx<'_>) -> Result<T> + Send + 'static,
) -> Result<T> {
    Db::process().read_async(|conn| f(Tx(conn))).await
}

pub async fn in_transaction_async<T: Send + 'static>(
    f: impl FnOnce(Tx<'_>) -> Result<T> + Send + 'static,
) -> Result<T> {
    let path = crate::db_path_override_snapshot();
    utils::task::blocking(
        || "db transaction".to_owned(),
        move || crate::pool::run_with_path_override(path, || in_transaction(f)),
    )
    .await?
}

impl<'a> Tx<'a> {
    #[must_use]
    pub const fn on(conn: &'a rusqlite::Connection) -> Self {
        Self(conn)
    }
}

impl Tx<'_> {
    pub fn all<R: TableRow>(&self) -> Result<Vec<R>> {
        self.matching(&[])
    }

    pub fn matching<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<Vec<R>> {
        let mut values = Vec::new();
        let sql = format!(
            "{}{}",
            select::<R>(),
            where_clause::<R>(columns, &mut values)?
        );
        let mut stmt = self.0.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |r| R::read(r))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn latest<R: TableRow>(
        &self,
        columns: &[(&str, Value)],
        by: &str,
        limit: usize,
    ) -> Result<Vec<R>> {
        let mut values = Vec::new();
        let sql = format!(
            "{}{} ORDER BY {} DESC LIMIT {limit}",
            select::<R>(),
            where_clause::<R>(columns, &mut values)?,
            checked::<R>(by)?
        );
        let mut stmt = self.0.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |r| R::read(r))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn latest_per<R: TableRow>(&self, group_by: &str, order_by: &str) -> Result<Vec<R>> {
        let (group, order) = (checked::<R>(group_by)?, checked::<R>(order_by)?);
        let sql = format!(
            "{} AS outer_row WHERE {order} = (SELECT MAX({order}) FROM {table} WHERE {group} = outer_row.{group}) ORDER BY {group}",
            select::<R>(),
            table = R::TABLE
        );
        let mut stmt = self.0.prepare(&sql)?;
        let rows = stmt.query_map([], |r| R::read(r))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn delete_below_matching<R: TableRow>(
        &self,
        columns: &[(&str, Value)],
        column: &str,
        bound: Value,
    ) -> Result<usize> {
        let mut values = Vec::new();
        let filter = where_clause::<R>(columns, &mut values)?;
        let joiner = if filter.is_empty() { " WHERE" } else { " AND" };
        values.push(bound);
        let sql = format!(
            "DELETE FROM {}{filter}{joiner} {} <= ?{}",
            R::TABLE,
            checked::<R>(column)?,
            values.len()
        );
        Ok(self.0.execute(&sql, params_from_iter(values))?)
    }

    pub fn get<R: TableRow, K: TableKey + ?Sized>(&self, key: &K) -> Result<Option<R>> {
        let sql = format!("{} WHERE {}", select::<R>(), keyed::<R>(1));
        Ok(self
            .0
            .query_row(&sql, params_from_iter(key_values::<R, K>(key)?), |r| {
                R::read(r)
            })
            .optional()?)
    }

    pub fn count<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<usize> {
        let mut values = Vec::new();
        let sql = format!(
            "SELECT COUNT(*) FROM {}{}",
            R::TABLE,
            where_clause::<R>(columns, &mut values)?
        );
        let count: i64 = self
            .0
            .query_row(&sql, params_from_iter(values), |r| r.get(0))?;
        Ok(usize::try_from(count)?)
    }

    pub fn insert<R: TableRow>(&self, row: &R) -> Result<()> {
        self.0
            .execute(&insert_row_sql::<R>(), params_from_iter(row.written()?))?;
        Ok(())
    }

    pub fn insert_new<R: TableRow>(&self, row: &R) -> Result<bool> {
        let sql = format!(
            "{} ON CONFLICT({}) DO NOTHING",
            insert_row_sql::<R>(),
            conflict::<R>()
        );
        Ok(self.0.execute(&sql, params_from_iter(row.written()?))? > 0)
    }

    pub fn insert_returning<R: TableRow>(&self, row: &R) -> Result<R> {
        let sql = format!(
            "{} RETURNING {}",
            insert_row_sql::<R>(),
            R::COLUMNS.join(", ")
        );
        Ok(self
            .0
            .query_row(&sql, params_from_iter(row.written()?), |r| R::read(r))?)
    }

    pub fn take_matching<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<Option<R>> {
        if columns.is_empty() {
            anyhow::bail!("take_matching on {} needs at least one column", R::TABLE);
        }
        let mut values = Vec::new();
        let sql = format!(
            "DELETE FROM {}{} RETURNING {}",
            R::TABLE,
            where_clause::<R>(columns, &mut values)?,
            R::COLUMNS.join(", ")
        );
        Ok(self
            .0
            .query_row(&sql, params_from_iter(values), |r| R::read(r))
            .optional()?)
    }

    pub fn delete_matching<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<usize> {
        let mut values = Vec::new();
        let sql = format!(
            "DELETE FROM {}{}",
            R::TABLE,
            where_clause::<R>(columns, &mut values)?
        );
        Ok(self.0.execute(&sql, params_from_iter(values))?)
    }

    pub fn overwrite<R: TableRow>(&self, row: &R) -> Result<bool> {
        let sets = R::WRITTEN
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c} = ?{}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "UPDATE {} SET {sets} WHERE {}",
            R::TABLE,
            keyed::<R>(R::WRITTEN.len() + 1)
        );
        let mut values = row.written()?;
        values.extend(row.key()?);
        Ok(self.0.execute(&sql, params_from_iter(values))? > 0)
    }

    pub fn replace_matching<R: TableRow>(
        &self,
        columns: &[(&str, Value)],
        rows: &[R],
    ) -> Result<()> {
        self.delete_matching::<R>(columns)?;
        let mut insert = self.0.prepare(&insert_row_sql::<R>())?;
        for row in rows {
            insert.execute(params_from_iter(row.written()?))?;
        }
        Ok(())
    }

    pub fn upsert<R: TableRow>(&self, row: &R) -> Result<()> {
        let sets = R::WRITTEN
            .iter()
            .filter(|c| !R::KEY.contains(c) && !R::CONFLICT.contains(c))
            .map(|c| format!("{c} = excluded.{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "{} ON CONFLICT({}) DO UPDATE SET {sets}",
            insert_row_sql::<R>(),
            conflict::<R>()
        );
        self.0.execute(&sql, params_from_iter(row.written()?))?;
        Ok(())
    }

    pub fn update<R: Changeable, K: TableKey + ?Sized>(
        &self,
        key: &K,
        changes: &R::Changes,
    ) -> Result<bool> {
        Ok(self.update_returning::<R, K>(key, changes)?.is_some())
    }

    pub fn update_returning<R: Changeable, K: TableKey + ?Sized>(
        &self,
        key: &K,
        changes: &R::Changes,
    ) -> Result<Option<R>> {
        let columns = R::changed(changes)?;
        if columns.is_empty() {
            return self.get::<R, K>(key);
        }
        let sets = columns
            .iter()
            .enumerate()
            .map(|(i, (c, _))| format!("{c} = ?{}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "UPDATE {} SET {sets} WHERE {} RETURNING {}",
            R::TABLE,
            keyed::<R>(columns.len() + 1),
            R::COLUMNS.join(", ")
        );
        let mut values: Vec<Value> = columns.into_iter().map(|(_, v)| v).collect();
        values.extend(key_values::<R, K>(key)?);
        Ok(self
            .0
            .query_row(&sql, params_from_iter(values), |r| R::read(r))
            .optional()?)
    }

    pub fn update_matching<R: Changeable>(
        &self,
        columns: &[(&str, Value)],
        changes: &R::Changes,
    ) -> Result<usize> {
        let assigned = R::changed(changes)?;
        if assigned.is_empty() {
            return self.count::<R>(columns);
        }
        let mut values: Vec<Value> = Vec::new();
        let sets = assigned
            .into_iter()
            .map(|(c, v)| {
                values.push(v);
                format!("{c} = ?{}", values.len())
            })
            .collect::<Vec<_>>()
            .join(", ");
        let filter = where_clause::<R>(columns, &mut values)?;
        let sql = format!("UPDATE {} SET {sets}{filter}", R::TABLE);
        Ok(self.0.execute(&sql, params_from_iter(values))?)
    }

    pub fn delete<R: TableRow, K: TableKey + ?Sized>(&self, key: &K) -> Result<bool> {
        let sql = format!("DELETE FROM {} WHERE {}", R::TABLE, keyed::<R>(1));
        Ok(self
            .0
            .execute(&sql, params_from_iter(key_values::<R, K>(key)?))?
            > 0)
    }

    pub fn below<R: TableRow>(&self, column: &str, bound: Value) -> Result<Vec<R>> {
        let sql = format!("{} WHERE {} <= ?1", select::<R>(), checked::<R>(column)?);
        let mut stmt = self.0.prepare(&sql)?;
        let rows = stmt.query_map([bound], |r| R::read(r))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn delete_below<R: TableRow>(&self, column: &str, bound: Value) -> Result<usize> {
        self.delete_below_matching::<R>(&[], column, bound)
    }

    pub fn secret_get(&self, name: &str) -> Result<Option<String>> {
        crate::settings::secret_get(self.0, name)
    }

    pub fn secret_set(&self, name: &str, secret: &str) -> Result<()> {
        crate::settings::secret_set(self.0, name, secret)
    }

    pub fn secret_delete(&self, name: &str) -> Result<()> {
        crate::settings::secret_delete(self.0, name).map(drop)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Listing {
    pub columns: Vec<(&'static str, ColumnMatch)>,
    pub search: Option<(&'static [&'static str], String)>,
    pub order: Option<SortColumn>,
    pub dir: SortDir,
    pub key: Option<String>,
    pub cursor: Option<String>,
    pub limit: usize,
}

impl Listing {
    pub fn of<R: Resource>(query: &Query<R>) -> Option<Self> {
        let columns = query.filter.columns()?;
        let needle = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let search = match needle {
            Some(needle) => Some((
                <R::Filter as Filterable<R::Item>>::SEARCH_COLUMNS?,
                needle.to_owned(),
            )),
            None => None,
        };
        let (key, dir) = query.sort.as_ref().map_or(
            (<R::SortKey as Sortable<R::Item>>::DEFAULT, SortDir::Asc),
            |sort| (Some(sort.key), sort.dir),
        );
        let order = match key {
            Some(key) => Some(key.column()?),
            None => None,
        };
        Some(Self {
            columns,
            search,
            order,
            dir,
            key: contract::paging::sort_key_name(key).ok()?,
            cursor: query.cursor.clone(),
            limit: usize::try_from(query.effective_limit()).unwrap_or(usize::MAX),
        })
    }
}

struct Clauses {
    sql: Vec<String>,
    values: Vec<Value>,
}

impl Clauses {
    fn bind(&mut self, value: Value) -> String {
        self.values.push(value);
        format!("?{}", self.values.len())
    }

    fn sql(&self) -> String {
        if self.sql.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", self.sql.join(" AND "))
        }
    }
}

fn sql_of(column: &ColumnValue) -> Value {
    match column {
        ColumnValue::Null => Value::Null,
        ColumnValue::Bool(b) => Value::Integer(i64::from(*b)),
        ColumnValue::Integer(i) => Value::Integer(*i),
        ColumnValue::Real(f) => Value::Real(*f),
        ColumnValue::Text(t) => Value::Text(t.clone()),
    }
}

fn column_of(value: Value) -> Result<ColumnValue> {
    Ok(match value {
        Value::Null => ColumnValue::Null,
        Value::Integer(i) => ColumnValue::Integer(i),
        Value::Real(f) => ColumnValue::Real(f),
        Value::Text(t) => ColumnValue::Text(t),
        Value::Blob(_) => anyhow::bail!("a blob column cannot order a list"),
    })
}

fn escaped(needle: &str) -> String {
    let mut out = String::with_capacity(needle.len() + 2);
    out.push('%');
    for c in needle.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn cursor_of(listing: &Listing, cursor: &str) -> Result<(Value, Value)> {
    let bad = || contract::OrcaError::invalid_field("cursor", "this cursor is not from this list");
    let cursor = ListCursor::decode(cursor, listing.key.as_deref(), listing.dir)?;
    let key = match listing.order {
        Some(_) => sort_field::<ColumnValue>(&cursor.after, 0).ok_or_else(bad)?,
        None => ColumnValue::Null,
    };
    let id = sort_field::<ColumnValue>(std::slice::from_ref(&cursor.id), 0).ok_or_else(bad)?;
    Ok((sql_of(&key), sql_of(&id)))
}

fn next_cursor(listing: &Listing, key: Value, id: Value) -> Result<String> {
    Ok(ListCursor {
        key: listing.key.clone(),
        dir: listing.dir,
        after: match listing.order {
            Some(_) => vec![sort_value(&column_of(key)?)?],
            None => Vec::new(),
        },
        id: sort_value(&column_of(id)?)?,
    }
    .encode())
}

fn after(clauses: &mut Clauses, order: &str, desc: bool, key: Value, id: Value) {
    let id = clauses.bind(id);
    let (past, ids) = if desc { ("<", "<") } else { (">", ">") };
    if order == "id" {
        clauses.sql.push(format!("id {ids} {id}"));
        return;
    }
    let tail = match (key, desc) {
        (Value::Null, false) => format!("({order} IS NOT NULL OR id {ids} {id})"),
        (Value::Null, true) => format!("({order} IS NULL AND id {ids} {id})"),
        (key, desc) => {
            let key = clauses.bind(key);
            let nulls = if desc {
                format!(" OR {order} IS NULL")
            } else {
                String::new()
            };
            format!("({order} {past} {key}{nulls} OR ({order} = {key} AND id {ids} {id}))")
        }
    };
    clauses.sql.push(tail);
}

impl<R: TableRow> Table<R> {
    pub fn page(listing: &Listing) -> Result<Page<R>> {
        let mut clauses = Clauses {
            sql: Vec::new(),
            values: Vec::new(),
        };
        for (column, wanted) in &listing.columns {
            let column = checked::<R>(column)?;
            let clause = match wanted {
                ColumnMatch::Equals(v) => format!("{column} = {}", clauses.bind(sql_of(v))),
                ColumnMatch::Present(true) => format!("{column} IS NOT NULL"),
                ColumnMatch::Present(false) => format!("{column} IS NULL"),
            };
            clauses.sql.push(clause);
        }
        if let Some((columns, needle)) = &listing.search {
            let like = clauses.bind(Value::Text(escaped(needle)));
            let any = columns
                .iter()
                .map(|c| Ok(format!("{} LIKE {like} ESCAPE '\\'", checked::<R>(c)?)))
                .collect::<Result<Vec<_>>>()?;
            clauses.sql.push(format!("({})", any.join(" OR ")));
        }
        let counted = format!("SELECT COUNT(*) FROM {}{}", R::TABLE, clauses.sql());
        let counted_values = clauses.values.clone();
        let order = match listing.order {
            Some(SortColumn { name, folded }) => {
                let name = checked::<R>(name)?;
                if folded {
                    format!("{name} COLLATE NOCASE")
                } else {
                    name.to_owned()
                }
            }
            None => "id".to_owned(),
        };
        let desc = listing.dir == SortDir::Desc;
        if let Some(cursor) = &listing.cursor {
            let (key, id) = cursor_of(listing, cursor)?;
            after(&mut clauses, &order, desc, key, id);
        }
        let way = if desc { "DESC" } else { "ASC" };
        let tie = if order == "id" {
            String::new()
        } else {
            format!(", id {way}")
        };
        let key_column = listing.order.map_or("id", |o| o.name);
        let sql = format!(
            "SELECT {}, {key_column} AS orca_page_key, id AS orca_page_id FROM {}{} ORDER BY {order} {way}{tie} LIMIT {}",
            R::COLUMNS.join(", "),
            R::TABLE,
            clauses.sql(),
            listing.limit.saturating_add(1)
        );
        let (rows, total) = Db::process().read(|conn| {
            let total: i64 =
                conn.query_row(&counted, params_from_iter(counted_values), |r| r.get(0))?;
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(clauses.values), |r| {
                Ok((
                    R::read(r)?,
                    r.get::<_, Value>("orca_page_key")?,
                    r.get::<_, Value>("orca_page_id")?,
                ))
            })?;
            Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
        })?;
        let more = rows.len() > listing.limit;
        let mut items = Vec::with_capacity(rows.len().min(listing.limit));
        let mut last = None;
        for (item, key, id) in rows.into_iter().take(listing.limit) {
            items.push(item);
            last = Some((key, id));
        }
        let next = match last.filter(|_| more) {
            Some((key, id)) => Some(next_cursor(listing, key, id)?),
            None => None,
        };
        Ok(Page::keyset(items, next, u64::try_from(total).ok()))
    }

    pub fn list<Q: Resource<Item = R>>(query: &Query<Q>) -> Result<Page<R>> {
        match Listing::of::<Q>(query) {
            Some(listing) => Self::page(&listing),
            None => contract::paging::paged::<Q>(Self::all()?, query),
        }
    }
}

fn checked<R: TableRow>(column: &str) -> Result<&'static str> {
    R::COLUMNS
        .iter()
        .copied()
        .find(|c| *c == column)
        .ok_or_else(|| anyhow::anyhow!("`{column}` is not a column of {}", R::TABLE))
}

fn where_clause<R: TableRow>(columns: &[(&str, Value)], bound: &mut Vec<Value>) -> Result<String> {
    let mut clause = Vec::with_capacity(columns.len());
    for (col, wanted) in columns {
        let col = checked::<R>(col)?;
        bound.push(wanted.clone());
        clause.push(format!("{col} IS ?{}", bound.len()));
    }
    Ok(if clause.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clause.join(" AND "))
    })
}

pub(crate) fn select_sql(table: &str, columns: &[&str]) -> String {
    format!("SELECT {} FROM {table}", columns.join(", "))
}

pub(crate) fn insert_sql(table: &str, written: &[&str]) -> String {
    format!(
        "INSERT INTO {table} ({}) VALUES ({})",
        written.join(", "),
        placeholders(written.len())
    )
}

pub(crate) fn upsert_sql(table: &str, key: &str, written: &[&str]) -> String {
    let sets = written
        .iter()
        .filter(|c| **c != key)
        .map(|c| format!("{c} = excluded.{c}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{} ON CONFLICT({key}) DO UPDATE SET {sets}",
        insert_sql(table, written)
    )
}

pub(crate) fn delete_sql(table: &str, key: &str) -> String {
    format!("DELETE FROM {table} WHERE {key} = ?1")
}

fn insert_row_sql<R: TableRow>() -> String {
    format!(
        "INSERT INTO {} ({}) VALUES ({})",
        R::TABLE,
        R::WRITTEN.join(", "),
        placeholders(R::WRITTEN.len())
    )
}

fn placeholders(n: usize) -> String {
    (1..=n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static READS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Row {
        id: String,
        rank: i64,
    }

    impl TableRow for Row {
        const TABLE: &'static str = "paging_rows";
        const KEY: &'static [&'static str] = &["id"];
        const COLUMNS: &'static [&'static str] = &["id", "rank"];
        const WRITTEN: &'static [&'static str] = &["id", "rank"];

        fn key(&self) -> rusqlite::Result<Vec<Value>> {
            Ok(vec![value(&self.id)?])
        }

        fn written(&self) -> rusqlite::Result<Vec<Value>> {
            Ok(vec![value(&self.id)?, value(&self.rank)?])
        }

        fn read(row: &SqlRow<'_>) -> rusqlite::Result<Self> {
            READS.fetch_add(1, Ordering::Relaxed);
            Ok(Self {
                id: row.get("id")?,
                rank: row.get("rank")?,
            })
        }
    }

    fn by_rank(cursor: Option<String>, limit: usize) -> Listing {
        Listing {
            order: Some(SortColumn {
                name: "rank",
                folded: false,
            }),
            dir: SortDir::Desc,
            cursor,
            limit,
            ..Listing::default()
        }
    }

    fn seed(ids: std::ops::Range<i64>) -> Result<()> {
        Db::process().write(|conn| {
            let tx = conn.unchecked_transaction()?;
            for i in ids {
                tx.execute(
                    "INSERT INTO paging_rows (id, rank) VALUES (?1, ?2)",
                    rusqlite::params![format!("{i:06}"), i % 100],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    #[test]
    fn a_table_write_is_announced_under_its_table() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), announced_in);
    }

    fn announced_in() {
        drop(crate::open_default().unwrap());
        Db::process()
            .write(|conn| {
                conn.execute_batch(
                    "CREATE TABLE paging_rows (id TEXT PRIMARY KEY, rank INTEGER NOT NULL);",
                )?;
                Ok(())
            })
            .unwrap();
        let mut rx = crate::replicate::subscribe();
        Table::<Row>::insert(&Row {
            id: "a".to_owned(),
            rank: 1,
        })
        .unwrap();
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|entity| entity == "paging_rows"));
        assert!(!crate::replicate::is_registered("paging_rows"));
    }

    #[test]
    fn counts_filtered_deletes_and_returning_writes_run_in_sql() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), generics_in);
    }

    fn generics_in() {
        drop(crate::open_default().unwrap());
        Db::process()
            .write(|conn| {
                conn.execute_batch(
                    "CREATE TABLE paging_rows (id TEXT PRIMARY KEY, rank INTEGER NOT NULL);",
                )?;
                Ok(())
            })
            .unwrap();
        seed(0..10).unwrap();
        let rank = |r: i64| [("rank", Value::Integer(r))];
        assert_eq!(Table::<Row>::count(&[]).unwrap(), 10);
        assert_eq!(Table::<Row>::count(&rank(3)).unwrap(), 1);
        let fresh = Row {
            id: "x".to_owned(),
            rank: 3,
        };
        assert_eq!(Table::<Row>::insert_returning(&fresh).unwrap(), fresh);
        assert!(!Table::<Row>::insert_new(&fresh).unwrap());
        assert_eq!(Table::<Row>::delete_matching(&rank(3)).unwrap(), 2);
        assert_eq!(Table::<Row>::count(&[]).unwrap(), 9);
    }

    #[orca::object(table = "score_rows", conflict(columns = ["name"]))]
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct ScoreRow {
        #[orca(key)]
        id: String,
        #[orca(unique)]
        name: String,
        score: i64,
    }

    #[orca::object(table = "pair_rows", key = ["kind", "token"])]
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct PairRow {
        kind: String,
        token: String,
        uses: i64,
    }

    fn score(id: &str, name: &str, score: i64) -> ScoreRow {
        ScoreRow {
            id: id.to_owned(),
            name: name.to_owned(),
            score,
        }
    }

    #[test]
    fn declared_conflicts_changes_and_composite_keys_drive_the_store() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), declared_in);
    }

    fn declared_in() {
        drop(crate::open_default().unwrap());
        Db::process()
            .write(|conn| {
                conn.execute_batch(
                    "CREATE TABLE score_rows (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, score INTEGER NOT NULL);
                     CREATE TABLE pair_rows (kind TEXT NOT NULL, token TEXT NOT NULL, uses INTEGER NOT NULL, PRIMARY KEY (kind, token));",
                )?;
                Ok(())
            })
            .unwrap();
        Table::<ScoreRow>::insert(&score("a", "ann", 1)).unwrap();
        Table::<ScoreRow>::upsert(&score("b", "ann", 5)).unwrap();
        assert_eq!(
            Table::<ScoreRow>::all().unwrap(),
            vec![score("a", "ann", 5)]
        );
        assert!(!Table::<ScoreRow>::insert_new(&score("c", "ann", 9)).unwrap());

        let raised = ScoreRowChanges {
            score: Some(7),
            ..ScoreRowChanges::default()
        };
        assert_eq!(
            Table::<ScoreRow>::update_returning(&"a", &raised).unwrap(),
            Some(score("a", "ann", 7))
        );
        assert_eq!(
            Table::<ScoreRow>::update_returning(&"z", &raised).unwrap(),
            None
        );
        Table::<ScoreRow>::insert(&score("d", "dee", 7)).unwrap();
        let zeroed = ScoreRowChanges {
            score: Some(0),
            ..ScoreRowChanges::default()
        };
        let sevens = [("score", Value::Integer(7))];
        assert_eq!(
            Table::<ScoreRow>::update_matching(&sevens, &zeroed).unwrap(),
            2
        );
        assert_eq!(Table::<ScoreRow>::count(&sevens).unwrap(), 0);

        let pair = PairRow {
            kind: "import".to_owned(),
            token: "t1".to_owned(),
            uses: 1,
        };
        assert!(Table::<PairRow>::insert_new(&pair).unwrap());
        assert!(!Table::<PairRow>::insert_new(&pair).unwrap());
        assert!(
            Table::<PairRow>::insert_new(&PairRow {
                kind: "search".to_owned(),
                ..pair.clone()
            })
            .unwrap()
        );
        assert_eq!(
            Table::<PairRow>::get(&("import", "t1")).unwrap(),
            Some(pair)
        );
        assert!(Table::<PairRow>::get(&"import").is_err());
        assert!(Table::<PairRow>::delete(&("import", "t1")).unwrap());
        assert_eq!(Table::<PairRow>::count(&[]).unwrap(), 1);
    }

    #[test]
    fn held_rows_follow_every_write_and_merge() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), held_in);
    }

    fn held_in() {
        drop(crate::open_default().unwrap());
        Db::process()
            .write(|conn| {
                conn.execute_batch(
                    "CREATE TABLE paging_rows (id TEXT PRIMARY KEY, rank INTEGER NOT NULL);",
                )?;
                Ok(())
            })
            .unwrap();
        assert!(Table::<Row>::held().unwrap().is_empty());
        let first = Row {
            id: "a".to_owned(),
            rank: 1,
        };
        Table::<Row>::insert(&first).unwrap();
        let held = Table::<Row>::held().unwrap();
        assert_eq!(&*held, std::slice::from_ref(&first));
        assert!(std::sync::Arc::ptr_eq(
            &held,
            &Table::<Row>::held().unwrap()
        ));
        seed(5..6).unwrap();
        crate::replicate::announce("*");
        assert_eq!(Table::<Row>::held().unwrap().len(), 2);
        Table::<Row>::delete(&"a").unwrap();
        assert_eq!(Table::<Row>::held().unwrap().len(), 1);
    }

    #[test]
    fn a_page_reads_only_its_rows_and_its_cursor_survives_inserts() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), paging_in);
    }

    fn paging_in() {
        drop(crate::open_default().unwrap());
        Db::process()
            .write(|conn| {
                conn.execute_batch(
                    "CREATE TABLE paging_rows (id TEXT PRIMARY KEY, rank INTEGER NOT NULL);
                     CREATE INDEX paging_rows_rank ON paging_rows(rank, id);",
                )?;
                Ok(())
            })
            .unwrap();
        seed(0..10_000).unwrap();

        READS.store(0, Ordering::Relaxed);
        let first = Table::<Row>::page(&by_rank(None, 50)).unwrap();
        assert!(READS.load(Ordering::Relaxed) <= 51);
        assert_eq!(first.items.len(), 50);
        assert_eq!(first.total, Some(10_000));
        assert!(first.items.iter().all(|r| r.rank == 99));

        seed(10_000..10_200).unwrap();
        let second = Table::<Row>::page(&by_rank(first.next_cursor.clone(), 50)).unwrap();
        let last = first.items.last().unwrap();
        assert!(
            second
                .items
                .iter()
                .all(|r| (r.rank, &r.id) < (last.rank, &last.id))
        );
        assert!(second.items.iter().all(|r| r.id.as_str() < "010000"));
        let flipped = Listing {
            dir: SortDir::Asc,
            ..by_rank(first.next_cursor.clone(), 50)
        };
        assert!(Table::<Row>::page(&flipped).is_err());
        assert!(Table::<Row>::page(&by_rank(Some("garbage".into()), 50)).is_err());

        let mut seen = 0;
        let mut cursor = None;
        loop {
            let page = Table::<Row>::page(&by_rank(cursor, 200)).unwrap();
            seen += page.items.len();
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(seen, 10_200);
    }

    #[test]
    fn a_page_filters_and_searches_in_sql() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), filtering_in);
    }

    fn filtering_in() {
        drop(crate::open_default().unwrap());
        Db::process()
            .write(|conn| {
                conn.execute_batch(
                    "CREATE TABLE paging_rows (id TEXT PRIMARY KEY, rank INTEGER NOT NULL);",
                )?;
                Ok(())
            })
            .unwrap();
        seed(0..1_000).unwrap();
        let page = Table::<Row>::page(&Listing {
            columns: vec![("rank", ColumnMatch::Equals(ColumnValue::Integer(7)))],
            search: Some((&["id"], "07".into())),
            limit: 200,
            ..Listing::default()
        })
        .unwrap();
        assert_eq!(page.total, Some(10));
        assert!(
            page.items
                .iter()
                .all(|r| r.rank == 7 && r.id.contains("07"))
        );
        assert!(page.next_cursor.is_none());
    }
}
