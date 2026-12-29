use rusqlite::ErrorCode;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DbError {
    #[error("the database is busy")]
    Busy,
    #[error("the query returned no row")]
    NotFound,
    #[error("constraint violated: {0}")]
    Constraint(String),
    #[error("column {column:?} could not be decoded: {reason}")]
    Decode {
        column: String,
        reason: &'static str,
    },
    #[error("no column named {0:?}")]
    NoSuchColumn(String),
    #[error("sql failed: {0}")]
    Sql(String),
    #[error("the database could not be opened: {0}")]
    Unavailable(String),
    #[error("the database task did not finish: {0}")]
    Task(String),
}

impl DbError {
    pub(crate) fn of(e: &rusqlite::Error) -> Self {
        let code = e.sqlite_error_code();
        if matches!(e, rusqlite::Error::QueryReturnedNoRows) {
            Self::NotFound
        } else if matches!(
            code,
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        ) {
            Self::Busy
        } else if code == Some(ErrorCode::ConstraintViolation) {
            Self::Constraint(e.to_string())
        } else if matches!(code, Some(ErrorCode::NotADatabase | ErrorCode::CannotOpen)) {
            Self::Unavailable(e.to_string())
        } else {
            Self::Sql(e.to_string())
        }
    }

    pub(crate) fn unavailable(e: &anyhow::Error) -> Self {
        e.chain()
            .find_map(|cause| cause.downcast_ref::<rusqlite::Error>())
            .map_or_else(|| Self::Unavailable(format!("{e:#}")), Self::of)
    }

    #[must_use]
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Busy)
    }
}
