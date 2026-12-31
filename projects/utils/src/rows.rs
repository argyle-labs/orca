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
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t (at TEXT); INSERT INTO t VALUES ('2026-07-09T18:20:05Z'), ('garbage'), ('2026-07-09 18:20:05');",
        )
        .unwrap();
        let mut stmt = conn.prepare("SELECT at FROM t").unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, crate::time::Timestamp>(0))
            .unwrap();
        assert_eq!(collect_readable(rows).unwrap().len(), 2);
        let failed: Vec<rusqlite::Result<u8>> = vec![Err(rusqlite::Error::QueryReturnedNoRows)];
        assert!(collect_readable(failed).is_err());
    }
}
