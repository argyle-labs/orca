#![expect(
    clippy::disallowed_types,
    reason = "replicated tables export and merge arbitrary SQL rows as JSON"
)]

pub type ExportFn = fn(&::rusqlite::Connection) -> ::anyhow::Result<::serde_json::Value>;

pub type MergeFn = fn(&::rusqlite::Connection, ::serde_json::Value) -> ::anyhow::Result<usize>;

pub type PeerDeleteFn = fn(&::rusqlite::Connection, &str) -> bool;

#[derive(Debug, Clone, Copy)]
pub struct ReplicatedRegistration {
    pub name: &'static str,
    pub export: ExportFn,
    pub merge: MergeFn,
    pub keys: &'static [&'static str],
    pub peer_delete: Option<PeerDeleteFn>,
}

#[must_use]
pub const fn allow_peer_delete(_: &::rusqlite::Connection, _: &str) -> bool {
    true
}

::inventory::collect!(ReplicatedRegistration);

pub mod replicate_table;
