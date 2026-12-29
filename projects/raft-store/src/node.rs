use crate::client::RaftClient;
use crate::handler::RaftHandler;
use crate::log_store::LogStore;
use crate::network::Network;
use crate::protocol::NodeStatus;
use crate::state_machine::StateMachine;
use crate::transport::{RaftTransport, Serving};
use crate::types::{NodeId, Raft};
use openraft::{Config, SnapshotPolicy};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct NodeConfig {
    pub id: NodeId,
    pub addr: String,
    pub dir: PathBuf,
    pub snapshot_every: u64,
    pub keep_logs: u64,
    pub max_sessions: u32,
    pub max_snapshot_bytes: u64,
}

impl NodeConfig {
    #[must_use]
    pub const fn new(id: NodeId, addr: String, dir: PathBuf) -> Self {
        Self {
            id,
            addr,
            dir,
            snapshot_every: 10_000,
            keep_logs: 1_000,
            max_sessions: 4_096,
            max_snapshot_bytes: 1 << 30,
        }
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

    fn raft_config(&self) -> anyhow::Result<Config> {
        Ok(Config {
            cluster_name: "orca".to_owned(),
            heartbeat_interval: 100,
            election_timeout_min: 300,
            election_timeout_max: 600,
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
}

impl RaftNode {
    pub async fn start(config: NodeConfig, transport: RaftTransport) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&config.dir)?;
        let log = LogStore::open(&config.dir.join("log.db"))?;
        let state = StateMachine::open(&config.dir, config.max_sessions)?;
        let network = Network::new(transport.clone(), config.id);
        let raft = Raft::new(
            config.id,
            Arc::new(config.raft_config()?),
            network,
            log,
            state.clone(),
        )
        .await?;
        let handler = Arc::new(RaftHandler::new(
            raft,
            state,
            transport.clone(),
            config.dir.join("incoming.db"),
            config.max_snapshot_bytes,
        ));
        let serving = transport.serve(&config.addr, Arc::clone(&handler)).await?;
        Ok(Self { handler, serving })
    }

    #[must_use]
    pub fn client(&self) -> RaftClient {
        RaftClient::local(Arc::clone(&self.handler))
    }

    #[must_use]
    pub fn status(&self) -> NodeStatus {
        self.handler.status()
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
        self.handler.raft.shutdown().await?;
        Ok(())
    }
}
