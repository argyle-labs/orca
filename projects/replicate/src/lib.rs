#![allow(clippy::disallowed_types)]

#[derive(Debug, Clone, Copy)]
pub struct ReplicatedRegistration {
    pub name: &'static str,
    pub export: fn(&::rusqlite::Connection) -> ::anyhow::Result<::serde_json::Value>,
    pub merge: fn(&::rusqlite::Connection, ::serde_json::Value) -> ::anyhow::Result<usize>,
    pub keys: &'static [&'static str],
    pub peer_delete: Option<fn(&::rusqlite::Connection, &str) -> bool>,
}

pub fn allow_peer_delete(_: &::rusqlite::Connection, _: &str) -> bool {
    true
}

::inventory::collect!(ReplicatedRegistration);

pub mod replicate_table;
