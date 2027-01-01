use utils::json::ReplicaJson;
pub type ExportFn = fn(&::rusqlite::Connection) -> ::anyhow::Result<ReplicaJson>;

pub type MergeFn = fn(&::rusqlite::Connection, ReplicaJson) -> ::anyhow::Result<usize>;

pub type PeerDeleteFn = fn(&::rusqlite::Connection, &str) -> bool;

#[derive(Debug, Clone, Copy)]
pub struct ReplicatedRegistration {
    pub name: &'static str,
    pub export: ExportFn,
    pub merge: MergeFn,
    pub keys: &'static [&'static str],
    pub peer_delete: Option<PeerDeleteFn>,
    pub unhashed: &'static [&'static str],
}

#[must_use]
pub const fn allow_peer_delete(_: &::rusqlite::Connection, _: &str) -> bool {
    true
}

::inventory::collect!(ReplicatedRegistration);

#[derive(Debug, Clone, Copy)]
pub struct SignedEntity {
    pub name: &'static str,
}

::inventory::collect!(SignedEntity);

#[must_use]
pub fn is_signed(name: &str) -> bool {
    ::inventory::iter::<SignedEntity>().any(|e| e.name == name)
}

pub type ApplyFn = fn(&::rusqlite::Connection);

#[derive(Debug, Clone, Copy)]
pub struct ReplicatedApplyHook {
    pub table: &'static str,
    pub apply: ApplyFn,
}

::inventory::collect!(ReplicatedApplyHook);

pub fn run_apply_hooks(conn: &::rusqlite::Connection, table: &str) {
    for hook in ::inventory::iter::<ReplicatedApplyHook> {
        if hook.table == table {
            (hook.apply)(conn);
        }
    }
}

pub type AdmitFn = fn(&::rusqlite::Connection, &[::rusqlite::types::Value]) -> bool;

pub type VerifyFn = fn(
    &::rusqlite::Connection,
    Option<&[::rusqlite::types::Value]>,
    Option<&[::rusqlite::types::Value]>,
) -> bool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletePolicy {
    Verified,
    AppendOnly,
    SealedTombstone,
}

#[derive(Debug, Clone, Copy)]
pub struct LocalColumns {
    pub table: &'static str,
    pub columns: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct ConsistentTable {
    pub table: &'static str,
    pub key: &'static [&'static str],
    pub columns: &'static [&'static str],
    pub mutable: &'static [&'static str],
    pub unique: &'static [&'static [&'static str]],
    pub local: Option<LocalColumns>,
    pub on_apply: Option<ApplyFn>,
    pub verify: Option<VerifyFn>,
    pub admit: Option<AdmitFn>,
    pub delete: DeletePolicy,
    pub expires: Option<&'static str>,
    pub node_only_read: bool,
}

::inventory::collect!(ConsistentTable);

pub mod replicate_table;
