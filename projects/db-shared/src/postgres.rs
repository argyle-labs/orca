use std::error::Error;
use std::fmt;

use bytes::BytesMut;
use tokio::sync::{Mutex, Semaphore, SemaphorePermit};
use tokio_postgres::tls::{MakeTlsConnect, TlsConnect};
use tokio_postgres::types::{FromSql, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{Client, Config, Socket};

use crate::breaker::Breaker;
use crate::{Datum, DatumRow, Dialect, PoolPolicy, Store, StoreError};

type BoxError = Box<dyn Error + Sync + Send>;

pub struct PostgresStore<T> {
    config: Config,
    tls: T,
    policy: PoolPolicy,
    breaker: Breaker,
    permits: Semaphore,
    idle: Mutex<Vec<Client>>,
}

impl<T> fmt::Debug for PostgresStore<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresStore")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl<T> PostgresStore<T>
where
    T: MakeTlsConnect<Socket> + Clone + Send + Sync + 'static,
    T::Stream: Send + 'static,
    T::TlsConnect: Send,
    <T::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    pub fn new(config: Config, tls: T, policy: PoolPolicy) -> Result<Self, StoreError> {
        if policy.max_connections == 0 {
            return Err(StoreError::PoolSize(policy.max_connections));
        }
        Ok(Self {
            config,
            tls,
            breaker: Breaker::new(policy),
            permits: Semaphore::new(policy.max_connections),
            idle: Mutex::new(Vec::new()),
            policy,
        })
    }

    async fn checkout(&self) -> Result<(Client, SemaphorePermit<'_>), StoreError> {
        let permit = tokio::time::timeout(self.policy.acquire_timeout, self.permits.acquire())
            .await
            .map_err(|_| StoreError::AcquireTimeout(self.policy.acquire_timeout))?
            .map_err(|_| StoreError::CircuitOpen)?;
        let reusable = self.idle.lock().await.pop().filter(|c| !c.is_closed());
        let client = match reusable {
            Some(client) => client,
            None => self.connect().await?,
        };
        Ok((client, permit))
    }

    async fn connect(&self) -> Result<Client, StoreError> {
        let (client, connection) = self.config.connect(self.tls.clone()).await?;
        tokio::spawn(async move {
            if let Err(error) = connection.await {
                tracing::warn!(%error, "store connection closed");
            }
        });
        Ok(client)
    }

    async fn release(&self, client: Client) {
        self.idle.lock().await.push(client);
    }
}

#[async_trait::async_trait]
impl<T> Store for PostgresStore<T>
where
    T: MakeTlsConnect<Socket> + Clone + Send + Sync + 'static,
    T::Stream: Send + 'static,
    T::TlsConnect: Send,
    <T::TlsConnect as TlsConnect<Socket>>::Future: Send,
{
    fn dialect(&self) -> Dialect {
        Dialect::Postgres
    }

    async fn execute(&self, sql: &str, params: &[Datum]) -> Result<u64, StoreError> {
        self.breaker
            .guard(async {
                let (client, _permit) = self.checkout().await?;
                let outcome = client.execute(sql, &bound(params)).await;
                self.release(client).await;
                outcome.map_err(StoreError::from)
            })
            .await
    }

    async fn query(&self, sql: &str, params: &[Datum]) -> Result<Vec<DatumRow>, StoreError> {
        self.breaker
            .guard(async {
                let (client, _permit) = self.checkout().await?;
                let outcome = client.query(sql, &bound(params)).await;
                self.release(client).await;
                outcome?
                    .iter()
                    .map(|row| {
                        (0..row.len())
                            .map(|i| row.try_get::<_, Datum>(i))
                            .collect::<Result<DatumRow, _>>()
                    })
                    .collect::<Result<Vec<DatumRow>, _>>()
                    .map_err(StoreError::from)
            })
            .await
    }
}

fn bound(params: &[Datum]) -> Vec<&(dyn ToSql + Sync)> {
    params
        .iter()
        .map(|p| -> &(dyn ToSql + Sync) { p })
        .collect()
}

impl ToSql for Datum {
    fn to_sql(&self, ty: &Type, out: &mut BytesMut) -> Result<IsNull, BoxError> {
        match self {
            Self::Null => Ok(IsNull::Yes),
            Self::Int(value) => value.to_sql(ty, out),
            Self::Text(value) => value.as_str().to_sql(ty, out),
        }
    }

    fn accepts(ty: &Type) -> bool {
        <i64 as ToSql>::accepts(ty) || <&str as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl<'a> FromSql<'a> for Datum {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, BoxError> {
        if <i64 as FromSql>::accepts(ty) {
            return Ok(Self::Int(i64::from_sql(ty, raw)?));
        }
        if <i32 as FromSql>::accepts(ty) {
            return Ok(Self::Int(i64::from(i32::from_sql(ty, raw)?)));
        }
        if <i16 as FromSql>::accepts(ty) {
            return Ok(Self::Int(i64::from(i16::from_sql(ty, raw)?)));
        }
        Ok(Self::Text(String::from_sql(ty, raw)?))
    }

    fn from_sql_null(_ty: &Type) -> Result<Self, BoxError> {
        Ok(Self::Null)
    }

    fn accepts(ty: &Type) -> bool {
        <i64 as FromSql>::accepts(ty)
            || <i32 as FromSql>::accepts(ty)
            || <i16 as FromSql>::accepts(ty)
            || <String as FromSql>::accepts(ty)
    }
}
