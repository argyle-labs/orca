use crate::client::RaftClient;
use crate::node::{NodeConfig, RaftNode};
use crate::protocol::NodeStatus;
use crate::transport::RaftTransport;
use crate::types::{MeshNode, NodeId};
use db::consistent::{Cell, Consensus, Reading, TableOp, Unavailable, WriteOutcome};
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use utils::sync::LockExt;

const ANSWER_WITHIN: Duration = Duration::from_secs(15);
const RUNTIME_THREADS: usize = 2;

#[must_use]
pub fn node_id(system: &str) -> NodeId {
    system.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberRole {
    Voter,
    Learner,
    Excluded,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Members {
    pub voters: BTreeMap<NodeId, MeshNode>,
    pub learners: BTreeMap<NodeId, MeshNode>,
}

impl Members {
    #[must_use]
    pub fn from_roster(
        roster: impl IntoIterator<Item = MeshNode>,
        role: impl Fn(&MeshNode) -> MemberRole,
    ) -> Self {
        let mut members = Self::default();
        for node in roster {
            let id = node_id(&node.system);
            match role(&node) {
                MemberRole::Voter => {
                    members.voters.insert(id, node);
                }
                MemberRole::Learner => {
                    members.learners.insert(id, node);
                }
                MemberRole::Excluded => {}
            }
        }
        if members.voters.is_empty()
            && let Some((id, node)) = members.learners.pop_first()
        {
            members.voters.insert(id, node);
        }
        members
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadPolicy {
    pub linearizable: bool,
    pub max_lag: Option<Duration>,
}

fn unavailable(error: &anyhow::Error) -> Unavailable {
    error
        .downcast_ref::<Unavailable>()
        .cloned()
        .unwrap_or_else(|| Unavailable::new(format!("{error:#}")))
}

struct Bridge {
    handle: tokio::runtime::Handle,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Bridge {
    fn new(threads: usize) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(threads)
            .thread_name("raft")
            .enable_all()
            .build()?;
        Ok(Self {
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
        })
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    ) -> anyhow::Result<T> {
        self.handle.spawn(work).await?
    }

    fn block<T: Send + 'static>(
        &self,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    ) -> Result<T, Unavailable> {
        let (answer, answered) = std::sync::mpsc::channel();
        self.handle.spawn(async move {
            drop(answer.send(work.await));
        });
        answered
            .recv_timeout(ANSWER_WITHIN)
            .map_err(|_| Unavailable::new(format!("no answer within {ANSWER_WITHIN:?}")))?
            .map_err(|error| unavailable(&error))
    }
}

pub struct ConsistentStore {
    bridge: Bridge,
    node: Arc<RaftNode>,
    client: Arc<RaftClient>,
    reads: Mutex<ReadPolicy>,
}

impl fmt::Debug for ConsistentStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsistentStore").finish_non_exhaustive()
    }
}

impl ConsistentStore {
    pub async fn start(config: NodeConfig, transport: RaftTransport) -> anyhow::Result<Self> {
        let bridge = Bridge::new(RUNTIME_THREADS)?;
        let node = Arc::new(bridge.run(RaftNode::start(config, transport)).await?);
        let client = Arc::new(node.client());
        Ok(Self {
            bridge,
            node,
            client,
            reads: Mutex::new(ReadPolicy::default()),
        })
    }

    #[must_use]
    pub fn status(&self) -> NodeStatus {
        self.node.status()
    }

    #[must_use]
    pub fn addr(&self) -> &str {
        self.node.addr()
    }

    pub fn set_reads(&self, policy: ReadPolicy) {
        *self.reads.locked() = policy;
    }

    pub async fn reconcile(&self, members: Members) -> anyhow::Result<()> {
        let node = Arc::clone(&self.node);
        let client = Arc::clone(&self.client);
        self.bridge
            .run(async move {
                if node.reconcile(&client, &members).await? {
                    let import = node.import().await?;
                    if !import.is_empty() {
                        client.transact(import).await?;
                    }
                }
                Ok(())
            })
            .await
    }

    pub async fn wait_until_led(&self, members: Members, within: Duration) -> anyhow::Result<()> {
        self.reconcile(members).await?;
        let node = Arc::clone(&self.node);
        self.bridge
            .run(async move { node.wait_for_leader(within, |_| true).await.map(drop) })
            .await
    }

    pub async fn shutdown(self) -> anyhow::Result<()> {
        let node = Arc::clone(&self.node);
        drop(self.client);
        drop(self.node);
        let node = Arc::into_inner(node)
            .ok_or_else(|| anyhow::anyhow!("the raft node is still shared"))?;
        self.bridge.run(node.shutdown()).await
    }

    fn lagging(&self, max_lag: Duration) -> bool {
        let status = self.node.status();
        status.leader != Some(status.id)
            && self
                .node
                .since_contact()
                .is_none_or(|since| since > max_lag)
    }
}

impl Consensus for ConsistentStore {
    fn write(&self, ops: Vec<TableOp>) -> Result<Vec<WriteOutcome>, Unavailable> {
        let client = Arc::clone(&self.client);
        self.bridge
            .block(async move { Ok(client.transact(ops).await?.outcomes().to_vec()) })
    }

    fn sync(&self) -> Result<(), Unavailable> {
        let client = Arc::clone(&self.client);
        let node = Arc::clone(&self.node);
        self.bridge.block(async move {
            let index = client.barrier().await?;
            node.wait_for_applied(index, ANSWER_WITHIN).await
        })
    }

    fn read(&self, table: &str, _: &[(String, Cell)]) -> Result<Reading, Unavailable> {
        let policy = *self.reads.locked();
        if policy.linearizable {
            self.sync()?;
        } else if policy.max_lag.is_some_and(|max_lag| self.lagging(max_lag))
            && let Err(e) = self.sync()
        {
            tracing::debug!("[raft] {table} read served locally past max_lag: {e}");
        }
        Ok(Reading::Local)
    }

    fn leads(&self) -> bool {
        let status = self.node.status();
        status.leader == Some(status.id)
    }
}

pub struct RemoteStore {
    bridge: Bridge,
    client: Arc<RaftClient>,
    down: String,
}

impl fmt::Debug for RemoteStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteStore").finish_non_exhaustive()
    }
}

impl RemoteStore {
    pub fn new(client: RaftClient, down: impl Into<String>) -> anyhow::Result<Self> {
        Ok(Self {
            bridge: Bridge::new(1)?,
            client: Arc::new(client),
            down: down.into(),
        })
    }

    fn block<T: Send + 'static>(
        &self,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    ) -> Result<T, Unavailable> {
        self.bridge.block(work).map_err(|e| {
            if e.reason.contains("unreachable")
                || e.reason.contains("connect")
                || e.reason.contains("refused")
            {
                Unavailable::new(self.down.clone())
            } else {
                e
            }
        })
    }
}

impl Consensus for RemoteStore {
    fn write(&self, ops: Vec<TableOp>) -> Result<Vec<WriteOutcome>, Unavailable> {
        let client = Arc::clone(&self.client);
        self.block(async move { Ok(client.transact(ops).await?.outcomes().to_vec()) })
    }

    fn sync(&self) -> Result<(), Unavailable> {
        let client = Arc::clone(&self.client);
        self.block(async move { client.barrier().await.map(drop) })
    }

    fn read(&self, table: &str, matching: &[(String, Cell)]) -> Result<Reading, Unavailable> {
        let client = Arc::clone(&self.client);
        let (table, matching) = (table.to_owned(), matching.to_vec());
        self.block(async move { Ok(Reading::Rows(client.rows(&table, matching).await?)) })
    }

    fn leads(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(system: &str) -> MeshNode {
        MeshNode::new(format!("{system}:1"), system)
    }

    #[test]
    fn named_voters_vote_and_the_rest_learn() {
        let members = Members::from_roster(["thor", "frigg", "hemlock"].map(node), |n| {
            if n.system == "hemlock" {
                MemberRole::Learner
            } else {
                MemberRole::Voter
            }
        });
        assert_eq!(members.voters.len(), 2);
        assert_eq!(
            members.learners.get(&node_id("hemlock")),
            Some(&node("hemlock"))
        );
    }

    #[test]
    fn excluded_members_never_join() {
        let members = Members::from_roster(["thor", "bragi"].map(node), |n| {
            if n.system == "bragi" {
                MemberRole::Excluded
            } else {
                MemberRole::Voter
            }
        });
        assert_eq!(members.voters.len(), 1);
        assert!(members.learners.is_empty());
    }

    #[test]
    fn without_named_voters_the_lowest_id_votes_alone() {
        let members = Members::from_roster(["a", "b"].map(node), |_| MemberRole::Learner);
        let lowest = node_id("a").min(node_id("b"));
        assert_eq!(members.voters.keys().copied().collect::<Vec<_>>(), [lowest]);
        assert_eq!(members.learners.len(), 1);
    }
}
