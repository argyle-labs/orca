use crate::client::RaftClient;
use crate::node::{NodeConfig, RaftNode};
use crate::protocol::NodeStatus;
use crate::transport::RaftTransport;
use crate::types::{MeshNode, NodeId};
use db::consistent::{Consensus, TableOp, Unavailable, WriteOutcome};
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

const ANSWER_WITHIN: Duration = Duration::from_secs(15);
const RUNTIME_THREADS: usize = 2;

#[must_use]
pub fn node_id(system: &str) -> NodeId {
    system.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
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
        is_voter: impl Fn(&MeshNode) -> bool,
    ) -> Self {
        let mut members = Self::default();
        for node in roster {
            let id = node_id(&node.system);
            if is_voter(&node) {
                members.voters.insert(id, node);
            } else {
                members.learners.insert(id, node);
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

pub struct ConsistentStore {
    runtime: tokio::runtime::Runtime,
    node: Arc<RaftNode>,
    client: Arc<RaftClient>,
}

impl fmt::Debug for ConsistentStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsistentStore").finish_non_exhaustive()
    }
}

fn unavailable(error: &anyhow::Error) -> Unavailable {
    error
        .downcast_ref::<Unavailable>()
        .cloned()
        .unwrap_or_else(|| Unavailable::new(format!("{error:#}")))
}

impl ConsistentStore {
    pub async fn start(config: NodeConfig, transport: RaftTransport) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(RUNTIME_THREADS)
            .thread_name("raft")
            .enable_all()
            .build()?;
        let node = Arc::new(runtime.spawn(RaftNode::start(config, transport)).await??);
        let client = Arc::new(node.client());
        Ok(Self {
            runtime,
            node,
            client,
        })
    }

    async fn on_runtime<T: Send + 'static>(
        &self,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    ) -> anyhow::Result<T> {
        self.runtime.spawn(work).await?
    }

    fn blocking<T: Send + 'static>(
        &self,
        work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    ) -> Result<T, Unavailable> {
        let (answer, answered) = std::sync::mpsc::channel();
        self.runtime.spawn(async move {
            drop(answer.send(work.await));
        });
        answered
            .recv_timeout(ANSWER_WITHIN)
            .map_err(|_| Unavailable::new(format!("no answer within {ANSWER_WITHIN:?}")))?
            .map_err(|error| unavailable(&error))
    }

    #[must_use]
    pub fn status(&self) -> NodeStatus {
        self.node.status()
    }

    pub async fn reconcile(&self, members: Members) -> anyhow::Result<()> {
        let node = Arc::clone(&self.node);
        let client = Arc::clone(&self.client);
        self.on_runtime(async move {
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
}

impl Consensus for ConsistentStore {
    fn write(&self, ops: Vec<TableOp>) -> Result<Vec<WriteOutcome>, Unavailable> {
        let client = Arc::clone(&self.client);
        self.blocking(async move { Ok(client.transact(ops).await?.outcomes().to_vec()) })
    }

    fn sync(&self) -> Result<(), Unavailable> {
        let client = Arc::clone(&self.client);
        let node = Arc::clone(&self.node);
        self.blocking(async move {
            let index = client.barrier().await?;
            node.wait_for_applied(index, ANSWER_WITHIN).await
        })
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
            n.system != "hemlock"
        });
        assert_eq!(members.voters.len(), 2);
        assert_eq!(
            members.learners.get(&node_id("hemlock")),
            Some(&node("hemlock"))
        );
    }

    #[test]
    fn without_named_voters_the_lowest_id_votes_alone() {
        let members = Members::from_roster(["a", "b"].map(node), |_| false);
        let lowest = node_id("a").min(node_id("b"));
        assert_eq!(members.voters.keys().copied().collect::<Vec<_>>(), [lowest]);
        assert_eq!(members.learners.len(), 1);
    }
}
