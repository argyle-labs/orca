use crate::types::{
    Applied, LogId, MeshNode, NodeId, SnapshotMeta, StoreCommand, TypeConfig, Unavailable, Vote,
};
use db::consistent::{Cell, RowKey};
use openraft::raft::{
    AppendEntriesRequest, AppendError, AppendResult, ConflictHint, SnapshotResponse, VoteRequest,
    VoteResponse,
};
use std::collections::{BTreeMap, BTreeSet};

#[orca_macros::object(no_schema, verbatim, no_clone)]
pub(crate) enum RaftRequest {
    Append(AppendEntriesRequest<TypeConfig>),
    Vote(VoteRequest<TypeConfig>),
    PreVote(VoteRequest<TypeConfig>),
    SnapshotChunk {
        transfer: u64,
        offset: u64,
        #[orca(skip)]
        bytes: Vec<u8>,
    },
    SnapshotDone {
        transfer: u64,
        vote: Vote,
        meta: SnapshotMeta,
    },
    Lead(LeaderOp),
    AtLeader(LeaderOp),
    Read(RowKey),
    Initialize(BTreeMap<NodeId, MeshNode>),
    Status,
}

#[orca_macros::object(no_schema, verbatim)]
pub(crate) enum LeaderOp {
    Write(StoreCommand),
    Read(RowKey),
    Barrier,
    Rows {
        table: String,
        matching: Vec<(String, Cell)>,
    },
    AddLearner {
        id: NodeId,
        node: MeshNode,
    },
    ChangeMembership(BTreeSet<NodeId>),
}

#[orca_macros::object(no_schema, verbatim, no_clone)]
pub(crate) enum RaftResponse {
    Appended(AppendReply),
    Voted(VoteResponse<TypeConfig>),
    Installed(SnapshotResponse<TypeConfig>),
    Written(Applied),
    Value(Option<Vec<Cell>>),
    Index(u64),
    Rows(Vec<Vec<Cell>>),
    Status(NodeStatus),
    Done,
    Unavailable(Unavailable),
    Failed(String),
}

#[orca_macros::object(no_schema, verbatim, eq)]
pub struct NodeStatus {
    pub id: NodeId,
    pub term: u64,
    pub leader: Option<NodeId>,
    pub applied: Option<u64>,
    pub snapshot: Option<u64>,
    pub purged: Option<u64>,
    pub voters: Vec<NodeId>,
    pub learners: Vec<NodeId>,
}

impl RaftResponse {
    pub(crate) fn expect<T>(self, pick: impl FnOnce(Self) -> Picked<T>) -> anyhow::Result<T> {
        pick(self).map_err(|other| match *other {
            Self::Failed(error) => anyhow::anyhow!(error),
            Self::Unavailable(unavailable) => unavailable.into(),
            other @ (Self::Appended(_)
            | Self::Voted(_)
            | Self::Installed(_)
            | Self::Written(_)
            | Self::Value(_)
            | Self::Index(_)
            | Self::Rows(_)
            | Self::Status(_)
            | Self::Done) => anyhow::anyhow!("unexpected response {other:?}"),
        })
    }
}

pub(crate) type Picked<T> = Result<T, Box<RaftResponse>>;

pub(crate) fn appended(response: RaftResponse) -> Picked<AppendReply> {
    if let RaftResponse::Appended(reply) = response {
        Ok(reply)
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn voted(response: RaftResponse) -> Picked<VoteResponse<TypeConfig>> {
    if let RaftResponse::Voted(vote) = response {
        Ok(vote)
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn installed(response: RaftResponse) -> Picked<SnapshotResponse<TypeConfig>> {
    if let RaftResponse::Installed(installed) = response {
        Ok(installed)
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn written(response: RaftResponse) -> Picked<Applied> {
    if let RaftResponse::Written(applied) = response {
        Ok(applied)
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn value(response: RaftResponse) -> Picked<Option<Vec<Cell>>> {
    if let RaftResponse::Value(value) = response {
        Ok(value)
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn index(response: RaftResponse) -> Picked<u64> {
    if let RaftResponse::Index(index) = response {
        Ok(index)
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn rows(response: RaftResponse) -> Picked<Vec<Vec<Cell>>> {
    if let RaftResponse::Rows(rows) = response {
        Ok(rows)
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn done(response: RaftResponse) -> Picked<()> {
    if matches!(response, RaftResponse::Done) {
        Ok(())
    } else {
        Err(Box::new(response))
    }
}

pub(crate) fn status(response: RaftResponse) -> Picked<NodeStatus> {
    if let RaftResponse::Status(status) = response {
        Ok(status)
    } else {
        Err(Box::new(response))
    }
}

#[orca_macros::object(no_schema, verbatim, no_clone)]
pub(crate) enum AppendReply {
    Accepted(Option<LogId>),
    Conflict {
        log_id: LogId,
        hint: Option<Vec<LogId>>,
    },
    HigherVote(Vote),
}

impl From<AppendResult<TypeConfig>> for AppendReply {
    fn from(result: AppendResult<TypeConfig>) -> Self {
        match result {
            Ok(log_id) => Self::Accepted(log_id),
            Err(AppendError::Conflict { log_id, hint }) => Self::Conflict {
                log_id,
                hint: hint.map(|hint| hint.log_ids),
            },
            Err(AppendError::HigherVote(vote)) => Self::HigherVote(vote),
        }
    }
}

impl From<AppendReply> for AppendResult<TypeConfig> {
    fn from(reply: AppendReply) -> Self {
        match reply {
            AppendReply::Accepted(log_id) => Ok(log_id),
            AppendReply::Conflict { log_id, hint } => Err(AppendError::Conflict {
                log_id,
                hint: hint.map(ConflictHint::new),
            }),
            AppendReply::HigherVote(vote) => Err(AppendError::HigherVote(vote)),
        }
    }
}
