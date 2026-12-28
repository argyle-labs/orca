use std::path::Path;
use std::sync::Arc;

use rusqlite::types::{ToSqlOutput, Type, ValueRef};
use rusqlite::{Connection, params_from_iter};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::breaker::Breaker;
use crate::{Datum, DatumRow, Dialect, PoolPolicy, Store, StoreError};

#[derive(Debug)]
pub struct SqliteStore {
    connection: Arc<Mutex<Connection>>,
    policy: PoolPolicy,
    breaker: Breaker,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self::from_connection(Connection::open(path)?))
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        Ok(Self::from_connection(Connection::open_in_memory()?))
    }

    fn from_connection(connection: Connection) -> Self {
        let policy = PoolPolicy::default();
        Self {
            connection: Arc::new(Mutex::new(connection)),
            breaker: Breaker::new(policy),
            policy,
        }
    }

    async fn lease(&self) -> Result<OwnedMutexGuard<Connection>, StoreError> {
        tokio::time::timeout(
            self.policy.acquire_timeout,
            Arc::clone(&self.connection).lock_owned(),
        )
        .await
        .map_err(|_| StoreError::AcquireTimeout(self.policy.acquire_timeout))
    }
}

#[async_trait::async_trait]
impl Store for SqliteStore {
    fn dialect(&self) -> Dialect {
        Dialect::Sqlite
    }

    async fn execute(&self, sql: &str, params: &[Datum]) -> Result<u64, StoreError> {
        let sql = Dialect::Sqlite.render(sql)?;
        let params = params.to_vec();
        self.breaker
            .guard(async {
                let connection = self.lease().await?;
                tokio::task::spawn_blocking(move || {
                    let changed = connection.execute(&sql, params_from_iter(params.iter()))?;
                    Ok(u64::try_from(changed).unwrap_or(u64::MAX))
                })
                .await?
            })
            .await
    }

    async fn query(&self, sql: &str, params: &[Datum]) -> Result<Vec<DatumRow>, StoreError> {
        let sql = Dialect::Sqlite.render(sql)?;
        let params = params.to_vec();
        self.breaker
            .guard(async {
                let connection = self.lease().await?;
                tokio::task::spawn_blocking(move || {
                    let mut statement = connection.prepare(&sql)?;
                    let width = statement.column_count();
                    let rows = statement
                        .query_map(params_from_iter(params.iter()), |row| {
                            (0..width)
                                .map(|i| row.get_ref(i).and_then(|v| datum_from(i, v)))
                                .collect::<rusqlite::Result<DatumRow>>()
                        })?
                        .collect::<rusqlite::Result<Vec<DatumRow>>>()?;
                    Ok(rows)
                })
                .await?
            })
            .await
    }
}

impl rusqlite::ToSql for Datum {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(match self {
            Self::Null => ToSqlOutput::Owned(rusqlite::types::Value::Null),
            Self::Int(value) => ToSqlOutput::from(*value),
            Self::Text(value) => ToSqlOutput::from(value.as_str()),
        })
    }
}

fn datum_from(index: usize, value: ValueRef<'_>) -> rusqlite::Result<Datum> {
    match value {
        ValueRef::Null => Ok(Datum::Null),
        ValueRef::Integer(v) => Ok(Datum::Int(v)),
        ValueRef::Text(bytes) => Ok(Datum::Text(String::from_utf8_lossy(bytes).into_owned())),
        ValueRef::Real(_) => Err(rusqlite::Error::InvalidColumnType(
            index,
            String::new(),
            Type::Real,
        )),
        ValueRef::Blob(_) => Err(rusqlite::Error::InvalidColumnType(
            index,
            String::new(),
            Type::Blob,
        )),
    }
}
