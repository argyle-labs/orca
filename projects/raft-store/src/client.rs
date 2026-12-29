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
    session: Mutex<WriteSession>,
}

struct WriteSession {
    id: u64,
    serial: u64,
    unresolved: Option<StoreCommand>,
}

impl WriteSession {
    fn fresh() -> Self {
        Self {
            id: rand::random(),
            serial: 0,
            unresolved: None,
        }
    }

    fn next(&mut self, op: StoreOp) -> StoreCommand {
        self.serial += 1;
        let command = StoreCommand {
            request: RequestId {
                client: self.id,
                serial: self.serial,
            },
            op,
        };
        self.unresolved = Some(command.clone());
        command
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteOutcomeUnknown {
    pub op: StoreOp,
    pub session: u64,
}

impl fmt::Display for WriteOutcomeUnknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "write outcome unknown: session {} was evicted; a new session was started",
            self.session
        )
    }
}

impl std::error::Error for WriteOutcomeUnknown {}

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
            session: Mutex::new(WriteSession::fresh()),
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
            if self.submit(unresolved).await? == Applied::UnknownSession {
                tracing::debug!(
                    session = session.id,
                    "[raft] unresolved write lost with its session"
                );
                *session = WriteSession::fresh();
            }
            session.unresolved = None;
        }
        let command = session.next(op);
        let applied = self.submit(command.clone()).await?;
        session.unresolved = None;
        match applied {
            Applied::Written(written) => Ok(written),
            Applied::UnknownSession => {
                let lost = WriteOutcomeUnknown {
                    op: command.op,
                    session: session.id,
                };
                *session = WriteSession::fresh();
                drop(session);
                Err(lost.into())
            }
        }
    }

    async fn submit(&self, command: StoreCommand) -> anyhow::Result<Applied> {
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
