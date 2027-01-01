use db::consistent::{Outcome, TableOp};
use std::fmt;

#[orca_macros::object(no_schema, verbatim, copy, eq)]
pub(crate) struct RequestId {
    pub(crate) client: u64,
    pub(crate) serial: u64,
}

#[orca_macros::object(no_schema, verbatim, eq)]
pub(crate) struct StoreCommand {
    pub(crate) request: RequestId,
    pub(crate) op: TableOp,
}

impl fmt::Display for StoreCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let RequestId { client, serial } = self.request;
        write!(f, "{} ({client}/{serial})", self.op.table)
    }
}

#[orca_macros::object(no_schema, verbatim, copy, eq)]
pub enum Written {
    Applied { index: u64, outcome: Outcome },
    Duplicate { index: u64, outcome: Outcome },
}

impl Written {
    #[must_use]
    pub const fn index(self) -> u64 {
        match self {
            Self::Applied { index, .. } | Self::Duplicate { index, .. } => index,
        }
    }

    #[must_use]
    pub const fn outcome(self) -> Outcome {
        match self {
            Self::Applied { outcome, .. } | Self::Duplicate { outcome, .. } => outcome,
        }
    }
}

#[orca_macros::object(no_schema, verbatim, eq)]
pub struct Unavailable {
    pub reason: String,
}

impl Unavailable {
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "consistent store unavailable: {}", self.reason)
    }
}

impl std::error::Error for Unavailable {}

impl From<Unavailable> for contract::OrcaError {
    fn from(unavailable: Unavailable) -> Self {
        Self::unavailable(unavailable.to_string()).with_remediation(
            contract::ManualSteps::new("a write needs a quorum of raft voters")
                .step(
                    "Bring voters back online",
                    "start orca on enough voter systems to form a majority",
                )
                .step(
                    "Retry the write",
                    "the write was not applied; the store never falls back to last-writer-wins",
                ),
        )
    }
}

#[orca_macros::object(no_schema, verbatim, copy, eq)]
pub(crate) enum Applied {
    Written(Written),
    UnknownSession,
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

pub(crate) fn io_error(error: impl fmt::Display) -> std::io::Error {
    std::io::Error::other(error.to_string())
}
