use anyhow::Result;
use db::pool::Db;
use db::table::{in_transaction, reading};

pub(crate) fn get(key: &str) -> Result<Option<String>> {
    Db::process().read(|c| db::settings::get(c, key))
}

pub(crate) fn flag(key: &str, on: &str) -> bool {
    get(key).ok().flatten().is_some_and(|v| v == on)
}

pub(crate) fn secret(name: &str) -> Result<Option<String>> {
    reading(|tx| tx.secret_get(name))
}

pub(crate) fn set_secret(name: &str, value: &str) -> Result<()> {
    in_transaction(|tx| tx.secret_set(name, value))
}

pub(crate) fn delete_secret(name: &str) -> Result<()> {
    in_transaction(|tx| tx.secret_delete(name))
}
