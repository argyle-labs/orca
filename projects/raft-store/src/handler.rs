use crate::node::NodeConfig;
use crate::protocol::{LeaderOp, NodeStatus, RaftRequest, RaftResponse};
use crate::state_machine::StateMachine;
use crate::transport::{CALL_TIMEOUT, Conn, RaftTransport};
use crate::types::{
    LogId, MeshNode, NodeId, Raft, RaftSnapshot, SnapshotFile, SnapshotMeta, SnapshotTable,
    TypeConfig, Unavailable, Vote,
};
use anyhow::Context;
use openraft::ReadPolicy;
use openraft::async_runtime::WatchReceiver;
use openraft::raft::{AppendEntriesRequest, SnapshotResponse, VoteRequest};
use openraft::vote::RaftLeaderId;
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

const LEADER_ATTEMPTS: u32 = 40;
const LEADER_BACKOFF: Duration = Duration::from_millis(25);
const STALE_UPLOAD: Duration = CALL_TIMEOUT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Caller {
    Node,
    Operator,
    Peer(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeerAccess {
    Anyone,
    Participant,
    Voter,
    VoterClaiming(NodeId),
    LeaderClaiming(NodeId),
    Leader,
    Node,
}

impl PeerAccess {
    fn required(request: &RaftRequest) -> Self {
        match request {
            RaftRequest::Status => Self::Anyone,
            RaftRequest::Read(_)
            | RaftRequest::Lead(
                LeaderOp::Write(_) | LeaderOp::Read(_) | LeaderOp::Barrier | LeaderOp::Rows { .. },
            )
            | RaftRequest::AtLeader(
                LeaderOp::Write(_) | LeaderOp::Read(_) | LeaderOp::Barrier | LeaderOp::Rows { .. },
            ) => Self::Participant,
            RaftRequest::Append(AppendEntriesRequest { vote, .. })
            | RaftRequest::Vote(VoteRequest { vote, .. })
            | RaftRequest::PreVote(VoteRequest { vote, .. }) => {
                Self::VoterClaiming(*vote.leader_id().node_id())
            }
            RaftRequest::Initialize(_) => Self::Node,
            RaftRequest::Lead(LeaderOp::AddLearner { .. } | LeaderOp::ChangeMembership(_))
            | RaftRequest::AtLeader(LeaderOp::AddLearner { .. } | LeaderOp::ChangeMembership(_)) => {
                Self::Voter
            }
            RaftRequest::SnapshotChunk { .. } => Self::Leader,
            RaftRequest::SnapshotDone { vote, .. } => {
                Self::LeaderClaiming(*vote.leader_id().node_id())
            }
        }
    }
}

#[derive(Debug)]
struct SnapshotUpload {
    sender: Caller,
    transfer: u64,
    written: u64,
    touched: Instant,
}

pub(crate) struct RaftHandler {
    pub(crate) system: String,
    pub(crate) contact: std::sync::atomic::AtomicI64,
    pub(crate) raft: Raft,
    pub(crate) state: StateMachine,
    transport: RaftTransport,
    incoming_path: std::path::PathBuf,
    max_snapshot_bytes: u64,
    expected_members: BTreeMap<NodeId, String>,
    incoming: Mutex<Option<SnapshotUpload>>,
    leader: Mutex<Option<(String, Conn)>>,
}

impl RaftHandler {
    pub(crate) fn new(
        raft: Raft,
        state: StateMachine,
        transport: RaftTransport,
        config: &NodeConfig,
    ) -> Self {
        Self {
            system: config.system.clone(),
            contact: std::sync::atomic::AtomicI64::new(0),
            raft,
            state,
            transport,
            incoming_path: config.dir.join("incoming.db"),
            max_snapshot_bytes: config.max_snapshot_bytes,
            expected_members: config.expected_members.clone(),
            incoming: Mutex::new(None),
            leader: Mutex::new(None),
        }
    }

    pub(crate) async fn handle(&self, caller: &Caller, request: RaftRequest) -> RaftResponse {
        let handled = match self.authorize(caller, &request) {
            Ok(()) => self.dispatch(caller, request).await,
            Err(refused) => Err(refused),
        };
        handled.unwrap_or_else(|error| match error.downcast::<Unavailable>() {
            Ok(unavailable) => RaftResponse::Unavailable(unavailable),
            Err(error) => RaftResponse::Failed(format!("{error:#}")),
        })
    }

    fn authorize(&self, caller: &Caller, request: &RaftRequest) -> anyhow::Result<()> {
        let access = PeerAccess::required(request);
        let system = match caller {
            Caller::Node => return Ok(()),
            Caller::Operator => {
                anyhow::ensure!(
                    matches!(access, PeerAccess::Anyone | PeerAccess::Participant)
                        && !matches!(request, RaftRequest::AtLeader(_)),
                    "the operator lacks {access:?} access"
                );
                return Ok(());
            }
            Caller::Peer(system) => system,
        };
        let metrics = self.raft.metrics();
        let watched = metrics.borrow_watched();
        let membership = watched.membership_config.membership();
        let is = |id: &NodeId| {
            membership
                .get_node(id)
                .is_some_and(|node| node.system == *system)
        };
        let expected = |id: &NodeId| self.expected_members.get(id) == Some(system);
        let allowed = if membership.nodes().next().is_none() {
            match access {
                PeerAccess::Node | PeerAccess::Voter => false,
                PeerAccess::VoterClaiming(claimed) | PeerAccess::LeaderClaiming(claimed) => {
                    expected(&claimed)
                }
                PeerAccess::Anyone | PeerAccess::Participant | PeerAccess::Leader => self
                    .expected_members
                    .values()
                    .any(|member| member == system),
            }
        } else {
            match access {
                PeerAccess::Anyone => true,
                PeerAccess::Participant => membership.nodes().any(|(id, _)| is(id)),
                PeerAccess::Voter => membership.voter_ids().any(|id| is(&id)),
                PeerAccess::VoterClaiming(claimed) if membership.get_node(&claimed).is_none() => {
                    expected(&claimed)
                }
                PeerAccess::VoterClaiming(claimed) | PeerAccess::LeaderClaiming(claimed) => {
                    membership.voter_ids().any(|voter| voter == claimed) && is(&claimed)
                }
                PeerAccess::Leader => watched.current_leader.as_ref().is_some_and(is),
                PeerAccess::Node => false,
            }
        };
        drop(watched);
        anyhow::ensure!(allowed, "peer {system} lacks {access:?} access");
        Ok(())
    }

    async fn dispatch(
        &self,
        caller: &Caller,
        request: RaftRequest,
    ) -> anyhow::Result<RaftResponse> {
        Ok(match request {
            RaftRequest::Append(rpc) => {
                self.contact.store(
                    utils::time::now_millis_since_epoch(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                RaftResponse::Appended(self.raft.append_entries(rpc).await?.into())
            }
            RaftRequest::Vote(rpc) => RaftResponse::Voted(self.raft.vote(rpc).await?),
            RaftRequest::PreVote(rpc) => RaftResponse::Voted(self.raft.pre_vote(rpc).await?),
            RaftRequest::SnapshotChunk {
                transfer,
                offset,
                bytes,
            } => {
                self.receive_chunk(caller, transfer, offset, &bytes).await?;
                RaftResponse::Done
            }
            RaftRequest::SnapshotDone {
                transfer,
                vote,
                meta,
            } => RaftResponse::Installed(self.install(caller, transfer, vote, meta).await?),
            RaftRequest::Lead(LeaderOp::Write(mut command)) => {
                command.request.via = crate::store::node_id(&self.system);
                command.request.owner = Self::owner_of(caller);
                self.lead(LeaderOp::Write(command)).await?
            }
            RaftRequest::Lead(op) => self.lead(op).await?,
            RaftRequest::AtLeader(LeaderOp::Write(command))
                if *caller != Caller::Node && command.request.via != Self::owner_of(caller) =>
            {
                anyhow::bail!(
                    "client {} is not owned by the caller",
                    command.request.client
                )
            }
            RaftRequest::AtLeader(op) => self.at_leader(op).await?,
            RaftRequest::Read(key) => RaftResponse::Value(self.state.read(&key).await?),
            RaftRequest::Initialize(members) => {
                self.initialize(members).await?;
                RaftResponse::Done
            }
            RaftRequest::Status => RaftResponse::Status(self.status()),
        })
    }

    fn owner_of(caller: &Caller) -> u64 {
        match caller {
            Caller::Node => 0,
            Caller::Operator => 1,
            Caller::Peer(system) => crate::store::node_id(system),
        }
    }

    fn leader_node(&self) -> anyhow::Result<Option<MeshNode>> {
        match self.raft.as_leader() {
            Ok(_) => Ok(None),
            Err(forward) => forward
                .leader_node
                .map(Some)
                .ok_or_else(|| Unavailable::new("no leader elected").into()),
        }
    }

    async fn forward(&self, node: MeshNode, op: LeaderOp) -> anyhow::Result<RaftResponse> {
        let mut leader = self.leader.lock().await;
        if leader.as_ref().is_none_or(|(known, _)| *known != node.addr) {
            let conn = self.transport.connect_to(&node.addr, &node.system);
            *leader = Some((node.addr, conn));
        }
        let (_, conn) = leader.as_mut().context("leader connection missing")?;
        let response = conn.call(RaftRequest::AtLeader(op)).await;
        drop(leader);
        let response =
            response.map_err(|error| Unavailable::new(format!("leader unreachable: {error:#}")))?;
        if let RaftResponse::Failed(error) = response {
            anyhow::bail!(error);
        }
        Ok(response)
    }

    async fn lead_once(&self, op: LeaderOp, deadline: Instant) -> anyhow::Result<RaftResponse> {
        let attempt = async {
            match self.leader_node()? {
                None => self.at_leader(op).await,
                Some(node) => self.forward(node, op).await,
            }
        };
        tokio::time::timeout_at(deadline, attempt)
            .await
            .map_err(|_| Unavailable::new(format!("no quorum committed within {CALL_TIMEOUT:?}")))?
    }

    async fn lead(&self, op: LeaderOp) -> anyhow::Result<RaftResponse> {
        let deadline = Instant::now() + CALL_TIMEOUT;
        let mut attempts = 1;
        loop {
            match self.lead_once(op.clone(), deadline).await {
                Err(error) if attempts < LEADER_ATTEMPTS && Instant::now() < deadline => {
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
                self.state.validate(&command).await?;
                RaftResponse::Written(self.raft.client_write(command).await?.data)
            }
            LeaderOp::Read(key) => {
                self.raft.ensure_linearizable(ReadPolicy::ReadIndex).await?;
                RaftResponse::Value(self.state.read(&key).await?)
            }
            LeaderOp::Rows { table, matching } => {
                self.raft.ensure_linearizable(ReadPolicy::ReadIndex).await?;
                RaftResponse::Rows(self.state.rows(&table, &matching).await?)
            }
            LeaderOp::Barrier => RaftResponse::Index(
                self.raft
                    .ensure_linearizable(ReadPolicy::ReadIndex)
                    .await?
                    .index(),
            ),
            LeaderOp::AddLearner { id, node } => {
                self.raft.add_learner(id, node, true).await?;
                RaftResponse::Done
            }
            LeaderOp::ChangeMembership(voters) => {
                self.raft.change_membership(voters, false).await?;
                RaftResponse::Done
            }
        })
    }

    async fn initialize(&self, members: BTreeMap<NodeId, MeshNode>) -> anyhow::Result<()> {
        self.raft.initialize(members).await?;
        Ok(())
    }

    async fn receive_chunk(
        &self,
        sender: &Caller,
        transfer: u64,
        offset: u64,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        let mut slot = self.incoming.lock().await;
        if offset == 0 {
            anyhow::ensure!(
                slot.as_ref()
                    .is_none_or(|active| active.sender == *sender
                        || active.touched.elapsed() >= STALE_UPLOAD),
                "another peer's snapshot upload is in progress"
            );
            *slot = Some(SnapshotUpload {
                sender: sender.clone(),
                transfer,
                written: 0,
                touched: Instant::now(),
            });
        }
        let batches: Vec<SnapshotTable> =
            serde_json::from_slice(bytes).context("snapshot chunk is not a row batch")?;
        let incoming = slot
            .as_mut()
            .filter(|incoming| {
                incoming.sender == *sender
                    && incoming.transfer == transfer
                    && incoming.written == offset
            })
            .context("snapshot chunk out of order")?;
        if offset == 0 {
            self.state.stage_begin(&self.incoming_path).await?;
        }
        for batch in &batches {
            self.state.stage_rows(&self.incoming_path, batch).await?;
        }
        if std::fs::metadata(&self.incoming_path)?.len() > self.max_snapshot_bytes {
            *slot = None;
            std::fs::remove_file(&self.incoming_path)?;
            anyhow::bail!("snapshot exceeds {} bytes", self.max_snapshot_bytes);
        }
        incoming.written += u64::try_from(bytes.len())?;
        incoming.touched = Instant::now();
        drop(slot);
        Ok(())
    }

    async fn install(
        &self,
        sender: &Caller,
        transfer: u64,
        vote: Vote,
        meta: SnapshotMeta,
    ) -> anyhow::Result<SnapshotResponse<TypeConfig>> {
        self.incoming
            .lock()
            .await
            .take_if(|incoming| incoming.sender == *sender && incoming.transfer == transfer)
            .context("unknown snapshot transfer")?;
        let snapshot = RaftSnapshot {
            meta,
            snapshot: SnapshotFile(self.incoming_path.clone()),
        };
        Ok(self.raft.install_full_snapshot(vote, snapshot).await?)
    }

    pub(crate) async fn verify_member(&self, id: NodeId, node: &MeshNode) -> anyhow::Result<()> {
        anyhow::ensure!(
            id == crate::store::node_id(&node.system),
            "node {id} does not derive from system {}",
            node.system
        );
        let presented = self.transport.connect(&node.addr).server_system().await?;
        anyhow::ensure!(
            presented == node.system,
            "{} presents the mesh certificate of {presented}, not {}",
            node.addr,
            node.system
        );
        Ok(())
    }

    pub(crate) fn raft_id(&self) -> NodeId {
        self.raft.metrics().borrow_watched().id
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
        f.debug_struct("RaftHandler").finish_non_exhaustive()
    }
}
