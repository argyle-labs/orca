use std::any::TypeId;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::{OnceLock, PoisonError, RwLock};

use anyhow::Result;
use contract::api::SortDir;
use contract::paging::{ListCursor, Page, sort_field, sort_value};
use contract::resource::{
    ColumnMatch, ColumnValue, Filterable, Query, Resource, SortColumn, Sortable,
};
use rusqlite::types::{ToSqlOutput, Value, ValueRef};
use rusqlite::{OptionalExtension, ToSql, params_from_iter};

use crate::pool::Db;

#[path = "relations.rs"]
pub mod relations;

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

    fn read_at(row: &SqlRow<'_>, offset: usize) -> rusqlite::Result<Self> {
        if offset == 0 {
            Self::read(row)
        } else {
            Err(rusqlite::Error::InvalidColumnIndex(offset))
        }
    }
}

pub trait ColumnName: Copy {
    fn name(self) -> &'static str;
}

pub trait Columns: TableRow {
    type Column: ColumnName;
}

#[derive(Debug, Clone)]
pub struct Where<R>(Vec<(&'static str, Value)>, PhantomData<R>);

impl<R: Columns> Where<R> {
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new(), PhantomData)
    }

    pub fn is<T: ToSql + ?Sized>(
        mut self,
        column: R::Column,
        wanted: &T,
    ) -> rusqlite::Result<Self> {
        self.0.push((column.name(), value(wanted)?));
        Ok(self)
    }
}

impl<R: Columns> Default for Where<R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R> std::ops::Deref for Where<R> {
    type Target = [(&'static str, Value)];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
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

fn numbered(columns: &[&str], first: usize, op: &str) -> Vec<String> {
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{c} {op} ?{}", first + i))
        .collect()
}

fn conditions(columns: &[&str], first: usize, op: &str) -> String {
    numbered(columns, first, op).join(" AND ")
}

fn assignments(columns: &[&str], first: usize) -> String {
    numbered(columns, first, "=").join(", ")
}

fn keyed<R: TableRow>(first: usize) -> String {
    conditions(R::KEY, first, "=")
}

fn where_of(columns: &[&str], first: usize) -> String {
    if columns.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions(columns, first, "IS"))
    }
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

#[orca::object(default, eq, verbatim)]
#[orca(transparent)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Statement {
    Matching,
    Latest,
    LatestPer,
    DeleteBelow,
    Get,
    Count,
    CountAbove,
    Insert,
    InsertNew,
    InsertReturning,
    TakeMatching,
    DeleteMatching,
    Overwrite,
    Upsert,
    UpdateReturning,
    UpdateMatching,
    Delete,
    Below,
    Join,
    With,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Matched {
    Equals,
    Present(bool),
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PageShape {
    columns: Vec<(&'static str, Matched)>,
    search: Option<&'static [&'static str]>,
    order: Option<(&'static str, bool)>,
    desc: bool,
    after: Option<bool>,
    counted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RowShape {
    Plain(Statement, Vec<&'static str>),
    Page(PageShape),
}

type Statements = RwLock<HashMap<(TypeId, RowShape), &'static str>>;

fn shaped<R: 'static>(shape: RowShape, build: impl FnOnce(&RowShape) -> String) -> &'static str {
    static STATEMENTS: OnceLock<Statements> = OnceLock::new();
    let statements = STATEMENTS.get_or_init(Statements::default);
    let key = (TypeId::of::<R>(), shape);
    if let Some(sql) = statements
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return sql;
    }
    let mut statements = statements.write().unwrap_or_else(PoisonError::into_inner);
    let sql: &&'static str = statements
        .entry(key)
        .or_insert_with_key(|(_, shape)| Box::leak(build(shape).into_boxed_str()));
    sql
}

pub(crate) fn cached<R: 'static>(
    statement: Statement,
    columns: Vec<&'static str>,
    build: impl FnOnce(&[&'static str]) -> String,
) -> &'static str {
    shaped::<R>(RowShape::Plain(statement, columns), |shape| match shape {
        RowShape::Plain(_, columns) => build(columns),
        RowShape::Page(_) => build(&[]),
    })
}

fn select<R: TableRow>() -> String {
    select_sql(R::TABLE, R::COLUMNS)
}

fn conflict<R: TableRow>() -> String {
    if R::CONFLICT.is_empty() {
        R::KEY.join(", ")
    } else {
        R::CONFLICT.join(", ")
    }
}

fn filtered<R: TableRow>(columns: &[(&str, Value)]) -> Result<(Vec<&'static str>, Vec<Value>)> {
    let mut names = Vec::with_capacity(columns.len());
    let mut values = Vec::with_capacity(columns.len());
    for (column, wanted) in columns {
        names.push(checked::<R>(column)?);
        values.push(wanted.clone());
    }
    Ok((names, values))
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
        writing_tables(&[R::TABLE], f)
    }

    pub fn count(columns: &[(&str, Value)]) -> Result<usize> {
        reading(|tx| tx.count::<R>(columns))
    }

    pub fn insert(row: &R) -> Result<()> {
        in_transaction(|tx| tx.insert(row))
    }

    pub fn insert_new(row: &R) -> Result<bool> {
        in_transaction(|tx| tx.insert_new(row))
    }

    pub fn insert_returning(row: &R) -> Result<R> {
        in_transaction(|tx| tx.insert_returning(row))
    }

    pub fn delete_matching(columns: &[(&str, Value)]) -> Result<usize> {
        in_transaction(|tx| tx.delete_matching::<R>(columns))
    }

    pub fn replace_matching(columns: &[(&str, Value)], rows: &[R]) -> Result<()> {
        in_transaction(|tx| tx.replace_matching(columns, rows))
    }

    pub fn overwrite(row: &R) -> Result<bool> {
        in_transaction(|tx| tx.overwrite(row))
    }

    pub fn upsert(row: &R) -> Result<()> {
        in_transaction(|tx| tx.upsert(row))
    }

    pub fn update<K: TableKey + ?Sized>(key: &K, changes: &R::Changes) -> Result<bool>
    where
        R: Changeable,
    {
        in_transaction(|tx| tx.update::<R, K>(key, changes))
    }

    pub fn update_returning<K: TableKey + ?Sized>(
        key: &K,
        changes: &R::Changes,
    ) -> Result<Option<R>>
    where
        R: Changeable,
    {
        in_transaction(|tx| tx.update_returning::<R, K>(key, changes))
    }

    pub fn update_matching(columns: &[(&str, Value)], changes: &R::Changes) -> Result<usize>
    where
        R: Changeable,
    {
        in_transaction(|tx| tx.update_matching::<R>(columns, changes))
    }

    pub fn delete<K: TableKey + ?Sized>(key: &K) -> Result<bool> {
        in_transaction(|tx| tx.delete::<R, K>(key))
    }

    pub fn take_matching(columns: &[(&str, Value)]) -> Result<Option<R>> {
        in_transaction(|tx| tx.take_matching::<R>(columns))
    }

    pub fn delete_below(column: &str, bound: Value) -> Result<usize> {
        Self::delete_below_matching(&[], column, bound)
    }

    pub fn delete_below_matching(
        columns: &[(&str, Value)],
        column: &str,
        bound: Value,
    ) -> Result<usize> {
        in_transaction(|tx| tx.delete_below_matching::<R>(columns, column, bound))
    }

    pub fn latest(columns: &[(&str, Value)], by: &str, limit: usize) -> Result<Vec<R>> {
        reading(|tx| tx.latest(columns, by, limit))
    }

    pub fn latest_per(group_by: &str, order_by: &str) -> Result<Vec<R>> {
        reading(|tx| tx.latest_per(group_by, order_by))
    }

    pub fn count_above(column: &str, bound: Value) -> Result<usize> {
        reading(|tx| tx.count_above::<R>(column, bound))
    }
}

impl<R: TableRow + Clone + Sync> Table<R> {
    pub fn held() -> Result<std::sync::Arc<[R]>> {
        crate::held::rows(R::TABLE, Self::all)
    }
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
    in_transaction(|tx| {
        let written = f(tx)?;
        deleted_from(tables);
        Ok(written)
    })
}

fn deleted_from(tables: &[&'static str]) {
    relations::delete_order(tables)
        .into_iter()
        .for_each(crate::changes::written);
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

fn matching_sql<R: TableRow>(columns: Vec<&'static str>) -> &'static str {
    cached::<R>(Statement::Matching, columns, |c| {
        format!("{}{}", select::<R>(), where_of(c, 1))
    })
}

fn returning<R: TableRow>() -> String {
    format!(" RETURNING {}", R::COLUMNS.join(", "))
}

impl<'a> Tx<'a> {
    pub(crate) fn rows<R: TableRow>(self, sql: &str, values: Vec<Value>) -> Result<Vec<R>> {
        let mut stmt = self.0.prepare_cached(sql)?;
        let rows = stmt.query_map(params_from_iter(values), |r| R::read(r))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(crate) const fn conn(self) -> &'a rusqlite::Connection {
        self.0
    }

    fn row<R: TableRow>(self, sql: &str, values: Vec<Value>) -> Result<Option<R>> {
        Ok(self
            .0
            .prepare_cached(sql)?
            .query_row(params_from_iter(values), |r| R::read(r))
            .optional()?)
    }

    fn run(self, sql: &str, values: Vec<Value>) -> Result<usize> {
        Ok(self
            .0
            .prepare_cached(sql)?
            .execute(params_from_iter(values))?)
    }

    fn counted(self, sql: &str, values: Vec<Value>) -> Result<usize> {
        let count: i64 = self
            .0
            .prepare_cached(sql)?
            .query_row(params_from_iter(values), |r| r.get(0))?;
        Ok(usize::try_from(count)?)
    }

    pub fn all<R: TableRow>(&self) -> Result<Vec<R>> {
        self.matching(&[])
    }

    pub fn matching<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<Vec<R>> {
        let (names, values) = filtered::<R>(columns)?;
        self.rows(matching_sql::<R>(names), values)
    }

    pub fn latest<R: TableRow>(
        &self,
        columns: &[(&str, Value)],
        by: &str,
        limit: usize,
    ) -> Result<Vec<R>> {
        let (mut names, mut values) = filtered::<R>(columns)?;
        let by = checked::<R>(by)?;
        names.push(by);
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
        let sql = cached::<R>(Statement::Latest, names, |c| {
            format!(
                "{}{} ORDER BY {by} DESC LIMIT ?{}",
                select::<R>(),
                where_of(c.strip_suffix(&[by]).unwrap_or(c), 1),
                c.len()
            )
        });
        self.rows(sql, values)
    }

    pub fn latest_per<R: TableRow>(&self, group_by: &str, order_by: &str) -> Result<Vec<R>> {
        let (group, order) = (checked::<R>(group_by)?, checked::<R>(order_by)?);
        let sql = cached::<R>(Statement::LatestPer, vec![group, order], |_| {
            format!(
                "{} AS outer_row WHERE {order} = (SELECT MAX({order}) FROM {table} WHERE {group} = outer_row.{group}) ORDER BY {group}",
                select::<R>(),
                table = R::TABLE
            )
        });
        self.rows(sql, Vec::new())
    }

    pub fn delete_below_matching<R: TableRow>(
        &self,
        columns: &[(&str, Value)],
        column: &str,
        bound: Value,
    ) -> Result<usize> {
        let (mut names, mut values) = filtered::<R>(columns)?;
        let column = checked::<R>(column)?;
        names.push(column);
        values.push(bound);
        let sql = cached::<R>(Statement::DeleteBelow, names, |c| {
            let filter = c.strip_suffix(&[column]).unwrap_or(c);
            let joiner = if filter.is_empty() { " WHERE" } else { " AND" };
            format!(
                "DELETE FROM {}{}{joiner} {column} <= ?{}",
                R::TABLE,
                where_of(filter, 1),
                c.len()
            )
        });
        let deleted = self.run(sql, values)?;
        deleted_from(&[R::TABLE]);
        Ok(deleted)
    }

    pub fn get<R: TableRow, K: TableKey + ?Sized>(&self, key: &K) -> Result<Option<R>> {
        let sql = cached::<R>(Statement::Get, Vec::new(), |_| {
            format!("{} WHERE {}", select::<R>(), keyed::<R>(1))
        });
        self.row(sql, key_values::<R, K>(key)?)
    }

    pub fn count<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<usize> {
        let (names, values) = filtered::<R>(columns)?;
        let sql = cached::<R>(Statement::Count, names, |c| {
            format!("SELECT COUNT(*) FROM {}{}", R::TABLE, where_of(c, 1))
        });
        self.counted(sql, values)
    }

    pub fn count_above<R: TableRow>(&self, column: &str, bound: Value) -> Result<usize> {
        let column = checked::<R>(column)?;
        let sql = cached::<R>(Statement::CountAbove, vec![column], |_| {
            format!("SELECT COUNT(*) FROM {} WHERE {column} > ?1", R::TABLE)
        });
        self.counted(sql, vec![bound])
    }

    pub fn insert<R: TableRow>(&self, row: &R) -> Result<()> {
        let sql = cached::<R>(Statement::Insert, Vec::new(), |_| insert_row_sql::<R>());
        self.run(sql, row.written()?)?;
        crate::changes::written(R::TABLE);
        Ok(())
    }

    pub fn insert_new<R: TableRow>(&self, row: &R) -> Result<bool> {
        let sql = cached::<R>(Statement::InsertNew, Vec::new(), |_| {
            format!(
                "{} ON CONFLICT({}) DO NOTHING",
                insert_row_sql::<R>(),
                conflict::<R>()
            )
        });
        let inserted = self.run(sql, row.written()?)? > 0;
        crate::changes::written(R::TABLE);
        Ok(inserted)
    }

    pub fn insert_returning<R: TableRow>(&self, row: &R) -> Result<R> {
        let sql = cached::<R>(Statement::InsertReturning, Vec::new(), |_| {
            format!("{}{}", insert_row_sql::<R>(), returning::<R>())
        });
        let inserted = self.row(sql, row.written()?)?;
        crate::changes::written(R::TABLE);
        inserted.ok_or_else(|| anyhow::anyhow!("insert into {} returned no row", R::TABLE))
    }

    pub fn take_matching<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<Option<R>> {
        if columns.is_empty() {
            anyhow::bail!("take_matching on {} needs at least one column", R::TABLE);
        }
        let (names, values) = filtered::<R>(columns)?;
        let sql = cached::<R>(Statement::TakeMatching, names, |c| {
            format!(
                "DELETE FROM {}{}{}",
                R::TABLE,
                where_of(c, 1),
                returning::<R>()
            )
        });
        let taken = self.row(sql, values)?;
        deleted_from(&[R::TABLE]);
        Ok(taken)
    }

    pub fn delete_matching<R: TableRow>(&self, columns: &[(&str, Value)]) -> Result<usize> {
        let (names, values) = filtered::<R>(columns)?;
        let sql = cached::<R>(Statement::DeleteMatching, names, |c| {
            format!("DELETE FROM {}{}", R::TABLE, where_of(c, 1))
        });
        let deleted = self.run(sql, values)?;
        deleted_from(&[R::TABLE]);
        Ok(deleted)
    }

    pub fn overwrite<R: TableRow>(&self, row: &R) -> Result<bool> {
        let sql = cached::<R>(Statement::Overwrite, Vec::new(), |_| {
            format!(
                "UPDATE {} SET {} WHERE {}",
                R::TABLE,
                assignments(R::WRITTEN, 1),
                keyed::<R>(R::WRITTEN.len() + 1)
            )
        });
        let mut values = row.written()?;
        values.extend(row.key()?);
        let overwritten = self.run(sql, values)? > 0;
        crate::changes::written(R::TABLE);
        Ok(overwritten)
    }

    pub fn replace_matching<R: TableRow>(
        &self,
        columns: &[(&str, Value)],
        rows: &[R],
    ) -> Result<()> {
        self.delete_matching::<R>(columns)?;
        let sql = cached::<R>(Statement::Insert, Vec::new(), |_| insert_row_sql::<R>());
        let mut insert = self.0.prepare_cached(sql)?;
        for row in rows {
            insert.execute(params_from_iter(row.written()?))?;
        }
        Ok(())
    }

    pub fn upsert<R: TableRow>(&self, row: &R) -> Result<()> {
        let sql = cached::<R>(Statement::Upsert, Vec::new(), |_| {
            let sets = R::WRITTEN
                .iter()
                .filter(|c| !R::KEY.contains(c) && !R::CONFLICT.contains(c))
                .map(|c| format!("{c} = excluded.{c}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{} ON CONFLICT({}) DO UPDATE SET {sets}",
                insert_row_sql::<R>(),
                conflict::<R>()
            )
        });
        self.run(sql, row.written()?)?;
        crate::changes::written(R::TABLE);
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
        let assigned = R::changed(changes)?;
        if assigned.is_empty() {
            return self.get::<R, K>(key);
        }
        let (names, mut values): (Vec<_>, Vec<_>) = assigned.into_iter().unzip();
        values.extend(key_values::<R, K>(key)?);
        let sql = cached::<R>(Statement::UpdateReturning, names, |c| {
            format!(
                "UPDATE {} SET {} WHERE {}{}",
                R::TABLE,
                assignments(c, 1),
                keyed::<R>(c.len() + 1),
                returning::<R>()
            )
        });
        let updated = self.row(sql, values)?;
        crate::changes::written(R::TABLE);
        Ok(updated)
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
        let (mut names, mut values): (Vec<_>, Vec<_>) = assigned.into_iter().unzip();
        let sets = names.len();
        let (filter, filter_values) = filtered::<R>(columns)?;
        names.push("");
        names.extend(filter);
        values.extend(filter_values);
        let sql = cached::<R>(Statement::UpdateMatching, names, |c| {
            let (assigned, filter) = c.split_at_checked(sets).unwrap_or((c, &[]));
            format!(
                "UPDATE {} SET {}{}",
                R::TABLE,
                assignments(assigned, 1),
                where_of(filter.get(1..).unwrap_or_default(), sets + 1)
            )
        });
        let updated = self.run(sql, values)?;
        crate::changes::written(R::TABLE);
        Ok(updated)
    }

    pub fn delete<R: TableRow, K: TableKey + ?Sized>(&self, key: &K) -> Result<bool> {
        let sql = cached::<R>(Statement::Delete, Vec::new(), |_| {
            format!("DELETE FROM {} WHERE {}", R::TABLE, keyed::<R>(1))
        });
        let deleted = self.run(sql, key_values::<R, K>(key)?)? > 0;
        deleted_from(&[R::TABLE]);
        Ok(deleted)
    }

    pub fn below<R: TableRow>(&self, column: &str, bound: Value) -> Result<Vec<R>> {
        let column = checked::<R>(column)?;
        let sql = cached::<R>(Statement::Below, vec![column], |_| {
            format!("{} WHERE {column} <= ?1", select::<R>())
        });
        self.rows(sql, vec![bound])
    }

    pub fn delete_below<R: TableRow>(&self, column: &str, bound: Value) -> Result<usize> {
        self.delete_below_matching::<R>(&[], column, bound)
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

#[derive(Default)]
struct BindCount(usize);

impl BindCount {
    fn next(&mut self) -> String {
        self.0 += 1;
        format!("?{}", self.0)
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

fn after(binds: &mut BindCount, order: &str, tie: &str, shape: &PageShape) -> Option<String> {
    let null_key = shape.after?;
    let id = binds.next();
    let (past, ids) = if shape.desc { ("<", "<") } else { (">", ">") };
    if order == tie {
        return Some(format!("{tie} {ids} {id}"));
    }
    Some(match (null_key, shape.desc) {
        (true, false) => format!("({order} IS NOT NULL OR {tie} {ids} {id})"),
        (true, true) => format!("({order} IS NULL AND {tie} {ids} {id})"),
        (false, desc) => {
            let key = binds.next();
            let nulls = if desc {
                format!(" OR {order} IS NULL")
            } else {
                String::new()
            };
            format!("({order} {past} {key}{nulls} OR ({order} = {key} AND {tie} {ids} {id}))")
        }
    })
}

fn tie<R: TableRow>() -> Result<&'static str> {
    match R::KEY {
        [key] => Ok(key),
        _ => anyhow::bail!("{} pages by a single-column key", R::TABLE),
    }
}

fn page_sql<R: TableRow>(shape: &PageShape, tie: &str) -> String {
    let mut binds = BindCount::default();
    let mut clauses: Vec<String> = shape
        .columns
        .iter()
        .map(|(column, matched)| match matched {
            Matched::Equals => format!("{column} = {}", binds.next()),
            Matched::Present(true) => format!("{column} IS NOT NULL"),
            Matched::Present(false) => format!("{column} IS NULL"),
            Matched::Prefix => format!("{column} GLOB {}", binds.next()),
        })
        .collect();
    if let Some(columns) = shape.search {
        let like = binds.next();
        let any: Vec<String> = columns
            .iter()
            .map(|c| format!("{c} LIKE {like} ESCAPE '\\'"))
            .collect();
        clauses.push(format!("({})", any.join(" OR ")));
    }
    let order = match shape.order {
        Some((name, true)) => format!("{name} COLLATE NOCASE"),
        Some((name, false)) => name.to_owned(),
        None => tie.to_owned(),
    };
    clauses.extend(after(&mut binds, &order, tie, shape));
    let filter = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    if shape.counted {
        return format!("SELECT COUNT(*) FROM {}{filter}", R::TABLE);
    }
    let way = if shape.desc { "DESC" } else { "ASC" };
    let tail = if order == tie {
        String::new()
    } else {
        format!(", {tie} {way}")
    };
    let key_column = shape.order.map_or(tie, |(name, _)| name);
    format!(
        "SELECT {}, {key_column} AS orca_page_key, {tie} AS orca_page_id FROM {}{filter} ORDER BY {order} {way}{tail} LIMIT {}",
        R::COLUMNS.join(", "),
        R::TABLE,
        binds.next()
    )
}

struct PagePlan {
    counted: &'static str,
    counted_values: Vec<Value>,
    select: &'static str,
    values: Vec<Value>,
}

pub(crate) fn glob_prefix(prefix: &str) -> String {
    let mut out = String::with_capacity(prefix.len() + 1);
    for c in prefix.chars() {
        match c {
            '*' | '?' | '[' => {
                out.push('[');
                out.push(c);
                out.push(']');
            }
            c => out.push(c),
        }
    }
    out.push('*');
    out
}

fn page_plan<R: TableRow>(
    listing: &Listing,
    prefixes: &[(&'static str, String)],
) -> Result<PagePlan> {
    let tie = tie::<R>()?;
    let mut values = Vec::new();
    let mut columns = Vec::with_capacity(listing.columns.len());
    for (column, wanted) in &listing.columns {
        let column = checked::<R>(column)?;
        columns.push(match wanted {
            ColumnMatch::Equals(v) => {
                values.push(sql_of(v));
                (column, Matched::Equals)
            }
            ColumnMatch::Present(present) => (column, Matched::Present(*present)),
        });
    }
    for (column, prefix) in prefixes {
        columns.push((checked::<R>(column)?, Matched::Prefix));
        values.push(Value::Text(glob_prefix(prefix)));
    }
    let search = match &listing.search {
        Some((search, needle)) => {
            for column in *search {
                checked::<R>(column)?;
            }
            values.push(Value::Text(escaped(needle)));
            Some(*search)
        }
        None => None,
    };
    let order = match listing.order {
        Some(SortColumn { name, folded }) => Some((checked::<R>(name)?, folded)),
        None => None,
    };
    let counted_values = values.clone();
    let after = match &listing.cursor {
        Some(cursor) => {
            let (key, id) = cursor_of(listing, cursor)?;
            values.push(id);
            let null_key = key == Value::Null;
            let by_tie = order.is_none_or(|(name, folded)| name == tie && !folded);
            if !null_key && !by_tie {
                values.push(key);
            }
            Some(null_key)
        }
        None => None,
    };
    values.push(Value::Integer(
        i64::try_from(listing.limit.saturating_add(1)).unwrap_or(i64::MAX),
    ));
    let shape = PageShape {
        columns,
        search,
        order,
        desc: listing.dir == SortDir::Desc,
        after,
        counted: false,
    };
    let counted = PageShape {
        after: None,
        counted: true,
        ..shape.clone()
    };
    Ok(PagePlan {
        counted: shaped::<R>(RowShape::Page(counted), |built| match built {
            RowShape::Page(counted) => page_sql::<R>(counted, tie),
            RowShape::Plain(..) => String::new(),
        }),
        counted_values,
        select: shaped::<R>(RowShape::Page(shape.clone()), |_| {
            page_sql::<R>(&shape, tie)
        }),
        values,
    })
}

impl<R: TableRow> Table<R> {
    pub fn page(listing: &Listing) -> Result<Page<R>> {
        reading(|tx| tx.page(listing, &[]))
    }

    pub fn list<Q: Resource<Item = R>>(query: &Query<Q>) -> Result<Page<R>> {
        match Listing::of::<Q>(query) {
            Some(listing) => Self::page(&listing),
            None => contract::paging::paged::<Q>(Self::all()?, query),
        }
    }
}

impl Tx<'_> {
    pub(crate) fn page<R: TableRow>(
        self,
        listing: &Listing,
        prefixes: &[(&'static str, String)],
    ) -> Result<Page<R>> {
        let plan = page_plan::<R>(listing, prefixes)?;
        let total = self.counted(plan.counted, plan.counted_values)?;
        let mut stmt = self.0.prepare_cached(plan.select)?;
        let rows = stmt
            .query_map(params_from_iter(plan.values), |r| {
                Ok((
                    R::read(r)?,
                    r.get::<_, Value>("orca_page_key")?,
                    r.get::<_, Value>("orca_page_id")?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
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
}

pub fn assert_uses_index(sql: &str) -> Result<()> {
    reading(|tx| {
        let mut stmt = tx.0.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let unbound = vec![Value::Null; stmt.parameter_count()];
        let steps = stmt
            .query_map(params_from_iter(unbound), |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        anyhow::ensure!(
            !steps.iter().any(|step| full_scan(step)),
            "`{sql}` scans without an index: {}",
            steps.join("; ")
        );
        Ok(())
    })
}

fn full_scan(step: &str) -> bool {
    let unindexed =
        step.starts_with("SCAN ") && !step.contains(" USING ") && !step.contains("VIRTUAL TABLE");
    unindexed || step.starts_with("USE TEMP B-TREE")
}

fn checked<R: TableRow>(column: &str) -> Result<&'static str> {
    R::COLUMNS
        .iter()
        .copied()
        .find(|c| *c == column)
        .ok_or_else(|| anyhow::anyhow!("`{column}` is not a column of {}", R::TABLE))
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

fn insert_row_sql<R: TableRow>() -> String {
    insert_sql(R::TABLE, R::WRITTEN)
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
        let mut rx = crate::changes::subscribe();
        Table::<Row>::insert(&Row {
            id: "a".to_owned(),
            rank: 1,
        })
        .unwrap();
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|entity| entity == "paging_rows"));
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
        crate::changes::announce("*");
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

    #[orca::object(table = "shelf_rows")]
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct ShelfRow {
        #[orca(key)]
        id: String,
        #[orca(filter)]
        room: String,
        #[orca(sort)]
        rank: i64,
    }

    #[orca::object(table = "book_rows")]
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct BookRow {
        #[orca(key)]
        id: String,
        #[orca(references = ShelfRow, cascade)]
        shelf: String,
        title: String,
    }

    fn declared(schemas: &[crate::schema::TableSchema]) {
        let declarations: Vec<_> = schemas
            .iter()
            .map(crate::schema::TableDeclaration::from)
            .collect();
        let plan = crate::schema::plan(&declarations, &crate::schema::Lock::default()).unwrap();
        Db::process()
            .write(|conn| Ok(conn.execute_batch(&plan.up)?))
            .unwrap();
    }

    fn shelf(id: &str, room: &str, rank: i64) -> ShelfRow {
        ShelfRow {
            id: id.to_owned(),
            room: room.to_owned(),
            rank,
        }
    }

    fn book(id: &str, shelf: &str) -> BookRow {
        BookRow {
            id: id.to_owned(),
            shelf: shelf.to_owned(),
            title: format!("title {id}"),
        }
    }

    #[test]
    fn declared_filters_sorts_and_references_are_indexed_and_typed() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), indexed_in);
    }

    fn indexed_in() {
        use crate::schema::DeclaredTable;

        drop(crate::open_default().unwrap());
        declared(&[ShelfRow::SCHEMA, BookRow::SCHEMA]);
        for i in 0..50 {
            Table::<ShelfRow>::insert(&shelf(
                &format!("s{i:02}"),
                if i % 2 == 0 { "den" } else { "hall" },
                i % 7,
            ))
            .unwrap();
        }
        let den = Where::<ShelfRow>::new()
            .is(ShelfRowColumn::Room, "den")
            .unwrap();
        assert_eq!(Table::<ShelfRow>::count(&den).unwrap(), 25);
        let (names, _) = filtered::<ShelfRow>(&den).unwrap();
        assert_uses_index(matching_sql::<ShelfRow>(names)).unwrap();
        assert_uses_index(relations::children_sql::<ShelfRow, BookRow>()).unwrap();

        let by_rank = |cursor| Listing {
            order: Some(SortColumn {
                name: "rank",
                folded: false,
            }),
            dir: SortDir::Desc,
            cursor,
            limit: 10,
            ..Listing::default()
        };
        let first = page_plan::<ShelfRow>(&by_rank(None), &[]).unwrap();
        assert_uses_index(first.select).unwrap();
        let page = Table::<ShelfRow>::page(&by_rank(None)).unwrap();
        let next = page_plan::<ShelfRow>(&by_rank(page.next_cursor), &[]).unwrap();
        assert_uses_index(next.select).unwrap();
        assert!(std::ptr::eq(
            first.select,
            page_plan::<ShelfRow>(&by_rank(None), &[]).unwrap().select
        ));
        assert!(assert_uses_index("SELECT * FROM shelf_rows WHERE rank + 0 = 3").is_err());
    }

    #[test]
    fn relations_join_eager_load_and_cascade_in_sql() {
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), related_in);
    }

    fn related_in() {
        use crate::schema::DeclaredTable;

        drop(crate::open_default().unwrap());
        declared(&[ShelfRow::SCHEMA, BookRow::SCHEMA]);
        Table::<ShelfRow>::insert(&shelf("a", "den", 1)).unwrap();
        Table::<ShelfRow>::insert(&shelf("b", "hall", 2)).unwrap();
        Table::<ShelfRow>::insert(&shelf("c", "hall", 3)).unwrap();
        for (id, on) in [("1", "a"), ("2", "a"), ("3", "b")] {
            Table::<BookRow>::insert(&book(id, on)).unwrap();
        }

        assert_eq!(
            Table::<ShelfRow>::children::<BookRow, _>(&"a").unwrap(),
            vec![book("1", "a"), book("2", "a")]
        );
        let loaded = Table::<ShelfRow>::with::<BookRow>(Table::<ShelfRow>::all().unwrap()).unwrap();
        let counts: Vec<(&str, usize)> = loaded
            .iter()
            .map(|(s, books)| (s.id.as_str(), books.len()))
            .collect();
        assert_eq!(counts, vec![("a", 2), ("b", 1), ("c", 0)]);

        let on = (ShelfRowColumn::Id, BookRowColumn::Shelf);
        let joined = Table::<ShelfRow>::join::<BookRow>(on).unwrap();
        assert_eq!(joined.len(), 3);
        assert!(joined.iter().all(|(s, b)| s.id == b.shelf));
        let hall = Where::<ShelfRow>::new()
            .is(ShelfRowColumn::Room, "hall")
            .unwrap();
        let halls = Table::<ShelfRow>::join_matching::<BookRow>(on, &hall).unwrap();
        assert_eq!(halls, vec![(shelf("b", "hall", 2), book("3", "b"))]);
        assert_uses_index(relations::join_sql::<ShelfRow, BookRow>(on, vec!["room"])).unwrap();

        assert_eq!(
            relations::delete_order(&["shelf_rows"]),
            vec!["book_rows", "shelf_rows"]
        );
        let mut rx = crate::changes::subscribe();
        assert!(Table::<ShelfRow>::delete(&"a").unwrap());
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|entity| entity == "book_rows"));
        assert_eq!(Table::<BookRow>::count(&[]).unwrap(), 1);
    }
}
