use anyhow::Result;
use db::pool::Db;

mod row;

static MIGRATIONS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/migrations");

inventory::submit! {
    db::MigrationSet { owner: "notifications", dir: &MIGRATIONS }
}

pub use row::{
    Audience, Fix, ListFilter, Notification, RaiseInput, Severity, State, derive_audience,
};

fn now_ms() -> i64 {
    utils::time::now().unix_millis()
}

pub fn raise(input: &RaiseInput) -> Result<Notification> {
    Db::process().write(|c| row::raise(c, input, now_ms()))
}

pub fn dismiss(key: &str) -> Result<Option<Notification>> {
    Db::process().write(|c| row::dismiss(c, key, now_ms()))
}

pub fn suppress(key: &str) -> Result<Option<Notification>> {
    Db::process().write(|c| row::suppress(c, key, now_ms()))
}

pub fn get(key: &str) -> Result<Option<Notification>> {
    Db::process().read(|c| row::get(c, key))
}

pub fn list(filter: ListFilter) -> Result<Vec<Notification>> {
    Db::process().read(|c| row::list(c, filter))
}
