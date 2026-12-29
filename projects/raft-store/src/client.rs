use crate::handler::{Caller, RaftHandler};
use crate::protocol::{
    LeaderOp, NodeStatus, RaftRequest, RaftResponse, done, status, value, written,
};
use crate::transport::{Conn, RaftTransport};
use crate::types::{Applied, MeshNode, NodeId, RequestId, StoreCommand, StoreOp, Written};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct RaftClient {
    target: ClientTarget,
    id: u64,
    session: Mutex<WriteSession>,
}

struct WriteSession {
    serial: u64,
    unresolved: Option<StoreCommand>,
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
            session: Mutex::new(WriteSession {
                serial: 0,
                unresolved: None,
            }),
        }
    }

    async fn call(&self, request: RaftRequest) -> anyhow::Result<RaftResponse> {
        match &self.target {
            ClientTarget::Local(handler) => Ok(handler.handle(&Caller::Operator, request).await),
            ClientTarget::Remote(conn) => conn.lock().await.call(request).await,
        }
    }

    pub async fn write(&self, op: StoreOp) -> anyhow::Result<Written> {
        let mut session = self.session.lock().await;
        if let Some(unresolved) = session.unresolved.clone() {
            if let Err(refused) = self.submit(unresolved).await? {
                tracing::debug!(error = %format!("{refused:#}"), "[raft] unresolved write refused");
            }
            session.unresolved = None;
        }
        session.serial += 1;
        let command = StoreCommand {
            request: RequestId {
                client: self.id,
                serial: session.serial,
            },
            op,
        };
        session.unresolved = Some(command.clone());
        let outcome = self.submit(command).await?;
        session.unresolved = None;
        drop(session);
        outcome
    }

    async fn submit(&self, command: StoreCommand) -> anyhow::Result<anyhow::Result<Written>> {
        let applied = self
            .call(RaftRequest::Lead(LeaderOp::Write(command)))
            .await?
            .expect(written)?;
        Ok(match applied {
            Applied::Written(written) => Ok(written),
            Applied::UnknownSession => Err(anyhow::anyhow!("unknown session {}", self.id)),
        })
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

    pub async fn initialize(&self, members: BTreeMap<NodeId, MeshNode>) -> anyhow::Result<()> {
        self.call(RaftRequest::Initialize(members))
            .await?
            .expect(done)
    }

    pub async fn add_learner(&self, id: NodeId, node: MeshNode) -> anyhow::Result<()> {
        self.call(RaftRequest::Lead(LeaderOp::AddLearner { id, node }))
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
