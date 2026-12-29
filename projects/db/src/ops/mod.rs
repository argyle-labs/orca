mod entity;
mod error;
mod row;
mod value;

pub use entity::{Column, Cond, Entity, Order, Select, load_belongs_to, load_has_many};
pub use error::DbError;
pub use row::{FromRow, SqlRow};
pub use value::{FromValue, ToValue, Value};

use crate::pool::{self, DbTarget};
use rusqlite::{CachedStatement, Connection, Transaction, TransactionBehavior};
use std::time::Duration;
use value::OwnedValue;

const BUSY_BACKOFF: [Duration; 3] = [
    Duration::from_millis(5),
    Duration::from_millis(25),
    Duration::from_millis(100),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sql(&'static str);

impl Sql {
    #[doc(hidden)]
    #[must_use]
    pub const fn from_static(text: &'static str) -> Self {
        Self(text)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

#[macro_export]
macro_rules! sql {
    ($($text:literal)+) => {
        $crate::Sql::from_static(::core::concat!($($text),+))
    };
}

#[macro_export]
macro_rules! params {
    ($($param:expr),* $(,)?) => {
        [$($crate::ToValue::value(&$param)),*]
    };
}

mod raw {
    use super::{DbError, FromRow, Value};

    pub trait RawExec {
        fn query_text<T: FromRow>(
            &self,
            sql: &str,
            params: &[Value<'_>],
        ) -> Result<Vec<T>, DbError>;

        fn query_opt_text<T: FromRow>(
            &self,
            sql: &str,
            params: &[Value<'_>],
        ) -> Result<Option<T>, DbError>;

        fn write_text(&self, sql: &str, params: &[Value<'_>]) -> Result<u64, DbError>;

        fn explain_text(&self, sql: &str, params: &[Value<'_>]) -> Result<String, DbError> {
            let rows: Vec<(i64, i64, i64, String)> =
                self.query_text(&format!("EXPLAIN QUERY PLAN {sql}"), params)?;
            Ok(rows.into_iter().map(|r| r.3).collect::<Vec<_>>().join("; "))
        }
    }
}

use raw::RawExec;

pub trait Exec: RawExec {
    fn query<T: FromRow>(&self, sql: Sql, params: &[Value<'_>]) -> Result<Vec<T>, DbError> {
        self.query_text(sql.as_str(), params)
    }

    fn query_one<T: FromRow>(&self, sql: Sql, params: &[Value<'_>]) -> Result<T, DbError> {
        self.query_opt(sql, params)?.ok_or(DbError::NotFound)
    }

    fn query_opt<T: FromRow>(&self, sql: Sql, params: &[Value<'_>]) -> Result<Option<T>, DbError> {
        self.query_opt_text(sql.as_str(), params)
    }

    fn write(&self, sql: Sql, params: &[Value<'_>]) -> Result<u64, DbError> {
        self.write_text(sql.as_str(), params)
    }

    fn explain(&self, sql: Sql, params: &[Value<'_>]) -> Result<String, DbError> {
        self.explain_text(sql.as_str(), params)
    }
}

impl<E: RawExec> Exec for E {}

thread_local! {
    static STATEMENTS_ON_THIS_THREAD: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[must_use]
pub fn statements_on_this_thread() -> u64 {
    STATEMENTS_ON_THIS_THREAD.with(std::cell::Cell::get)
}

fn prepare<'c>(conn: &'c Connection, sql: &str) -> Result<CachedStatement<'c>, DbError> {
    STATEMENTS_ON_THIS_THREAD.with(|n| n.set(n.get() + 1));
    conn.prepare_cached(sql).map_err(DbError::of)
}

fn rows<T: FromRow>(
    conn: &Connection,
    sql: &str,
    params: &[Value<'_>],
    mut keep: impl FnMut(T) -> bool,
) -> Result<(), DbError> {
    let mut stmt = prepare(conn, sql)?;
    let mut rows = stmt
        .query(rusqlite::params_from_iter(params))
        .map_err(DbError::of)?;
    while let Some(raw) = rows.next().map_err(DbError::of)? {
        if !keep(T::from_row(&SqlRow::new(raw))?) {
            break;
        }
    }
    Ok(())
}

fn query_all<T: FromRow>(
    conn: &Connection,
    sql: &str,
    params: &[Value<'_>],
) -> Result<Vec<T>, DbError> {
    let mut out = Vec::new();
    rows(conn, sql, params, |row| {
        out.push(row);
        true
    })?;
    Ok(out)
}

fn query_first<T: FromRow>(
    conn: &Connection,
    sql: &str,
    params: &[Value<'_>],
) -> Result<Option<T>, DbError> {
    let mut first = None;
    rows(conn, sql, params, |row| {
        first = Some(row);
        false
    })?;
    Ok(first)
}

fn execute(conn: &Connection, sql: &str, params: &[Value<'_>]) -> Result<u64, DbError> {
    let changed = prepare(conn, sql)?
        .execute(rusqlite::params_from_iter(params))
        .map_err(DbError::of)?;
    u64::try_from(changed).map_err(DbError::from)
}

#[derive(Debug)]
pub struct Tx<'c> {
    conn: &'c Connection,
}

impl<'c> Tx<'c> {
    pub(crate) const fn over(conn: &'c Connection) -> Self {
        Self { conn }
    }
}

impl RawExec for Tx<'_> {
    fn query_text<T: FromRow>(&self, sql: &str, params: &[Value<'_>]) -> Result<Vec<T>, DbError> {
        query_all(self.conn, sql, params)
    }

    fn query_opt_text<T: FromRow>(
        &self,
        sql: &str,
        params: &[Value<'_>],
    ) -> Result<Option<T>, DbError> {
        query_first(self.conn, sql, params)
    }

    fn write_text(&self, sql: &str, params: &[Value<'_>]) -> Result<u64, DbError> {
        execute(self.conn, sql, params)
    }
}

fn retry_busy<T>(mut step: impl FnMut() -> rusqlite::Result<T>) -> Result<T, DbError> {
    let mut backoff = BUSY_BACKOFF.iter();
    loop {
        match step().map_err(DbError::of) {
            Err(e) if e.is_busy() => match backoff.next() {
                Some(wait) => std::thread::park_timeout(*wait),
                None => return Err(e),
            },
            done => return done,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BlockingDb {
    target: DbTarget,
}

impl BlockingDb {
    fn lease(&self) -> Result<pool::PooledConnection, DbError> {
        pool::checkout(&self.target).map_err(DbError::unavailable)
    }

    pub(crate) fn with_conn<R>(
        &self,
        f: impl FnOnce(&Connection) -> anyhow::Result<R>,
    ) -> anyhow::Result<R> {
        f(&*self.lease()?)
    }

    pub fn tx<F, R>(&self, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&Tx<'_>) -> anyhow::Result<R>,
    {
        self.with_conn(|conn| {
            let tx =
                retry_busy(|| Transaction::new_unchecked(conn, TransactionBehavior::Immediate))?;
            let out = f(&Tx { conn: &tx })?;
            retry_busy(|| tx.execute_batch("COMMIT"))?;
            Ok(out)
        })
    }

    pub fn read_tx<F, R>(&self, f: F) -> Result<R, DbError>
    where
        F: FnOnce(&Tx<'_>) -> Result<R, DbError>,
    {
        let conn = self.lease()?;
        let tx = retry_busy(|| Transaction::new_unchecked(&conn, TransactionBehavior::Deferred))?;
        let out = f(&Tx { conn: &tx })?;
        retry_busy(|| tx.execute_batch("COMMIT"))?;
        Ok(out)
    }
}

impl RawExec for BlockingDb {
    fn query_text<T: FromRow>(&self, sql: &str, params: &[Value<'_>]) -> Result<Vec<T>, DbError> {
        query_all(&*self.lease()?, sql, params)
    }

    fn query_opt_text<T: FromRow>(
        &self,
        sql: &str,
        params: &[Value<'_>],
    ) -> Result<Option<T>, DbError> {
        query_first(&*self.lease()?, sql, params)
    }

    fn write_text(&self, sql: &str, params: &[Value<'_>]) -> Result<u64, DbError> {
        execute(&*self.lease()?, sql, params)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Db {
    env_db_path: Option<&'static str>,
}

impl Db {
    #[must_use]
    pub fn process() -> Self {
        Self {
            env_db_path: crate::env_db_path(),
        }
    }

    pub(crate) fn target(self) -> anyhow::Result<DbTarget> {
        crate::default_target(self.env_db_path.map(str::to_owned))
    }

    pub fn blocking(self) -> Result<BlockingDb, DbError> {
        self.target()
            .map(|target| BlockingDb { target })
            .map_err(DbError::unavailable)
    }

    pub async fn run<F, R>(self, f: F) -> Result<R, DbError>
    where
        F: FnOnce(BlockingDb) -> Result<R, DbError> + Send + 'static,
        R: Send + 'static,
    {
        let path = crate::db_path_override_snapshot();
        tokio::task::spawn_blocking(move || {
            pool::run_with_path_override(path, || f(self.blocking()?))
        })
        .await?
    }

    pub async fn read_tx<F, R>(self, f: F) -> Result<R, DbError>
    where
        F: FnOnce(&Tx<'_>) -> Result<R, DbError> + Send + 'static,
        R: Send + 'static,
    {
        self.run(move |db| db.read_tx(f)).await
    }

    pub async fn query<T>(self, sql: Sql, params: &[Value<'_>]) -> Result<Vec<T>, DbError>
    where
        T: FromRow + Send + 'static,
    {
        let owned = owned(params);
        self.run(move |db| db.query(sql, &borrowed(&owned))).await
    }

    pub async fn query_one<T>(self, sql: Sql, params: &[Value<'_>]) -> Result<T, DbError>
    where
        T: FromRow + Send + 'static,
    {
        let owned = owned(params);
        self.run(move |db| db.query_one(sql, &borrowed(&owned)))
            .await
    }

    pub async fn query_opt<T>(self, sql: Sql, params: &[Value<'_>]) -> Result<Option<T>, DbError>
    where
        T: FromRow + Send + 'static,
    {
        let owned = owned(params);
        self.run(move |db| db.query_opt(sql, &borrowed(&owned)))
            .await
    }

    pub async fn execute(self, sql: Sql, params: &[Value<'_>]) -> Result<u64, DbError> {
        let owned = owned(params);
        self.run(move |db| db.write(sql, &borrowed(&owned))).await
    }

    pub async fn tx_async<F, R>(self, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&Tx<'_>) -> anyhow::Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let path = crate::db_path_override_snapshot();
        tokio::task::spawn_blocking(move || {
            pool::run_with_path_override(path, || self.blocking()?.tx(f))
        })
        .await
        .map_err(DbError::from)?
    }
}

fn owned(params: &[Value<'_>]) -> Vec<OwnedValue> {
    params.iter().copied().map(OwnedValue::of).collect()
}

fn borrowed(owned: &[OwnedValue]) -> Vec<Value<'_>> {
    owned.iter().map(OwnedValue::borrow).collect()
}
