mod breaker;
mod datum;
mod dialect;
mod error;
mod migrate;
mod mysql;
mod policy;
mod postgres;
mod role;
mod sqlite;

pub use datum::{Datum, DatumRow};
pub use dialect::{Dialect, RenderedMigration};
pub use error::StoreError;
pub use migrate::migrate;
pub use mysql::MysqlStore;
pub use policy::PoolPolicy;
pub use postgres::PostgresStore;
pub use role::{MemberRole, provision_member_role};
pub use sqlite::SqliteStore;

#[async_trait::async_trait]
pub trait Store: Send + Sync {
    fn dialect(&self) -> Dialect;

    async fn execute(&self, sql: &str, params: &[Datum]) -> Result<u64, StoreError>;

    async fn query(&self, sql: &str, params: &[Datum]) -> Result<Vec<DatumRow>, StoreError>;
}
