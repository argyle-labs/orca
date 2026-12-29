use std::fmt;

#[derive::orca_struct(no_schema, verbatim, copy, eq)]
pub(crate) struct RequestId {
    pub(crate) client: u64,
    pub(crate) serial: u64,
}

#[derive::orca_struct(no_schema, verbatim, eq)]
pub enum StoreOp {
    Put { key: String, value: String },
    Delete { key: String },
}

#[derive::orca_struct(no_schema, verbatim, eq)]
pub(crate) struct StoreCommand {
    pub(crate) request: RequestId,
    pub(crate) op: StoreOp,
}

impl fmt::Display for StoreCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let RequestId { client, serial } = self.request;
        match &self.op {
            StoreOp::Put { key, .. } => write!(f, "put {key} ({client}/{serial})"),
            StoreOp::Delete { key } => write!(f, "delete {key} ({client}/{serial})"),
        }
    }
}

#[derive::orca_struct(no_schema, verbatim, copy, eq)]
pub enum Written {
    Applied { index: u64 },
    Duplicate { index: u64 },
}

impl Written {
    #[must_use]
    pub const fn index(self) -> u64 {
        match self {
            Self::Applied { index } | Self::Duplicate { index } => index,
        }
    }
}

#[derive::orca_struct(no_schema, verbatim, copy, eq)]
pub(crate) enum Applied {
    Written(Written),
    UnknownSession,
}

#[derive::orca_struct(no_schema, verbatim, eq)]
pub struct MeshNode {
    pub addr: String,
    pub system: String,
}

impl MeshNode {
    #[must_use]
    pub fn new(addr: impl Into<String>, system: impl Into<String>) -> Self {
        Self {
            addr: addr.into(),
            system: system.into(),
        }
    }
}

openraft::declare_raft_types!(
    pub(crate) TypeConfig:
        D = StoreCommand,
        R = Applied,
        Node = MeshNode,
);

pub(crate) type NodeId = u64;
pub(crate) type Raft = openraft::Raft<TypeConfig, crate::state_machine::StateMachine>;
pub(crate) type LogId = openraft::type_config::alias::LogIdOf<TypeConfig>;
pub(crate) type Vote = openraft::type_config::alias::VoteOf<TypeConfig>;
pub(crate) type RaftLogEntry = openraft::type_config::alias::EntryOf<TypeConfig>;
pub(crate) type Membership = openraft::type_config::alias::StoredMembershipOf<TypeConfig>;
pub(crate) type SnapshotMeta = openraft::type_config::alias::SnapshotMetaOf<TypeConfig>;
pub(crate) type RaftSnapshot = openraft::type_config::alias::SnapshotOf<TypeConfig, SnapshotFile>;

#[derive(Debug, Clone)]
pub(crate) struct SnapshotFile(pub(crate) std::path::PathBuf);

pub(crate) fn io_error(error: impl fmt::Display) -> std::io::Error {
    std::io::Error::other(error.to_string())
}
