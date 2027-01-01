pub fn collect_readable<T>(
    rows: impl IntoIterator<Item = rusqlite::Result<T>>,
) -> rusqlite::Result<Vec<T>> {
    let mut readable = Vec::new();
    for row in rows {
        match row {
            Ok(value) => readable.push(value),
            Err(rusqlite::Error::FromSqlConversionFailure(column, _, error)) => {
                tracing::warn!(column, %error, "skipping unreadable row");
            }
            Err(e) => return Err(e),
        }
    }
    Ok(readable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_rows_are_skipped_and_other_errors_abort() {
        let unreadable = rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            "garbage".into(),
        );
        let rows: Vec<rusqlite::Result<u8>> = vec![Ok(1), Err(unreadable), Ok(2)];
        assert_eq!(collect_readable(rows).unwrap(), vec![1, 2]);
        let failed: Vec<rusqlite::Result<u8>> = vec![Err(rusqlite::Error::QueryReturnedNoRows)];
        assert!(collect_readable(failed).is_err());
    }
}
