use crate::handler::RaftHandler;
use crate::protocol::{
    LeaderOp, NodeStatus, RaftRequest, RaftResponse, done, status, value, written,
};
use crate::transport::{Conn, RaftTransport};
use crate::types::{Applied, NodeId, RequestId, StoreCommand, StoreOp};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::Mutex;

pub struct RaftClient {
    target: ClientTarget,
    id: u64,
    serial: AtomicU64,
    ordered: Mutex<()>,
}

enum ClientTarget {
    Local(Arc<RaftHandler>),
    Remote(Mutex<Conn>),
}

impl fmt::Debug for RaftClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RaftClient").finish_non_exhaustive()
    }
}

impl RaftClient {
    pub(crate) fn local(handler: Arc<RaftHandler>) -> Self {
        Self::new(ClientTarget::Local(handler))
    }

    #[must_use]
    pub fn remote(transport: &RaftTransport, addr: &str) -> Self {
        Self::new(ClientTarget::Remote(Mutex::new(transport.connect(addr))))
    }

    fn new(target: ClientTarget) -> Self {
        Self {
            target,
            id: rand::random(),
            serial: AtomicU64::new(0),
            ordered: Mutex::new(()),
        }
    }

    async fn call(&self, request: RaftRequest) -> anyhow::Result<RaftResponse> {
        match &self.target {
            ClientTarget::Local(handler) => Ok(handler.handle(request).await),
            ClientTarget::Remote(conn) => conn.lock().await.call(request).await,
        }
    }

    #[must_use]
    pub fn command(&self, op: StoreOp) -> StoreCommand {
        StoreCommand {
            request: RequestId {
                client: self.id,
                serial: self.serial.fetch_add(1, Ordering::Relaxed) + 1,
            },
            op,
        }
    }

    pub async fn write(&self, op: StoreOp) -> anyhow::Result<Applied> {
        let ordered = self.ordered.lock().await;
        let applied = self.submit(self.command(op)).await;
        drop(ordered);
        applied
    }

    pub async fn submit(&self, command: StoreCommand) -> anyhow::Result<Applied> {
        self.call(RaftRequest::Lead(LeaderOp::Write(command)))
            .await?
            .expect(written)
    }

    pub async fn read(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.call(RaftRequest::Read(key.to_owned()))
            .await?
            .expect(value)
    }

    pub async fn read_linearizable(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.call(RaftRequest::Lead(LeaderOp::Read(key.to_owned())))
            .await?
            .expect(value)
    }

    pub async fn initialize(&self, members: BTreeMap<NodeId, String>) -> anyhow::Result<()> {
        self.call(RaftRequest::Initialize(members))
            .await?
            .expect(done)
    }

    pub async fn add_learner(&self, id: NodeId, addr: String) -> anyhow::Result<()> {
        self.call(RaftRequest::Lead(LeaderOp::AddLearner { id, addr }))
            .await?
            .expect(done)
    }

    pub async fn change_membership(&self, voters: BTreeSet<NodeId>) -> anyhow::Result<()> {
        self.call(RaftRequest::Lead(LeaderOp::ChangeMembership(voters)))
            .await?
            .expect(done)
    }

    pub async fn status(&self) -> anyhow::Result<NodeStatus> {
        self.call(RaftRequest::Status).await?.expect(status)
    }
}
