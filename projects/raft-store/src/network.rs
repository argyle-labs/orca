use crate::protocol::{Picked, RaftRequest, RaftResponse, appended, done, installed, voted};
use crate::state_machine::StateMachine;
use crate::transport::{Conn, RaftTransport};
use crate::types::{MeshNode, NodeId, RaftSnapshot, SnapshotFile, SnapshotTable, TypeConfig, Vote};
use openraft::OptionalSend;
use openraft::errors::{NetworkError, RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::v2::RaftNetworkV2;
use openraft::network::{RPCOption, RaftNetworkFactory};
use openraft::raft::{
    AppendEntriesRequest, AppendResult, SnapshotResponse, VoteRequest, VoteResponse,
};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};

static TRANSFERS: AtomicU64 = AtomicU64::new(0);

type RpcError = RPCError<TypeConfig>;

#[derive(Debug, Clone)]
pub(crate) struct Network {
    transport: RaftTransport,
    id: NodeId,
    state: StateMachine,
}

impl Network {
    pub(crate) const fn new(transport: RaftTransport, id: NodeId, state: StateMachine) -> Self {
        Self {
            transport,
            id,
            state,
        }
    }
}

impl RaftNetworkFactory<TypeConfig> for Network {
    type Network = Peer;

    fn new_client(&mut self, _target: NodeId, node: &MeshNode) -> impl Future<Output = Peer> {
        std::future::ready(Peer {
            conn: self.transport.connect_to(&node.addr, &node.system),
            id: self.id,
            state: self.state.clone(),
        })
    }
}

#[derive(Debug)]
pub(crate) struct Peer {
    conn: Conn,
    id: NodeId,
    state: StateMachine,
}

fn unreachable(error: impl std::fmt::Display) -> RpcError {
    RPCError::Unreachable(Unreachable::from_string(error))
}

fn expect<T>(response: RaftResponse, pick: fn(RaftResponse) -> Picked<T>) -> Result<T, RpcError> {
    pick(response).map_err(|other| {
        RPCError::Network(NetworkError::from_string(format!(
            "unexpected response {other:?}"
        )))
    })
}

impl Peer {
    async fn rpc(
        &mut self,
        request: RaftRequest,
        option: &RPCOption,
    ) -> Result<RaftResponse, RpcError> {
        match tokio::time::timeout(option.hard_ttl(), self.conn.call(request)).await {
            Ok(Ok(RaftResponse::Failed(error))) => {
                Err(RPCError::Network(NetworkError::from_string(error)))
            }
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) => Err(unreachable(format!("{error:#}"))),
            Err(_) => Err(unreachable("raft rpc timed out")),
        }
    }

    async fn vote_rpc(
        &mut self,
        request: RaftRequest,
        option: &RPCOption,
    ) -> Result<VoteResponse<TypeConfig>, RpcError> {
        expect(self.rpc(request, option).await?, voted)
    }

    async fn send_snapshot(
        &mut self,
        vote: Vote,
        snapshot: RaftSnapshot,
        option: &RPCOption,
    ) -> Result<SnapshotResponse<TypeConfig>, RpcError> {
        let transfer = (self.id << 32) | TRANSFERS.fetch_add(1, Ordering::Relaxed);
        let file = &snapshot.snapshot.0;
        let (mut table, mut after, mut offset) = (0, 0, 0);
        let mut batch: Vec<SnapshotTable> = Vec::new();
        loop {
            let bytes = serde_json::to_vec(&batch).map_err(unreachable)?;
            let sent = u64::try_from(bytes.len()).map_err(unreachable)?;
            let request = RaftRequest::SnapshotChunk {
                transfer,
                offset,
                bytes,
            };
            expect(self.rpc(request, option).await?, done)?;
            offset += sent;
            match self
                .state
                .batch(file, table, after)
                .await
                .map_err(|e| unreachable(format!("{e:#}")))?
            {
                Some((next, at, last)) => {
                    (table, after) = (at, last);
                    batch = vec![next];
                }
                None => break,
            }
        }
        let finish = RaftRequest::SnapshotDone {
            transfer,
            vote,
            meta: snapshot.meta,
        };
        expect(self.rpc(finish, option).await?, installed)
    }
}

impl RaftNetworkV2<TypeConfig> for Peer {
    type SnapshotData = SnapshotFile;

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<TypeConfig>,
        option: RPCOption,
    ) -> Result<AppendResult<TypeConfig>, RpcError> {
        expect(self.rpc(RaftRequest::Append(rpc), &option).await?, appended).map(Into::into)
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<TypeConfig>,
        option: RPCOption,
    ) -> Result<VoteResponse<TypeConfig>, RpcError> {
        self.vote_rpc(RaftRequest::Vote(rpc), &option).await
    }

    async fn pre_vote(
        &mut self,
        rpc: VoteRequest<TypeConfig>,
        option: RPCOption,
    ) -> Result<VoteResponse<TypeConfig>, RpcError> {
        self.vote_rpc(RaftRequest::PreVote(rpc), &option).await
    }

    async fn full_snapshot(
        &mut self,
        vote: Vote,
        snapshot: RaftSnapshot,
        cancel: impl Future<Output = ReplicationClosed> + OptionalSend + 'static,
        option: RPCOption,
    ) -> Result<SnapshotResponse<TypeConfig>, StreamingError<TypeConfig>> {
        tokio::select! {
            closed = cancel => Err(StreamingError::Closed(closed)),
            response = self.send_snapshot(vote, snapshot, &option) => Ok(response?),
        }
    }
}
