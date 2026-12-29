use crate::handler::RaftHandler;
use crate::protocol::{
    LeaderOp, NodeStatus, RaftRequest, RaftResponse, done, status, value, written,
};
use crate::transport::{Conn, RaftTransport};
use crate::types::{Applied, NodeId, StoreCommand};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct RaftClient(ClientTarget);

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
    pub(crate) const fn local(handler: Arc<RaftHandler>) -> Self {
        Self(ClientTarget::Local(handler))
    }

    #[must_use]
    pub fn remote(transport: &RaftTransport, addr: &str) -> Self {
        Self(ClientTarget::Remote(Mutex::new(transport.connect(addr))))
    }

    async fn call(&self, request: RaftRequest) -> anyhow::Result<RaftResponse> {
        match &self.0 {
            ClientTarget::Local(handler) => Ok(handler.handle(request).await),
            ClientTarget::Remote(conn) => conn.lock().await.call(request).await,
        }
    }

    pub async fn write(&self, command: StoreCommand) -> anyhow::Result<Applied> {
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
