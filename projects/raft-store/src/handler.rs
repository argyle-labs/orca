use crate::protocol::{LeaderOp, NodeStatus, RaftRequest, RaftResponse};
use crate::state_machine::StateMachine;
use crate::transport::{CALL_TIMEOUT, Conn, RaftTransport};
use crate::types::{
    LogId, NodeId, Raft, RaftSnapshot, SnapshotFile, SnapshotMeta, TypeConfig, Vote,
};
use anyhow::Context;
use openraft::async_runtime::WatchReceiver;
use openraft::raft::SnapshotResponse;
use openraft::{BasicNode, ReadPolicy};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

const LEADER_ATTEMPTS: u32 = 40;
const LEADER_BACKOFF: Duration = Duration::from_millis(25);

#[derive(Debug)]
struct SnapshotUpload {
    transfer: u64,
    file: tokio::fs::File,
    written: u64,
}

pub(crate) struct RaftHandler {
    pub(crate) raft: Raft,
    state: StateMachine,
    transport: RaftTransport,
    incoming_path: PathBuf,
    incoming: Mutex<Option<SnapshotUpload>>,
    leader: Mutex<Option<(String, Conn)>>,
}

impl RaftHandler {
    pub(crate) fn new(
        raft: Raft,
        state: StateMachine,
        transport: RaftTransport,
        incoming_path: PathBuf,
    ) -> Self {
        Self {
            raft,
            state,
            transport,
            incoming_path,
            incoming: Mutex::new(None),
            leader: Mutex::new(None),
        }
    }

    pub(crate) async fn handle(&self, request: RaftRequest) -> RaftResponse {
        self.dispatch(request)
            .await
            .unwrap_or_else(|error| RaftResponse::Failed(format!("{error:#}")))
    }

    async fn dispatch(&self, request: RaftRequest) -> anyhow::Result<RaftResponse> {
        Ok(match request {
            RaftRequest::Append(rpc) => {
                RaftResponse::Appended(self.raft.append_entries(rpc).await?.into())
            }
            RaftRequest::Vote(rpc) => RaftResponse::Voted(self.raft.vote(rpc).await?),
            RaftRequest::PreVote(rpc) => RaftResponse::Voted(self.raft.pre_vote(rpc).await?),
            RaftRequest::SnapshotChunk {
                transfer,
                offset,
                bytes,
            } => {
                self.receive_chunk(transfer, offset, &bytes).await?;
                RaftResponse::Done
            }
            RaftRequest::SnapshotDone {
                transfer,
                vote,
                meta,
            } => RaftResponse::Installed(self.install(transfer, vote, meta).await?),
            RaftRequest::Lead(op) => self.lead(op).await?,
            RaftRequest::AtLeader(op) => self.at_leader(op).await?,
            RaftRequest::Read(key) => RaftResponse::Value(self.state.read(&key).await?),
            RaftRequest::Initialize(members) => {
                self.initialize(members).await?;
                RaftResponse::Done
            }
            RaftRequest::Status => RaftResponse::Status(self.status()),
        })
    }

    fn leader_addr(&self) -> anyhow::Result<Option<String>> {
        match self.raft.as_leader() {
            Ok(_) => Ok(None),
            Err(forward) => forward
                .leader_node
                .map(|node| Some(node.addr))
                .context("no leader elected"),
        }
    }

    async fn forward(&self, addr: String, op: LeaderOp) -> anyhow::Result<RaftResponse> {
        let mut leader = self.leader.lock().await;
        if leader.as_ref().is_none_or(|(known, _)| *known != addr) {
            let conn = self.transport.connect(&addr);
            *leader = Some((addr, conn));
        }
        let (_, conn) = leader.as_mut().context("leader connection missing")?;
        let response = conn.call(RaftRequest::AtLeader(op)).await;
        drop(leader);
        let response = response?;
        if let RaftResponse::Failed(error) = response {
            anyhow::bail!(error);
        }
        Ok(response)
    }

    async fn lead_once(&self, op: LeaderOp) -> anyhow::Result<RaftResponse> {
        match self.leader_addr()? {
            None => tokio::time::timeout(CALL_TIMEOUT, self.at_leader(op))
                .await
                .map_err(|_| anyhow::anyhow!("leader op timed out after {CALL_TIMEOUT:?}"))?,
            Some(addr) => self.forward(addr, op).await,
        }
    }

    async fn lead(&self, op: LeaderOp) -> anyhow::Result<RaftResponse> {
        let mut attempts = 1;
        loop {
            match self.lead_once(op.clone()).await {
                Err(error) if attempts < LEADER_ATTEMPTS => {
                    tracing::debug!(error = %format!("{error:#}"), attempts, "[raft] leader changed; retrying");
                    attempts += 1;
                    tokio::time::sleep(LEADER_BACKOFF).await;
                }
                result => return result,
            }
        }
    }

    async fn at_leader(&self, op: LeaderOp) -> anyhow::Result<RaftResponse> {
        Ok(match op {
            LeaderOp::Write(command) => {
                RaftResponse::Written(self.raft.client_write(command).await?.data)
            }
            LeaderOp::Read(key) => {
                self.raft.ensure_linearizable(ReadPolicy::ReadIndex).await?;
                RaftResponse::Value(self.state.read(&key).await?)
            }
            LeaderOp::AddLearner { id, addr } => {
                self.raft
                    .add_learner(id, BasicNode::new(addr), true)
                    .await?;
                RaftResponse::Done
            }
            LeaderOp::ChangeMembership(voters) => {
                self.raft.change_membership(voters, false).await?;
                RaftResponse::Done
            }
        })
    }

    async fn initialize(&self, members: BTreeMap<NodeId, String>) -> anyhow::Result<()> {
        let nodes: BTreeMap<NodeId, BasicNode> = members
            .into_iter()
            .map(|(id, addr)| (id, BasicNode::new(addr)))
            .collect();
        self.raft.initialize(nodes).await?;
        Ok(())
    }

    async fn receive_chunk(&self, transfer: u64, offset: u64, bytes: &[u8]) -> anyhow::Result<()> {
        let mut slot = self.incoming.lock().await;
        if offset == 0 {
            *slot = Some(SnapshotUpload {
                transfer,
                file: tokio::fs::File::create(&self.incoming_path).await?,
                written: 0,
            });
        }
        let incoming = slot
            .as_mut()
            .filter(|incoming| incoming.transfer == transfer && incoming.written == offset)
            .context("snapshot chunk out of order")?;
        incoming.file.write_all(bytes).await?;
        incoming.written += u64::try_from(bytes.len())?;
        drop(slot);
        Ok(())
    }

    async fn install(
        &self,
        transfer: u64,
        vote: Vote,
        meta: SnapshotMeta,
    ) -> anyhow::Result<SnapshotResponse<TypeConfig>> {
        let incoming = self
            .incoming
            .lock()
            .await
            .take()
            .filter(|incoming| incoming.transfer == transfer)
            .context("unknown snapshot transfer")?;
        incoming.file.sync_all().await?;
        drop(incoming);
        let snapshot = RaftSnapshot {
            meta,
            snapshot: SnapshotFile(self.incoming_path.clone()),
        };
        Ok(self.raft.install_full_snapshot(vote, snapshot).await?)
    }

    pub(crate) fn status(&self) -> NodeStatus {
        let index = |log_id: Option<&LogId>| log_id.map(LogId::index);
        let metrics = self.raft.metrics();
        let watched = metrics.borrow_watched();
        let (id, term, leader) = (watched.id, watched.current_term, watched.current_leader);
        let applied = index(watched.last_applied.as_ref());
        let snapshot = index(watched.snapshot.as_ref());
        let purged = index(watched.purged.as_ref());
        drop(watched);
        NodeStatus {
            id,
            term,
            leader,
            applied,
            snapshot,
            purged,
            voters: self.raft.voter_ids().collect(),
            learners: self.raft.learner_ids().collect(),
        }
    }
}

impl fmt::Debug for RaftHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RaftHandler")
            .field("incoming_path", &self.incoming_path)
            .finish_non_exhaustive()
    }
}
