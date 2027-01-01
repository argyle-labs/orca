use crate::node::NodeConfig;
use crate::protocol::{LeaderOp, NodeStatus, RaftRequest, RaftResponse};
use crate::state_machine::StateMachine;
use crate::transport::{CALL_TIMEOUT, Conn, RaftTransport};
use crate::types::{
    LogId, MeshNode, NodeId, Raft, RaftSnapshot, SnapshotFile, SnapshotMeta, SnapshotTable,
    StoreCommand, TypeConfig, Unavailable, Vote,
};
use anyhow::Context;
use db::consistent::RowOp;
use openraft::ReadPolicy;
use openraft::async_runtime::WatchReceiver;
use openraft::raft::{AppendEntriesRequest, SnapshotResponse, VoteRequest};
use openraft::vote::RaftLeaderId;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;
use utils::sync::LockExt;

const LEADER_ATTEMPTS: u32 = 40;
const LEADER_BACKOFF: Duration = Duration::from_millis(25);
const STALE_UPLOAD: Duration = CALL_TIMEOUT;
const MAX_OPS: usize = 256;
const MAX_CELLS: usize = 64;
const MAX_COMMAND_BYTES: usize = 8 << 20;
const WRITE_BURST: u64 = 2_000;
const WRITERS_TRACKED: usize = 1_024;

fn proposes_a_prune(command: &StoreCommand) -> bool {
    command.ops.iter().any(|op| {
        matches!(
            op.op,
            RowOp::PruneExpired { .. } | RowOp::PruneTombstones { .. }
        )
    })
}

fn within_caps(command: &StoreCommand) -> anyhow::Result<()> {
    anyhow::ensure!(
        command.ops.len() <= MAX_OPS,
        "a write carries {} ops, more than {MAX_OPS}",
        command.ops.len()
    );
    let widest = command
        .ops
        .iter()
        .flat_map(|op| match &op.op {
            RowOp::Upsert { row } | RowOp::InsertUnique { row } => vec![row.len()],
            RowOp::Update { set, .. } => vec![set.len()],
            RowOp::CompareDelete { expected, .. } => vec![expected.len()],
            RowOp::Delete { .. }
            | RowOp::SealedDelete { .. }
            | RowOp::PruneExpired { .. }
            | RowOp::PruneTombstones { .. } => Vec::new(),
            RowOp::Import { rows } => rows.iter().map(Vec::len).collect(),
        })
        .max()
        .unwrap_or(0);
    anyhow::ensure!(
        widest <= MAX_CELLS,
        "a write row carries {widest} cells, more than {MAX_CELLS}"
    );
    let bytes = serde_json::to_vec(command)?.len();
    anyhow::ensure!(
        bytes <= MAX_COMMAND_BYTES,
        "a write is {bytes} bytes, more than {MAX_COMMAND_BYTES}"
    );
    Ok(())
}

type WriteSource = (u64, u64);
type WriteBucket = (u64, Instant);

#[derive(Debug, Default)]
struct WriteLimiter(std::sync::Mutex<HashMap<WriteSource, WriteBucket>>);

impl WriteLimiter {
    fn admit(&self, writer: WriteSource) -> Result<(), Unavailable> {
        let mut buckets = self.0.locked();
        let now = Instant::now();
        if buckets.len() >= WRITERS_TRACKED {
            buckets.retain(|_, (_, at)| now.duration_since(*at) < Duration::from_secs(2));
        }
        let (tokens, at) = buckets.entry(writer).or_insert((WRITE_BURST, now));
        let refill = u64::try_from(now.duration_since(*at).as_millis()).unwrap_or(u64::MAX);
        *tokens = tokens.saturating_add(refill).min(WRITE_BURST);
        *at = now;
        let admitted = *tokens > 0;
        *tokens = tokens.saturating_sub(1);
        drop(buckets);
        if admitted {
            Ok(())
        } else {
            Err(Unavailable::new("write rate limit reached"))
        }
    }
}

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
    Local,
    Node,
}

impl PeerAccess {
    fn reading(state: &StateMachine, table: &str) -> Self {
        if state.node_only_read(table) {
            Self::Node
        } else {
            Self::Local
        }
    }

    fn required(state: &StateMachine, request: &RaftRequest) -> Self {
        match request {
            RaftRequest::Status => Self::Anyone,
            RaftRequest::Read(key) | RaftRequest::ReadLinearizable(key) => {
                Self::reading(state, &key.table)
            }
            RaftRequest::Rows { table, .. } => Self::reading(state, table),
            RaftRequest::Lead(LeaderOp::Write(_) | LeaderOp::Barrier)
            | RaftRequest::AtLeader(LeaderOp::Write(_) | LeaderOp::Barrier) => Self::Participant,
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
struct Refused(String);

impl Refused {
    fn invalid(error: &anyhow::Error) -> anyhow::Error {
        Self(format!("invalid write: {error}")).into()
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "refused: {}", self.0)
    }
}

impl std::error::Error for Refused {}

#[derive(Debug)]
struct SnapshotUpload {
    sender: Caller,
    transfer: u64,
    vote: Vote,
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
    expected_voters: std::sync::Mutex<BTreeMap<NodeId, String>>,
    incoming: Mutex<Option<SnapshotUpload>>,
    leader: Mutex<Option<(String, Conn)>>,
    writes: WriteLimiter,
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
            expected_voters: std::sync::Mutex::new(config.expected_members.clone()),
            incoming: Mutex::new(None),
            leader: Mutex::new(None),
            writes: WriteLimiter::default(),
        }
    }

    pub(crate) async fn handle(&self, caller: &Caller, request: RaftRequest) -> RaftResponse {
        let handled = match self.authorize(caller, &request) {
            Ok(()) => self.dispatch(caller, request).await,
            Err(refused) => Err(refused),
        };
        handled.unwrap_or_else(|error| match error.downcast::<Unavailable>() {
            Ok(unavailable) => RaftResponse::Unavailable(unavailable),
            Err(error) => RaftResponse::Failed(Self::reported(caller, &error)),
        })
    }

    fn reported(caller: &Caller, error: &anyhow::Error) -> String {
        match (caller, error.downcast_ref::<Refused>()) {
            (Caller::Peer(_), Some(refused)) => refused.to_string(),
            (Caller::Peer(system), None) => {
                tracing::debug!(error = %format!("{error:#}"), %system, "[raft] peer request failed");
                "request failed".to_owned()
            }
            (Caller::Node | Caller::Operator, _) => format!("{error:#}"),
        }
    }

    fn authorize(&self, caller: &Caller, request: &RaftRequest) -> anyhow::Result<()> {
        let access = PeerAccess::required(&self.state, request);
        let system = match caller {
            Caller::Node => return Ok(()),
            Caller::Operator => {
                anyhow::ensure!(
                    matches!(
                        access,
                        PeerAccess::Anyone | PeerAccess::Participant | PeerAccess::Local
                    ) && !matches!(request, RaftRequest::AtLeader(_)),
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
        let expected_voters = self.expected_voters.locked().clone();
        let expected = |id: &NodeId| expected_voters.get(id) == Some(system);
        let allowed = if membership.nodes().next().is_none() {
            match access {
                PeerAccess::Node | PeerAccess::Local | PeerAccess::Voter => false,
                PeerAccess::VoterClaiming(claimed) | PeerAccess::LeaderClaiming(claimed) => {
                    expected(&claimed)
                }
                PeerAccess::Anyone | PeerAccess::Participant | PeerAccess::Leader => {
                    expected_voters.values().any(|voter| voter == system)
                }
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
                PeerAccess::Local | PeerAccess::Node => false,
            }
        };
        drop(watched);
        if allowed {
            Ok(())
        } else {
            Err(Refused(format!("peer {system} lacks {access:?} access")).into())
        }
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
                return Err(Refused(format!(
                    "client {} is not owned by the caller",
                    command.request.client
                ))
                .into());
            }
            RaftRequest::AtLeader(op) => self.at_leader(op).await?,
            RaftRequest::Read(key) => RaftResponse::Value(self.state.read(&key).await?),
            RaftRequest::ReadLinearizable(key) => {
                self.reach_leader_commit().await?;
                RaftResponse::Value(self.state.read(&key).await?)
            }
            RaftRequest::Rows { table, matching } => {
                self.reach_leader_commit().await?;
                RaftResponse::Rows(self.state.rows(&table, &matching).await?)
            }
            RaftRequest::Initialize(members) => {
                self.initialize(members).await?;
                RaftResponse::Done
            }
            RaftRequest::Status => RaftResponse::Status(self.status()),
        })
    }

    fn proposed_here(&self, command: &StoreCommand) -> bool {
        command.request.via == crate::store::node_id(&self.system)
            && command.request.owner == Self::owner_of(&Caller::Node)
    }

    fn owner_of(caller: &Caller) -> u64 {
        match caller {
            Caller::Node => 0,
            Caller::Operator => 1,
            Caller::Peer(system) => crate::store::node_id(system),
        }
    }

    async fn reach_leader_commit(&self) -> anyhow::Result<()> {
        let index = self
            .lead(LeaderOp::Barrier)
            .await?
            .expect(crate::protocol::index)?;
        self.raft
            .wait(Some(CALL_TIMEOUT))
            .applied_index_at_least(Some(index), "applied")
            .await?;
        Ok(())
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
        let response = response.map_err(|error| {
            tracing::debug!(error = %format!("{error:#}"), "[raft] leader unreachable");
            Unavailable::new("leader unreachable")
        })?;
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
                within_caps(&command).map_err(|error| Refused::invalid(&error))?;
                if proposes_a_prune(&command) && !self.proposed_here(&command) {
                    return Err(Refused("only the leader may propose a prune".to_owned()).into());
                }
                self.writes
                    .admit((command.request.via, command.request.owner))?;
                self.state
                    .validate(&command)
                    .await
                    .map_err(|error| Refused::invalid(&error))?;
                RaftResponse::Written(
                    self.raft
                        .client_write(command)
                        .await
                        .map_err(|error| match error.forward_to_leader() {
                            Some(forward) if forward.leader_id.is_none() => {
                                anyhow::Error::from(Unavailable::new("no leader elected"))
                            }
                            Some(_) | None => error.into(),
                        })?
                        .data,
                )
            }
            LeaderOp::Barrier => RaftResponse::Index(
                self.raft
                    .ensure_linearizable(ReadPolicy::ReadIndex)
                    .await?
                    .index(),
            ),
            LeaderOp::AddLearner { id, node } => {
                self.raft.add_learner(id, node, false).await?;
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
                vote: self.raft.metrics().borrow_watched().vote,
                written: 0,
                touched: Instant::now(),
            });
        }
        let in_order = slot.as_ref().is_some_and(|incoming| {
            incoming.sender == *sender
                && incoming.transfer == transfer
                && incoming.written == offset
        });
        anyhow::ensure!(in_order, "snapshot chunk out of order");
        let staged = self.stage(offset, bytes).await;
        match (staged, slot.as_mut()) {
            (Ok(()), Some(incoming)) => {
                incoming.written += u64::try_from(bytes.len())?;
                incoming.touched = Instant::now();
                drop(slot);
                Ok(())
            }
            (staged, _) => {
                *slot = None;
                drop(slot);
                self.discard_incoming()?;
                staged
            }
        }
    }

    async fn stage(&self, offset: u64, bytes: &[u8]) -> anyhow::Result<()> {
        let batches: Vec<SnapshotTable> =
            serde_json::from_slice(bytes).context("snapshot chunk is not a row batch")?;
        if offset == 0 {
            self.state.stage_begin(&self.incoming_path).await?;
        }
        for batch in &batches {
            self.state.stage_rows(&self.incoming_path, batch).await?;
        }
        anyhow::ensure!(
            std::fs::metadata(&self.incoming_path)?.len() <= self.max_snapshot_bytes,
            "snapshot exceeds {} bytes",
            self.max_snapshot_bytes
        );
        Ok(())
    }

    fn discard_incoming(&self) -> anyhow::Result<()> {
        match std::fs::remove_file(&self.incoming_path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            Ok(()) | Err(_) => Ok(()),
        }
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
            .take_if(|incoming| {
                incoming.sender == *sender && incoming.transfer == transfer && incoming.vote == vote
            })
            .context("unknown snapshot transfer")?;
        let snapshot = RaftSnapshot {
            meta,
            snapshot: SnapshotFile(self.incoming_path.clone()),
        };
        let installed = self.raft.install_full_snapshot(vote, snapshot).await;
        if installed.is_err() {
            self.discard_incoming()?;
        }
        Ok(installed?)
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

    pub(crate) fn expect_voters(&self, voters: &BTreeMap<NodeId, MeshNode>) {
        *self.expected_voters.locked() = voters
            .iter()
            .map(|(id, node)| (*id, node.system.clone()))
            .collect();
    }

    pub(crate) fn raft_id(&self) -> NodeId {
        self.raft.metrics().borrow_watched().id
    }

    pub(crate) fn caught_up(&self, learner: NodeId) -> bool {
        let metrics = self.raft.metrics();
        let watched = metrics.borrow_watched();
        let matched = watched
            .replication
            .as_ref()
            .and_then(|replication| replication.get(&learner))
            .and_then(|log_id| log_id.as_ref().map(LogId::index));
        promotable(
            matched,
            watched.cluster_committed.as_ref().map(LogId::index),
        )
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

pub(crate) const PROMOTION_LAG: u64 = 64;

pub(crate) fn promotable(matched: Option<u64>, committed: Option<u64>) -> bool {
    matched.is_some_and(|matched| matched + PROMOTION_LAG >= committed.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RequestId;
    use db::consistent::{Cell, TableOp};

    fn command(ops: usize, cells: usize) -> StoreCommand {
        StoreCommand {
            request: RequestId {
                via: 0,
                owner: 0,
                client: 1,
                serial: 1,
            },
            ops: (0..ops)
                .map(|_| TableOp {
                    table: "probe_entries".to_owned(),
                    op: RowOp::Upsert {
                        row: vec![Cell::Null; cells],
                    },
                })
                .collect(),
        }
    }

    #[test]
    fn a_write_past_its_caps_is_refused() {
        assert!(within_caps(&command(MAX_OPS, MAX_CELLS)).is_ok());
        assert!(within_caps(&command(MAX_OPS + 1, 2)).is_err());
        assert!(within_caps(&command(1, MAX_CELLS + 1)).is_err());
    }

    #[test]
    fn a_writer_past_its_burst_is_held_back_alone() {
        let limiter = WriteLimiter::default();
        let flooded = (1..=WRITE_BURST * 2)
            .map(|_| limiter.admit((1, 1)))
            .any(|admitted| admitted.is_err());
        assert!(flooded);
        assert!(limiter.admit((2, 1)).is_ok());
    }
}
