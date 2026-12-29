mod entity;
mod error;
mod row;
mod value;

pub use entity::{Column, Cond, Entity, Order, Select, in_list_sql};
pub use error::DbError;
pub use row::{FromRow, SqlRow};
pub use value::{FromValue, ToValue, Value};

use crate::pool::{self, DbTarget};
use rusqlite::{CachedStatement, Connection};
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

pub trait Exec {
    fn query_text<T: FromRow>(&self, sql: &str, params: &[Value<'_>]) -> Result<Vec<T>, DbError>;

    fn query_one_text<T: FromRow>(&self, sql: &str, params: &[Value<'_>]) -> Result<T, DbError> {
        self.query_opt_text(sql, params)?.ok_or(DbError::NotFound)
    }

    fn query_opt_text<T: FromRow>(
        &self,
        sql: &str,
        params: &[Value<'_>],
    ) -> Result<Option<T>, DbError>;

    fn write_text(&self, sql: &str, params: &[Value<'_>]) -> Result<u64, DbError>;

    fn query<T: FromRow>(&self, sql: Sql, params: &[Value<'_>]) -> Result<Vec<T>, DbError> {
        self.query_text(sql.as_str(), params)
    }

    fn query_one<T: FromRow>(&self, sql: Sql, params: &[Value<'_>]) -> Result<T, DbError> {
        self.query_one_text(sql.as_str(), params)
    }

    fn query_opt<T: FromRow>(&self, sql: Sql, params: &[Value<'_>]) -> Result<Option<T>, DbError> {
        self.query_opt_text(sql.as_str(), params)
    }

    fn write(&self, sql: Sql, params: &[Value<'_>]) -> Result<u64, DbError> {
        self.write_text(sql.as_str(), params)
    }
}

thread_local! {
    static STATEMENTS_ON_THIS_THREAD: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[must_use]
pub fn statements_on_this_thread() -> u64 {
    STATEMENTS_ON_THIS_THREAD.with(std::cell::Cell::get)
}

fn prepare<'c>(conn: &'c Connection, sql: &str) -> Result<CachedStatement<'c>, DbError> {
    STATEMENTS_ON_THIS_THREAD.with(|n| n.set(n.get() + 1));
    conn.prepare_cached(sql).map_err(|e| DbError::of(&e))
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
        .map_err(|e| DbError::of(&e))?;
    while let Some(raw) = rows.next().map_err(|e| DbError::of(&e))? {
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
        .map_err(|e| DbError::of(&e))?;
    u64::try_from(changed).map_err(|_| DbError::Sql("row count overflow".to_owned()))
}

#[derive(Debug)]
pub struct Tx<'c> {
    conn: &'c Connection,
}

impl Exec for Tx<'_> {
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

#[derive(Debug, Clone)]
pub struct BlockingDb {
    target: DbTarget,
}

impl BlockingDb {
    fn lease(&self) -> Result<pool::PooledConnection, DbError> {
        pool::checkout(&self.target).map_err(|e| DbError::unavailable(&e))
    }

    pub fn tx<F, R>(&self, f: F) -> anyhow::Result<R>
    where
        F: Fn(&Tx<'_>) -> anyhow::Result<R>,
    {
        let mut backoff = BUSY_BACKOFF.iter();
        loop {
            match self.attempt(&f) {
                Err(e) if is_busy(&e) => match backoff.next() {
                    Some(wait) => std::thread::park_timeout(*wait),
                    None => return Err(e),
                },
                done => return done,
            }
        }
    }

    fn attempt<F, R>(&self, f: &F) -> anyhow::Result<R>
    where
        F: Fn(&Tx<'_>) -> anyhow::Result<R>,
    {
        let mut conn = self.lease()?;
        let tx = conn.transaction().map_err(|e| DbError::of(&e))?;
        let out = f(&Tx { conn: &tx })?;
        tx.commit().map_err(|e| DbError::of(&e))?;
        drop(conn);
        Ok(out)
    }
}

fn is_busy(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        cause
            .downcast_ref::<DbError>()
            .is_some_and(DbError::is_busy)
            || cause
                .downcast_ref::<rusqlite::Error>()
                .is_some_and(|e| DbError::of(e).is_busy())
    })
}

impl Exec for BlockingDb {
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

#[derive(Debug, Clone, Copy, Default)]
pub struct Db;

impl Db {
    #[must_use]
    pub const fn process() -> Self {
        Self
    }

    pub fn blocking(self) -> Result<BlockingDb, DbError> {
        crate::default_target(utils::env::var("ORCA_DB_PATH"))
            .map(|target| BlockingDb { target })
            .map_err(|e| DbError::unavailable(&e))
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
        .await
        .map_err(|e| DbError::Task(e.to_string()))?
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

    pub async fn write(self, sql: Sql, params: &[Value<'_>]) -> Result<u64, DbError> {
        let owned = owned(params);
        self.run(move |db| db.write(sql, &borrowed(&owned))).await
    }

    pub async fn tx<F, R>(self, f: F) -> anyhow::Result<R>
    where
        F: Fn(&Tx<'_>) -> anyhow::Result<R> + Send + 'static,
        R: Send + 'static,
    {
        let path = crate::db_path_override_snapshot();
        tokio::task::spawn_blocking(move || {
            pool::run_with_path_override(path, || {
                self.blocking().map_err(anyhow::Error::from)?.tx(f)
            })
        })
        .await
        .map_err(|e| DbError::Task(e.to_string()))?
    }
}

fn owned(params: &[Value<'_>]) -> Vec<OwnedValue> {
    params.iter().copied().map(OwnedValue::of).collect()
}

fn borrowed(owned: &[OwnedValue]) -> Vec<Value<'_>> {
    owned.iter().map(OwnedValue::borrow).collect()
}
