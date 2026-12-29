use rusqlite::ErrorCode;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("the database is busy")]
    Busy(#[source] rusqlite::Error),
    #[error("the query returned no row")]
    NotFound,
    #[error("constraint violated")]
    Constraint(#[source] rusqlite::Error),
    #[error("column {column:?} could not be decoded: {reason}")]
    Decode {
        column: String,
        reason: &'static str,
    },
    #[error("no column named {0:?}")]
    NoSuchColumn(String),
    #[error("sql failed")]
    Sql(#[source] rusqlite::Error),
    #[error("a row count does not fit in u64")]
    RowCount(#[from] std::num::TryFromIntError),
    #[error("the database could not be opened")]
    Unavailable(#[source] anyhow::Error),
    #[error("the database task did not finish")]
    Task(#[from] tokio::task::JoinError),
}

impl DbError {
    pub(crate) fn of(e: rusqlite::Error) -> Self {
        let code = e.sqlite_error_code();
        if matches!(e, rusqlite::Error::QueryReturnedNoRows) {
            Self::NotFound
        } else if matches!(
            code,
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        ) {
            Self::Busy(e)
        } else if code == Some(ErrorCode::ConstraintViolation) {
            Self::Constraint(e)
        } else if matches!(code, Some(ErrorCode::NotADatabase | ErrorCode::CannotOpen)) {
            Self::Unavailable(e.into())
        } else {
            Self::Sql(e)
        }
    }

    pub(crate) fn unavailable(e: anyhow::Error) -> Self {
        match e.downcast::<rusqlite::Error>() {
            Ok(sql) => Self::of(sql),
            Err(other) => Self::Unavailable(other),
        }
    }

    #[must_use]
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Busy(_))
    }
}
