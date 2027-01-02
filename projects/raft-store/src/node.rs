use crate::client::RaftClient;
use crate::handler::RaftHandler;
use crate::log_store::LogStore;
use crate::network::Network;
use crate::protocol::NodeStatus;
use crate::state_machine::StateMachine;
use crate::transport::{RaftTransport, Serving};
use crate::types::{MeshNode, NodeId, Raft};
use db::consistent::{ConsistentTables, RowKey};
use db::table::TableRow;
use openraft::{Config, SnapshotPolicy};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub type Opener = Arc<dyn Fn() -> anyhow::Result<rusqlite::Connection> + Send + Sync>;

fn plain(path: PathBuf) -> Opener {
    Arc::new(move || {
        db::refuse_live_path(&path)?;
        Ok(rusqlite::Connection::open(&path)?)
    })
}

#[derive(Clone)]
pub struct NodeConfig {
    pub id: NodeId,
    pub addr: String,
    pub system: String,
    pub dir: PathBuf,
    pub db: Opener,
    pub schema: &'static str,
    pub snapshot_every: u64,
    pub keep_logs: u64,
    pub max_sessions: u32,
    pub max_snapshot_bytes: u64,
    pub expected_members: BTreeMap<NodeId, String>,
    pub tables: ConsistentTables,
    pub operator_socket: Option<PathBuf>,
}

impl std::fmt::Debug for NodeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeConfig")
            .field("id", &self.id)
            .field("addr", &self.addr)
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl NodeConfig {
    #[must_use]
    pub fn new(id: NodeId, addr: String, dir: PathBuf) -> Self {
        Self {
            id,
            system: addr.clone(),
            addr,
            db: plain(dir.join("state.db")),
            dir,
            schema: "",
            snapshot_every: 10_000,
            keep_logs: 1_000,
            max_sessions: 4_096,
            max_snapshot_bytes: 1 << 30,
            expected_members: BTreeMap::new(),
            tables: ConsistentTables::default(),
            operator_socket: None,
        }
    }

    #[must_use]
    pub fn with_tables(mut self, tables: ConsistentTables) -> Self {
        self.tables = tables;
        self
    }

    #[must_use]
    pub fn with_operator_socket(mut self, socket: PathBuf) -> Self {
        self.operator_socket = Some(socket);
        self
    }

    #[must_use]
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = system.into();
        self
    }

    #[must_use]
    pub fn with_db(mut self, db: Opener) -> Self {
        self.db = db;
        self
    }

    #[must_use]
    pub fn with_probe(mut self) -> Self {
        self.tables = ConsistentTables::default()
            .with(&crate::probe::PROBE)
            .with(&crate::probe::SECRET_PROBE);
        self.schema = crate::probe::SCHEMA;
        self
    }

    #[must_use]
    pub const fn with_compaction(mut self, snapshot_every: u64, keep_logs: u64) -> Self {
        self.snapshot_every = snapshot_every;
        self.keep_logs = keep_logs;
        self
    }

    #[must_use]
    pub const fn with_limits(mut self, max_sessions: u32, max_snapshot_bytes: u64) -> Self {
        self.max_sessions = max_sessions;
        self.max_snapshot_bytes = max_snapshot_bytes;
        self
    }

    #[must_use]
    pub fn with_expected_members(
        mut self,
        members: impl IntoIterator<Item = (NodeId, String)>,
    ) -> Self {
        self.expected_members = members.into_iter().collect();
        self
    }

    fn raft_config(&self) -> anyhow::Result<Config> {
        Ok(Config {
            cluster_name: "orca".to_owned(),
            heartbeat_interval: 100,
            election_timeout_min: 300,
            election_timeout_max: 600,
            install_snapshot_timeout: 2_000,
            snapshot_policy: SnapshotPolicy::LogsSinceLast(self.snapshot_every),
            max_in_snapshot_log_to_keep: self.keep_logs,
            ..Config::default()
        }
        .validate()?)
    }
}

#[derive(Debug)]
pub struct RaftNode {
    handler: Arc<RaftHandler>,
    serving: Serving,
    operator: Option<Serving>,
    addr: String,
}

impl RaftNode {
    pub async fn start(config: NodeConfig, transport: RaftTransport) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&config.dir)?;
        let log = LogStore::open(&config.dir.join("log.db"))?;
        (config.db)()?.execute_batch(config.schema)?;
        let state = StateMachine::open(
            &config.db,
            &config.dir,
            config.max_sessions,
            config.tables.clone(),
        )?;
        let network = Network::new(transport.clone(), config.id, state.clone());
        let raft = Raft::new(
            config.id,
            Arc::new(config.raft_config()?),
            network,
            log,
            state.clone(),
        )
        .await?;
        let handler = Arc::new(RaftHandler::new(raft, state, transport.clone(), &config));
        let (serving, addr) = transport.serve(&config.addr, Arc::clone(&handler)).await?;
        let operator = config.operator_socket.as_deref().and_then(|socket| {
            crate::operator_socket::serve(socket, Arc::clone(&handler))
                .inspect_err(|error| {
                    tracing::warn!(error = %format!("{error:#}"), "[raft] no operator socket; the CLI cannot reach this node");
                })
                .ok()
                .map(Serving::Local)
        });
        Ok(Self {
            handler,
            serving,
            operator,
            addr,
        })
    }

    #[must_use]
    pub fn addr(&self) -> &str {
        &self.addr
    }

    #[must_use]
    pub fn client(&self) -> RaftClient {
        RaftClient::local(Arc::clone(&self.handler))
    }

    #[must_use]
    pub fn status(&self) -> NodeStatus {
        self.handler.status()
    }

    pub async fn get<R: TableRow>(&self, key: &RowKey) -> anyhow::Result<Option<R>> {
        self.handler.state.get(key).await
    }

    pub(crate) fn since_contact(&self) -> Option<Duration> {
        let contact = self
            .handler
            .contact
            .load(std::sync::atomic::Ordering::Relaxed);
        let since = utils::time::now_millis_since_epoch().checked_sub(contact)?;
        (contact > 0).then(|| Duration::from_millis(u64::try_from(since).unwrap_or(0)))
    }

    pub(crate) async fn import(&self) -> anyhow::Result<Vec<db::consistent::TableOp>> {
        self.handler.state.import().await
    }

    async fn verified(&self, nodes: &BTreeMap<NodeId, MeshNode>) -> BTreeMap<NodeId, MeshNode> {
        let mut admitted = BTreeMap::new();
        for (id, node) in nodes {
            if *id == self.handler.raft_id() {
                admitted.insert(*id, node.clone());
                continue;
            }
            match self.handler.verify_member(*id, node).await {
                Ok(()) => {
                    admitted.insert(*id, node.clone());
                }
                Err(e) => tracing::warn!("[raft] member {} refused: {e:#}", node.system),
            }
        }
        admitted
    }

    pub(crate) async fn reconcile(
        &self,
        client: &RaftClient,
        members: &crate::store::Members,
    ) -> anyhow::Result<bool> {
        self.handler.expect_voters(&members.voters);
        let status = self.status();
        if status.voters.is_empty() && status.learners.is_empty() {
            if members.voters.first_key_value().map(|(id, _)| *id) == Some(self.handler.raft_id()) {
                let voters = self.verified(&members.voters).await;
                if !voters.is_empty() {
                    client.initialize(voters).await?;
                }
            }
            return Ok(false);
        }
        if status.leader != Some(status.id) {
            return Ok(false);
        }
        let known: std::collections::BTreeSet<NodeId> = status
            .voters
            .iter()
            .chain(&status.learners)
            .copied()
            .collect();
        let joining: BTreeMap<NodeId, MeshNode> = members
            .voters
            .iter()
            .chain(&members.learners)
            .filter(|(id, _)| !known.contains(id))
            .map(|(id, node)| (*id, node.clone()))
            .collect();
        let mut admitted = known.clone();
        for (id, node) in self.verified(&joining).await {
            client.add_learner(id, node).await?;
            admitted.insert(id);
        }
        let voters: std::collections::BTreeSet<NodeId> = members
            .voters
            .keys()
            .filter(|id| {
                admitted.contains(id)
                    && (status.voters.contains(id) || self.handler.caught_up(**id))
            })
            .copied()
            .collect();
        if !voters.is_empty() && voters != status.voters.iter().copied().collect() {
            client.change_membership(voters).await?;
        }
        let departed: std::collections::BTreeSet<NodeId> = status
            .learners
            .iter()
            .filter(|id| !members.learners.contains_key(id) && !members.voters.contains_key(id))
            .copied()
            .collect();
        if !departed.is_empty() {
            self.handler
                .raft
                .change_membership(openraft::ChangeMembers::RemoveNodes(departed), false)
                .await?;
        }
        Ok(true)
    }

    pub async fn snapshot(&self) -> anyhow::Result<()> {
        self.handler.raft.trigger().snapshot().await?;
        Ok(())
    }

    pub async fn wait_for_applied(&self, index: u64, timeout: Duration) -> anyhow::Result<()> {
        self.handler
            .raft
            .wait(Some(timeout))
            .applied_index_at_least(Some(index), "applied")
            .await?;
        Ok(())
    }

    pub async fn wait_for_leader(
        &self,
        timeout: Duration,
        eligible: impl Fn(NodeId) -> bool + Send + Sync,
    ) -> anyhow::Result<NodeId> {
        self.handler
            .raft
            .wait(Some(timeout))
            .metrics(
                |metrics| metrics.current_leader.is_some_and(&eligible),
                "leader",
            )
            .await?
            .current_leader
            .ok_or_else(|| anyhow::anyhow!("no leader elected"))
    }

    pub async fn wait_for_snapshot(&self, timeout: Duration) -> anyhow::Result<()> {
        self.handler
            .raft
            .wait(Some(timeout))
            .metrics(|metrics| metrics.snapshot.is_some(), "snapshot")
            .await?;
        Ok(())
    }

    pub async fn shutdown(mut self) -> anyhow::Result<()> {
        self.serving.stop().await;
        if let Some(operator) = &mut self.operator {
            operator.stop().await;
        }
        self.handler.raft.shutdown().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::Caller;
    use crate::protocol::{LeaderOp, RaftRequest, RaftResponse, done};
    use crate::tls_transport::RaftTls;
    use crate::transport::InProcessRouter;
    use crate::types::{Applied, MeshNode, RequestId, SnapshotMeta, StoreCommand, Vote};
    use db::consistent::{Cell, RowOp, TableOp};
    use openraft::StoredMembership;
    use openraft::raft::{AppendEntriesRequest, VoteRequest};

    #[test]
    fn a_state_db_outside_the_temp_dir_is_refused() {
        assert!(plain(PathBuf::from("/var/orca-live/raft/state.db"))().is_err());
    }

    fn system(id: NodeId) -> String {
        format!("node-{id}")
    }

    fn member(id: NodeId) -> MeshNode {
        MeshNode::new(system(id), system(id))
    }

    async fn start(
        router: &InProcessRouter,
        root: &std::path::Path,
        id: NodeId,
    ) -> anyhow::Result<RaftNode> {
        let config = NodeConfig::new(id, system(id), root.join(system(id)))
            .with_expected_members((1..=2).map(|id| (id, system(id))))
            .with_probe();
        RaftNode::start(config, RaftTransport::InProcess(router.clone())).await
    }

    async fn refusal(node: &RaftNode, system: &str, request: RaftRequest) -> String {
        refusal_as(node, &Caller::Peer(system.to_owned()), request).await
    }

    async fn refusal_as(node: &RaftNode, caller: &Caller, request: RaftRequest) -> String {
        node.handler
            .handle(caller, request)
            .await
            .expect(done)
            .err()
            .map(|error| format!("{error:#}"))
            .unwrap_or_default()
    }

    fn chunk() -> RaftRequest {
        RaftRequest::SnapshotChunk {
            transfer: 1,
            offset: 0,
            bytes: vec![0],
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaderless_node_refuses_snapshot_uploads() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let router = InProcessRouter::default();
        let node = start(&router, root.path(), 1).await?;
        node.client()
            .initialize((1..=2).map(|id| (id, member(id))).collect())
            .await?;
        node.handler
            .raft
            .wait(Some(Duration::from_secs(10)))
            .metrics(
                |metrics| metrics.membership_config.membership().voter_ids().count() == 2,
                "membership",
            )
            .await?;
        assert_eq!(node.status().leader, None);
        for peer in ["intruder", "node-2"] {
            assert!(
                refusal(&node, peer, chunk())
                    .await
                    .contains("lacks Leader access")
            );
        }
        node.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn expected_non_voter_cannot_install_a_snapshot_before_init() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let node = start(&InProcessRouter::default(), root.path(), 1).await?;
        let done = RaftRequest::SnapshotDone {
            transfer: 1,
            vote: Vote::new_committed(1, 1),
            meta: SnapshotMeta {
                last_log_id: None,
                last_membership: StoredMembership::default(),
            },
        };
        assert!(
            refusal(&node, "intruder", chunk())
                .await
                .contains("lacks Leader access")
        );
        assert!(
            refusal(&node, "node-2", done)
                .await
                .contains("lacks LeaderClaiming(1) access")
        );
        node.shutdown().await
    }

    async fn voter_and_learner(root: &std::path::Path) -> anyhow::Result<(RaftNode, RaftNode)> {
        let router = InProcessRouter::default();
        let voter = start(&router, root, 1).await?;
        let learner = start(&router, root, 2).await?;
        voter
            .client()
            .initialize(BTreeMap::from([(1, member(1))]))
            .await?;
        voter.wait_for_applied(1, Duration::from_secs(10)).await?;
        voter.client().add_learner(2, member(2)).await?;
        voter
            .handler
            .raft
            .wait(Some(Duration::from_secs(10)))
            .metrics(
                |metrics| {
                    metrics
                        .membership_config
                        .membership()
                        .get_node(&2)
                        .is_some()
                },
                "the learner is a member",
            )
            .await?;
        Ok((voter, learner))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn learner_cannot_vote_or_append() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let (voter, learner) = voter_and_learner(root.path()).await?;
        let term = voter.status().term + 1;
        for claimed in [2, 1] {
            let vote = VoteRequest {
                vote: Vote::new(term, claimed),
                last_log_id: None,
                leadership_transfer_from: None,
            };
            let append = AppendEntriesRequest {
                vote: Vote::new_committed(term, claimed),
                prev_log_id: None,
                entries: Vec::new(),
                leader_commit: None,
            };
            for request in [
                RaftRequest::PreVote(vote.clone()),
                RaftRequest::Vote(vote),
                RaftRequest::Append(append),
            ] {
                assert!(
                    refusal(&voter, "node-2", request)
                        .await
                        .contains("lacks VoterClaiming")
                );
            }
        }
        learner.shutdown().await?;
        voter.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn initialize_is_refused_over_the_network() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let node = start(&InProcessRouter::default(), root.path(), 1).await?;
        let members = BTreeMap::from([(1, member(1))]);
        assert!(
            refusal(&node, "node-1", RaftRequest::Initialize(members))
                .await
                .contains("lacks Node access")
        );
        node.shutdown().await
    }

    async fn refuse_absent_claims_over_tls(
        tls: &RaftTls,
        addr: &str,
        term: u64,
    ) -> anyhow::Result<()> {
        let mut peer = tls.connect(addr, None);
        let absent = 9;
        let vote = VoteRequest {
            vote: Vote::new(term, absent),
            last_log_id: None,
            leadership_transfer_from: None,
        };
        let append = AppendEntriesRequest {
            vote: Vote::new_committed(term, absent),
            prev_log_id: None,
            entries: Vec::new(),
            leader_commit: None,
        };
        for request in [RaftRequest::Vote(vote), RaftRequest::Append(append)] {
            let RaftResponse::Failed(refused) = peer.call(request).await? else {
                anyhow::bail!("absent id claimed by an expected non-voter was accepted");
            };
            assert!(refused.contains("lacks VoterClaiming(9)"));
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn expected_non_voter_cannot_claim_another_absent_id_over_tls() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let non_voter = "raft-unit";
        pki::init_mesh_ca(root.path(), non_voter)?;
        let tls = RaftTls::from_mesh_pki(root.path())?;
        let config = NodeConfig::new(1, "127.0.0.1:0".to_owned(), root.path().join(system(1)))
            .with_expected_members([(1, system(1)), (2, non_voter.to_owned())]);
        let node = RaftNode::start(config, RaftTransport::Tls(tls.clone())).await?;
        let addr = node.addr().to_owned();
        refuse_absent_claims_over_tls(&tls, &addr, 1).await?;
        node.client()
            .initialize(BTreeMap::from([(
                1,
                MeshNode::new(addr.clone(), system(1)),
            )]))
            .await?;
        node.wait_for_applied(1, Duration::from_secs(10)).await?;
        refuse_absent_claims_over_tls(&tls, &addr, node.status().term + 1).await?;
        node.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_whose_cert_names_another_system_is_refused() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let (voter, learner) = voter_and_learner(root.path()).await?;
        assert!(
            refusal(&voter, "node-3", RaftRequest::Lead(LeaderOp::Barrier))
                .await
                .contains("lacks Participant")
        );
        assert!(matches!(
            voter
                .handler
                .handle(
                    &Caller::Peer("node-2".to_owned()),
                    RaftRequest::Lead(LeaderOp::Barrier)
                )
                .await,
            RaftResponse::Index(_)
        ));
        learner.shutdown().await?;
        voter.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_member_whose_server_cert_names_another_system_is_not_dialed() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        pki::init_mesh_ca(root.path(), "raft-unit")?;
        let tls = RaftTls::from_mesh_pki(root.path())?;
        let config = NodeConfig::new(1, "127.0.0.1:0".to_owned(), root.path().join(system(1)))
            .with_expected_members([(1, "raft-unit".to_owned())]);
        let node = RaftNode::start(config, RaftTransport::Tls(tls.clone())).await?;
        let transport = RaftTransport::Tls(tls);
        let mut impostor = transport.connect_to(node.addr(), "someone-else");
        let refused = impostor
            .call(RaftRequest::Status)
            .await
            .err()
            .map(|e| format!("{e:#}"))
            .unwrap_or_default();
        assert!(refused.contains("presents the mesh certificate of raft-unit"));
        let mut member = transport.connect_to(node.addr(), "raft-unit");
        assert!(matches!(
            member.call(RaftRequest::Status).await?,
            RaftResponse::Status(_)
        ));
        node.shutdown().await
    }

    fn probe_command(serial: u64, op: RowOp) -> StoreCommand {
        StoreCommand {
            request: RequestId {
                via: 0,
                owner: 0,
                client: 7,
                serial,
            },
            ops: vec![TableOp {
                table: "probe_entries".to_owned(),
                op,
            }],
        }
    }

    fn probe_row(value: Cell) -> Vec<Cell> {
        vec![Cell::Text("k".to_owned()), value]
    }

    async fn sole_leader(root: &std::path::Path) -> anyhow::Result<RaftNode> {
        let node = start(&InProcessRouter::default(), root, 1).await?;
        node.client()
            .initialize(BTreeMap::from([(1, member(1))]))
            .await?;
        node.wait_for_leader(Duration::from_secs(10), |id| id == 1)
            .await?;
        Ok(node)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_malformed_write_is_rejected_and_the_cluster_keeps_committing() -> anyhow::Result<()>
    {
        let root = tempfile::tempdir()?;
        let node = sole_leader(root.path()).await?;
        let text = Cell::Text("v".to_owned());
        let huge_serial = probe_command(
            u64::MAX,
            RowOp::Upsert {
                row: probe_row(text),
            },
        );
        let not_null = probe_command(
            1,
            RowOp::Import {
                rows: vec![probe_row(Cell::Null)],
            },
        );
        let mismatch = probe_command(
            1,
            RowOp::Upsert {
                row: probe_row(Cell::Blob(vec![1])),
            },
        );
        for command in [huge_serial.clone(), not_null.clone(), mismatch] {
            let response = node
                .handler
                .handle(&Caller::Node, RaftRequest::Lead(LeaderOp::Write(command)))
                .await;
            assert!(matches!(response, RaftResponse::Failed(_)), "{response:?}");
        }
        assert_eq!(
            node.handler.raft.client_write(huge_serial).await?.data,
            Applied::Rejected
        );
        node.handler.raft.client_write(not_null).await?;
        let key = RowKey::of::<crate::probe::ProbeEntry, _>(&"k")?;
        assert_eq!(node.client().read(&key).await?, None);
        node.client()
            .write(TableOp::upsert(&crate::probe::ProbeEntry::new("k", "v"))?)
            .await?;
        assert!(node.client().read_linearizable(&key).await?.is_some());
        node.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_cannot_write_as_another_systems_client() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let (voter, learner) = voter_and_learner(root.path()).await?;
        let mut forged = probe_command(
            1,
            RowOp::Upsert {
                row: probe_row(Cell::Text("forged".to_owned())),
            },
        );
        forged.request.via = crate::store::node_id(&system(1));
        let peer = Caller::Peer(system(2));
        let refused = voter
            .handler
            .handle(
                &peer,
                RaftRequest::AtLeader(LeaderOp::Write(forged.clone())),
            )
            .await;
        assert!(
            matches!(&refused, RaftResponse::Failed(error) if error.contains("not owned")),
            "{refused:?}"
        );
        forged.request.via = crate::store::node_id(&system(2));
        assert!(matches!(
            voter
                .handler
                .handle(&peer, RaftRequest::AtLeader(LeaderOp::Write(forged)))
                .await,
            RaftResponse::Written(Applied::Written(_))
        ));
        learner.shutdown().await?;
        voter.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_operator_may_write_but_never_change_membership() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let socket = root.path().join("operator.sock");
        let config = NodeConfig::new(1, system(1), root.path().join(system(1)))
            .with_system(system(1))
            .with_operator_socket(socket.clone())
            .with_probe();
        let node =
            RaftNode::start(config, RaftTransport::InProcess(InProcessRouter::default())).await?;
        node.client()
            .initialize(BTreeMap::from([(1, member(1))]))
            .await?;
        node.wait_for_leader(Duration::from_secs(10), |id| id == 1)
            .await?;
        let operator = RaftClient::operator(&socket);
        operator
            .write(TableOp::upsert(&crate::probe::ProbeEntry::new("k", "v"))?)
            .await?;
        let refused = operator
            .change_membership(std::collections::BTreeSet::from([1]))
            .await
            .err()
            .map(|error| format!("{error:#}"))
            .unwrap_or_default();
        assert!(refused.contains("operator lacks Voter access"), "{refused}");
        assert!(
            refusal_as(
                &node,
                &Caller::Operator,
                RaftRequest::Initialize(BTreeMap::new())
            )
            .await
            .contains("lacks Node access")
        );
        node.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_snapshot_chunk_clears_its_upload() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let node = sole_leader(root.path()).await?;
        assert!(!refusal_as(&node, &Caller::Node, chunk()).await.is_empty());
        assert!(!root.path().join(system(1)).join("incoming.db").exists());
        node.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn before_membership_only_roster_voters_are_heard() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let node = start(&InProcessRouter::default(), root.path(), 1).await?;
        let members = crate::store::Members {
            voters: BTreeMap::from([(3, member(3))]),
            learners: BTreeMap::from([(2, member(2))]),
        };
        assert!(!node.reconcile(&node.client(), &members).await?);
        assert!(
            refusal(&node, &system(2), RaftRequest::Status)
                .await
                .contains("lacks Anyone access")
        );
        assert!(matches!(
            node.handler
                .handle(&Caller::Peer(system(3)), RaftRequest::Status)
                .await,
            RaftResponse::Status(_)
        ));
        node.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn peers_read_nothing_and_node_only_tables_stay_with_the_node() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let (voter, learner) = voter_and_learner(root.path()).await?;
        let probe = RowKey::of::<crate::probe::ProbeEntry, _>(&"k")?;
        let secret = RowKey {
            table: "probe_secrets".to_owned(),
            key: vec![Cell::Text("s".to_owned())],
        };
        let rows = |table: &str| RaftRequest::Rows {
            table: table.to_owned(),
            matching: Vec::new(),
        };
        for request in [
            RaftRequest::Read(probe.clone()),
            RaftRequest::ReadLinearizable(probe.clone()),
            rows("probe_entries"),
        ] {
            assert!(
                refusal(&voter, "node-2", request)
                    .await
                    .contains("lacks Local")
            );
        }
        for request in [RaftRequest::Read(secret), rows("probe_secrets")] {
            assert!(
                refusal_as(&voter, &Caller::Operator, request)
                    .await
                    .contains("lacks Node")
            );
        }
        assert!(matches!(
            voter
                .handler
                .handle(&Caller::Operator, rows("probe_entries"))
                .await,
            RaftResponse::Rows(_)
        ));
        learner.shutdown().await?;
        voter.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_sees_a_coarse_error_not_its_chain() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let (voter, learner) = voter_and_learner(root.path()).await?;
        let response = learner
            .handler
            .handle(
                &Caller::Peer(system(1)),
                RaftRequest::AtLeader(LeaderOp::Barrier),
            )
            .await;
        assert!(
            matches!(&response, RaftResponse::Failed(error) if error == "request failed"),
            "{response:?}"
        );
        learner.shutdown().await?;
        voter.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forged_future_prune_from_a_peer_or_follower_is_refused() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let (voter, learner) = voter_and_learner(root.path()).await?;
        let mut forged = probe_command(1, RowOp::PruneTombstones { before: i64::MAX });
        let peer = Caller::Peer(system(2));
        for via in [system(1), system(2)] {
            forged.request.via = crate::store::node_id(&via);
            let refused = voter
                .handler
                .handle(
                    &peer,
                    RaftRequest::AtLeader(LeaderOp::Write(forged.clone())),
                )
                .await;
            assert!(
                matches!(&refused, RaftResponse::Failed(error) if error.contains("not owned") || error.contains("only the leader")),
                "{refused:?}"
            );
        }
        let forwarded = learner
            .client()
            .write(TableOp {
                table: "probe_entries".to_owned(),
                op: RowOp::PruneExpired { before: i64::MAX },
            })
            .await
            .err()
            .map(|error| format!("{error:#}"))
            .unwrap_or_default();
        assert!(forwarded.contains("only the leader"), "{forwarded}");
        learner.shutdown().await?;
        voter.shutdown().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_totp_step_claimed_once_is_refused_when_claimed_again_via_another_node()
    -> anyhow::Result<()> {
        use crate::types::Written;
        use db::consistent::WriteOutcome;
        use db::user_two_factor::TotpStep;
        let root = tempfile::tempdir()?;
        let router = InProcessRouter::default();
        let tables = ConsistentTables::default().with(db::consistent::registered::<TotpStep>()?);
        let start = |id: NodeId| {
            let mut config = NodeConfig::new(id, system(id), root.path().join(system(id)))
                .with_expected_members((1..=2).map(|id| (id, system(id))))
                .with_tables(tables.clone());
            config.schema = "CREATE TABLE IF NOT EXISTS user_totp_steps (user_id TEXT PRIMARY KEY, last_step_at INTEGER NOT NULL)";
            RaftNode::start(config, RaftTransport::InProcess(router.clone()))
        };
        let voter = start(1).await?;
        let learner = start(2).await?;
        voter
            .client()
            .initialize(BTreeMap::from([(1, member(1))]))
            .await?;
        voter.wait_for_applied(1, Duration::from_secs(10)).await?;
        voter.client().add_learner(2, member(2)).await?;
        let now = utils::time::now_millis_since_epoch();
        let claim = TableOp::upsert(&TotpStep {
            user_id: "u1".to_owned(),
            last_step_at: now - now % 30_000,
        })?;
        assert!(matches!(
            voter.client().write(claim.clone()).await?,
            Written::Applied { outcomes, .. } if outcomes == [WriteOutcome::Applied]
        ));
        assert!(matches!(
            learner.client().write(claim).await?,
            Written::Applied { outcomes, .. } if outcomes == [WriteOutcome::Rejected]
        ));
        learner.shutdown().await?;
        voter.shutdown().await
    }

    #[test]
    fn a_lagging_learner_is_not_promoted_and_a_caught_up_one_is() {
        use crate::handler::{PROMOTION_LAG, promotable};
        assert!(!promotable(None, Some(10)));
        assert!(!promotable(Some(10), Some(11 + PROMOTION_LAG)));
        assert!(promotable(Some(10), Some(10 + PROMOTION_LAG)));
        assert!(promotable(Some(12), Some(12)));
    }
}
