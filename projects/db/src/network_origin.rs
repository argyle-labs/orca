//! Who may send a replicated network-access row: only the member it names as
//! its origin, never one naming this member, and only a newer generation.

use rusqlite::Connection;

/// The sending peer (from the mesh connection) and this member's id.
pub(crate) struct Merge {
    pub sender: String,
    pub local: String,
}

impl Merge {
    pub(crate) fn current(conn: &Connection) -> Option<Self> {
        let sender = macro_runtime::replicate_table::current_merge_peer()?;
        let local = crate::config_store::local_system_id(conn);
        (!sender.is_empty() && !local.is_empty()).then_some(Self { sender, local })
    }

    /// `origin` is the sender and not this member: no peer can plant a row
    /// this member would treat as its own.
    pub(crate) fn sent_by_origin(&self, origin: &str) -> bool {
        origin == self.sender && origin != self.local
    }
}

/// Peers never delete these rows; the origin retires them instead.
pub(crate) fn no_peer_delete(_: &Connection, _: &str) -> bool {
    false
}
