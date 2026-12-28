use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store circuit is open; failing fast")]
    CircuitOpen,
    #[error("no pooled connection within {0:?}")]
    AcquireTimeout(Duration),
    #[error("statement exceeded {0:?}")]
    StatementTimeout(Duration),
    #[error("database is locked")]
    Locked,
    #[error("placeholder ${0} must appear in ascending order for this dialect")]
    PlaceholderOrder(usize),
    #[error("system id `{0}` must be a hyphenated hex UUID")]
    InvalidSystemId(String),
    #[error("pool size {0} is invalid")]
    PoolSize(usize),
    #[error("column {0} has a type the store does not carry")]
    UnsupportedColumn(usize),
    #[error(transparent)]
    Sqlite(rusqlite::Error),
    #[error(transparent)]
    Postgres(#[from] tokio_postgres::Error),
    #[error(transparent)]
    Mysql(#[from] mysql_async::Error),
    #[error(transparent)]
    Blocking(#[from] tokio::task::JoinError),
}

impl StoreError {
    pub(crate) const fn trips_breaker(&self) -> bool {
        matches!(
            self,
            Self::AcquireTimeout(_)
                | Self::StatementTimeout(_)
                | Self::Postgres(_)
                | Self::Mysql(_)
        )
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        if matches!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        ) {
            Self::Locked
        } else {
            Self::Sqlite(error)
        }
    }
}
