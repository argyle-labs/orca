use std::time::Duration;

use db_shared::{
    Datum, MysqlStore, PoolPolicy, PostgresStore, SqliteStore, Store, migrate,
    provision_member_role,
};

fn schema_ddl_policy() -> PoolPolicy {
    PoolPolicy {
        statement_timeout: Duration::from_secs(30),
        ..PoolPolicy::default()
    }
}

const SYSTEM_ID: &str = "0193f1a2-7b3c-7d4e-8f90-a1b2c3d4e5f6";

async fn exercise(store: &dyn Store) {
    let first = migrate(store).await.ok();
    assert_eq!(
        first.map(|v| v.len()),
        Some(store.dialect().migrations().len())
    );
    assert_eq!(migrate(store).await.ok(), Some(Vec::new()));

    let role = provision_member_role(store, SYSTEM_ID, "vault://orca/")
        .await
        .ok();
    let again = provision_member_role(store, SYSTEM_ID, "vault://orca/")
        .await
        .ok();
    assert!(role.is_some());
    assert_eq!(role, again);

    let rows = store
        .query(
            "SELECT credential_ref, created_at_ms FROM member_roles WHERE system_id = $1",
            &[Datum::Text(SYSTEM_ID.to_owned())],
        )
        .await
        .ok();
    let row = rows.as_ref().and_then(|r| r.first());
    assert_eq!(
        row.and_then(|r| r.first()).and_then(Datum::as_text),
        role.as_ref().map(|r| r.credential_ref.as_str())
    );
    assert!(
        row.and_then(|r| r.get(1))
            .and_then(Datum::as_int)
            .is_some_and(|ms| ms > 0)
    );
}

#[tokio::test]
async fn sqlite_runs_every_migration() {
    let store = SqliteStore::in_memory().ok();
    assert!(store.is_some());
    if let Some(store) = store {
        exercise(&store).await;
    }
}

#[tokio::test]
async fn postgres_runs_every_migration() {
    let Some(url) = option_env!("DB_SHARED_TEST_POSTGRES") else {
        return;
    };
    let config = url.parse::<tokio_postgres::Config>().ok();
    let store =
        config.and_then(|c| PostgresStore::new(c, tokio_postgres::NoTls, schema_ddl_policy()).ok());
    assert!(store.is_some());
    if let Some(store) = store {
        exercise(&store).await;
    }
}

#[tokio::test]
async fn mysql_runs_every_migration() {
    let Some(url) = option_env!("DB_SHARED_TEST_MYSQL") else {
        return;
    };
    let opts = mysql_async::Opts::from_url(url).ok();
    let store = opts.and_then(|o| MysqlStore::new(o, schema_ddl_policy()).ok());
    assert!(store.is_some());
    if let Some(store) = store {
        exercise(&store).await;
    }
}
