pub use db::consistent::Unavailable;
use db::consistent::{TableOp, WriteOutcome};
use std::fmt;

#[orca_macros::object(no_schema, verbatim, copy, eq)]
pub(crate) struct RequestId {
    pub(crate) via: u64,
    pub(crate) owner: u64,
    pub(crate) client: u64,
    pub(crate) serial: u64,
}

#[orca_macros::object(no_schema, verbatim, eq)]
pub(crate) struct StoreCommand {
    pub(crate) request: RequestId,
    pub(crate) ops: Vec<TableOp>,
}

impl fmt::Display for StoreCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let RequestId {
            via,
            owner,
            client,
            serial,
        } = self.request;
        let tables: Vec<&str> = self.ops.iter().map(|op| op.table.as_str()).collect();
        write!(f, "{} ({via}/{owner}/{client}/{serial})", tables.join(","))
    }
}

#[orca_macros::object(no_schema, verbatim, eq)]
pub enum Written {
    Applied {
        index: u64,
        outcomes: Vec<WriteOutcome>,
    },
    Duplicate {
        index: u64,
        outcomes: Vec<WriteOutcome>,
    },
}

impl Written {
    #[must_use]
    pub const fn index(&self) -> u64 {
        match self {
            Self::Applied { index, .. } | Self::Duplicate { index, .. } => *index,
        }
    }

    #[must_use]
    pub fn outcomes(&self) -> &[WriteOutcome] {
        match self {
            Self::Applied { outcomes, .. } | Self::Duplicate { outcomes, .. } => outcomes,
        }
    }

    #[must_use]
    pub fn outcome(&self) -> WriteOutcome {
        self.outcomes()
            .first()
            .copied()
            .unwrap_or(WriteOutcome::Missing)
    }
}

#[orca_macros::object(no_schema, verbatim, eq)]
pub(crate) enum Applied {
    Written(Written),
    UnknownSession,
    Rejected,
}

#[orca_macros::object(no_schema, verbatim, eq)]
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

#[orca_macros::object(no_schema, verbatim, eq)]
pub(crate) struct SnapshotTable {
    pub(crate) name: String,
    pub(crate) rows: Vec<Vec<db::consistent::Cell>>,
}

pub(crate) fn io_error(error: impl fmt::Display) -> std::io::Error {
    std::io::Error::other(error.to_string())
}
