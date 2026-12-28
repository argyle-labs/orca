use crate::{Datum, Store, StoreError};

const LEDGER: &str = "CREATE TABLE IF NOT EXISTS store_migrations (version BIGINT PRIMARY KEY, slug VARCHAR(191) NOT NULL)";

pub async fn migrate(store: &dyn Store) -> Result<Vec<i64>, StoreError> {
    store.execute(LEDGER, &[]).await?;
    let applied: Vec<i64> = store
        .query("SELECT version FROM store_migrations", &[])
        .await?
        .iter()
        .filter_map(|row| row.first().and_then(Datum::as_int))
        .collect();
    let mut newly_applied = Vec::new();
    for migration in store.dialect().migrations() {
        if applied.contains(&migration.version) {
            continue;
        }
        for statement in migration
            .sql
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            store.execute(statement, &[]).await?;
        }
        store
            .execute(
                "INSERT INTO store_migrations (version, slug) VALUES ($1, $2)",
                &[
                    Datum::Int(migration.version),
                    Datum::Text(migration.slug.to_owned()),
                ],
            )
            .await?;
        tracing::info!(
            version = migration.version,
            slug = migration.slug,
            "store migration applied"
        );
        newly_applied.push(migration.version);
    }
    Ok(newly_applied)
}
