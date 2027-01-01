use crate::handler::{Caller, RaftHandler};
use crate::protocol::{
    LeaderOp, NodeStatus, RaftRequest, RaftResponse, done, index, rows, status, value, written,
};
use crate::transport::{Conn, RaftTransport};
use crate::types::{Applied, MeshNode, NodeId, RequestId, StoreCommand, Written};
use db::consistent::{Cell, RowKey, TableOp};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use tokio::sync::{Mutex, MutexGuard};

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

    fn next(&mut self, ops: Vec<TableOp>) -> StoreCommand {
        self.serial += 1;
        let command = StoreCommand {
            request: RequestId {
                via: 0,
                owner: 0,
                client: self.id,
                serial: self.serial,
            },
            ops,
        };
        self.unresolved = Some(command.clone());
        command
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvicted {
    OutcomeUnknown {
        ops: Vec<TableOp>,
        session: u64,
    },
    EarlierWriteLost {
        lost: Vec<TableOp>,
        unsent: Vec<TableOp>,
        session: u64,
    },
}

impl fmt::Display for SessionEvicted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutcomeUnknown { session, .. } => write!(
                f,
                "write outcome unknown: session {session} was evicted; a new session was started"
            ),
            Self::EarlierWriteLost { session, .. } => write!(
                f,
                "an earlier write's outcome is unknown and this write was not sent: session {session} was evicted; a new session was started"
            ),
        }
    }
}

impl std::error::Error for SessionEvicted {}

enum ClientTarget {
    Local(Arc<RaftHandler>),
    Remote(Mutex<Conn>),
    Operator(std::path::PathBuf),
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

    #[must_use]
    pub fn operator(socket: impl Into<std::path::PathBuf>) -> Self {
        Self::new(ClientTarget::Operator(socket.into()))
    }

    fn new(target: ClientTarget) -> Self {
        Self {
            target,
            session: Mutex::new(WriteSession::fresh()),
        }
    }

    async fn call(&self, request: RaftRequest) -> anyhow::Result<RaftResponse> {
        match &self.target {
            ClientTarget::Local(handler) => Ok(handler.handle(&Caller::Node, request).await),
            ClientTarget::Remote(conn) => conn.lock().await.call(request).await,
            ClientTarget::Operator(socket) => crate::operator_socket::call(socket, request).await,
        }
    }

    pub async fn write(&self, op: TableOp) -> anyhow::Result<Written> {
        self.transact(vec![op]).await
    }

    pub async fn transact(&self, ops: Vec<TableOp>) -> anyhow::Result<Written> {
        let mut session = self.session.lock().await;
        if let Some(unresolved) = session.unresolved.clone() {
            let resolved = self.submit(unresolved.clone()).await?;
            session.unresolved = None;
            match resolved {
                Applied::UnknownSession => {
                    return Err(
                        Self::evict(session, |session| SessionEvicted::EarlierWriteLost {
                            lost: unresolved.ops,
                            unsent: ops,
                            session,
                        })
                        .into(),
                    );
                }
                Applied::Rejected => *session = WriteSession::fresh(),
                Applied::Written(_) => {}
            }
        }
        let command = session.next(ops);
        let applied = self.submit(command.clone()).await?;
        session.unresolved = None;
        match applied {
            Applied::Written(written) => Ok(written),
            Applied::Rejected => {
                *session = WriteSession::fresh();
                drop(session);
                anyhow::bail!("the store rejected the write {command}")
            }
            Applied::UnknownSession => {
                Err(
                    Self::evict(session, |session| SessionEvicted::OutcomeUnknown {
                        ops: command.ops,
                        session,
                    })
                    .into(),
                )
            }
        }
    }

    fn evict(
        mut session: MutexGuard<'_, WriteSession>,
        evicted: impl FnOnce(u64) -> SessionEvicted,
    ) -> SessionEvicted {
        let error = evicted(session.id);
        *session = WriteSession::fresh();
        error
    }

    async fn submit(&self, command: StoreCommand) -> anyhow::Result<Applied> {
        self.call(RaftRequest::Lead(LeaderOp::Write(command)))
            .await?
            .expect(written)
    }

    pub async fn read(&self, key: &RowKey) -> anyhow::Result<Option<Vec<Cell>>> {
        self.call(RaftRequest::Read(key.clone()))
            .await?
            .expect(value)
    }

    pub async fn read_linearizable(&self, key: &RowKey) -> anyhow::Result<Option<Vec<Cell>>> {
        self.call(RaftRequest::Lead(LeaderOp::Read(key.clone())))
            .await?
            .expect(value)
    }

    pub async fn rows(
        &self,
        table: &str,
        matching: Vec<(String, Cell)>,
    ) -> anyhow::Result<Vec<Vec<Cell>>> {
        self.call(RaftRequest::Lead(LeaderOp::Rows {
            table: table.to_owned(),
            matching,
        }))
        .await?
        .expect(rows)
    }

    pub async fn barrier(&self) -> anyhow::Result<u64> {
        self.call(RaftRequest::Lead(LeaderOp::Barrier))
            .await?
            .expect(index)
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
