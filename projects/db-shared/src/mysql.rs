use mysql_async::prelude::Queryable;
use mysql_async::{Opts, OptsBuilder, Params, Pool, PoolConstraints, PoolOpts, Value};

use crate::breaker::Breaker;
use crate::{Datum, DatumRow, Dialect, PoolPolicy, Store, StoreError};

#[derive(Debug)]
pub struct MysqlStore {
    pool: Pool,
    policy: PoolPolicy,
    breaker: Breaker,
}

impl MysqlStore {
    pub fn new(opts: Opts, policy: PoolPolicy) -> Result<Self, StoreError> {
        let constraints = PoolConstraints::new(0, policy.max_connections)
            .filter(|_| policy.max_connections > 0)
            .ok_or(StoreError::PoolSize(policy.max_connections))?;
        let opts = OptsBuilder::from_opts(opts)
            .pool_opts(PoolOpts::default().with_constraints(constraints));
        Ok(Self {
            pool: Pool::new(opts),
            breaker: Breaker::new(policy),
            policy,
        })
    }

    async fn checkout(&self) -> Result<mysql_async::Conn, StoreError> {
        tokio::time::timeout(self.policy.acquire_timeout, self.pool.get_conn())
            .await
            .map_err(|_| StoreError::AcquireTimeout(self.policy.acquire_timeout))?
            .map_err(StoreError::from)
    }
}

#[async_trait::async_trait]
impl Store for MysqlStore {
    fn dialect(&self) -> Dialect {
        Dialect::Mysql
    }

    async fn execute(&self, sql: &str, params: &[Datum]) -> Result<u64, StoreError> {
        let sql = Dialect::Mysql.render(sql)?;
        self.breaker
            .guard(async {
                let mut conn = self.checkout().await?;
                conn.exec_drop(sql, positional(params)).await?;
                Ok(conn.affected_rows())
            })
            .await
    }

    async fn query(&self, sql: &str, params: &[Datum]) -> Result<Vec<DatumRow>, StoreError> {
        let sql = Dialect::Mysql.render(sql)?;
        self.breaker
            .guard(async {
                let mut conn = self.checkout().await?;
                let rows: Vec<mysql_async::Row> = conn.exec(sql, positional(params)).await?;
                rows.into_iter()
                    .map(|row| {
                        row.unwrap()
                            .into_iter()
                            .enumerate()
                            .map(|(i, value)| datum_from(i, value))
                            .collect::<Result<DatumRow, _>>()
                    })
                    .collect()
            })
            .await
    }
}

fn positional(params: &[Datum]) -> Params {
    if params.is_empty() {
        return Params::Empty;
    }
    Params::Positional(
        params
            .iter()
            .map(|p| match p {
                Datum::Null => Value::NULL,
                Datum::Int(v) => Value::Int(*v),
                Datum::Text(v) => Value::Bytes(v.clone().into_bytes()),
            })
            .collect(),
    )
}

fn datum_from(index: usize, value: Value) -> Result<Datum, StoreError> {
    match value {
        Value::NULL => Ok(Datum::Null),
        Value::Int(v) => Ok(Datum::Int(v)),
        Value::UInt(v) => i64::try_from(v)
            .map(Datum::Int)
            .map_err(|_| StoreError::UnsupportedColumn(index)),
        Value::Bytes(bytes) => String::from_utf8(bytes)
            .map(Datum::Text)
            .map_err(|_| StoreError::UnsupportedColumn(index)),
        Value::Float(_) | Value::Double(_) | Value::Date(..) | Value::Time(..) => {
            Err(StoreError::UnsupportedColumn(index))
        }
    }
}
