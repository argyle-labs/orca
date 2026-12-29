# raft-store

`orca-raft-store` replicates a SQLite key/value state machine with openraft over the mesh mTLS transport.

## Client sessions and retried writes

Each `RaftClient` is a session with a random id and a serial that increases by one per write. The state machine records the last applied serial per session and answers every write with `Written::Applied { index }` or `Written::Duplicate { index }`, so a retried write is never mistaken for a fresh one.

A client never issues serial `n + 1` while `n` is unresolved: if a write fails or times out, the next `write` first resubmits `n` until it gets a definitive answer.

When the state machine answers a write with unknown session, the client starts a new session (fresh random id, serial reset) and returns `WriteOutcomeUnknown` carrying the lost `StoreOp`. The caller decides whether to reissue it. An unresolved write that hits an unknown session on resubmission is dropped the same way before the next write proceeds.

The state machine keeps at most `NodeConfig::max_sessions` sessions (default 4096), evicting the least recently written. A write whose session row is missing and whose serial is greater than 1 is refused as an unknown session, because it may already have been applied before eviction. Set the cap with `NodeConfig::with_limits`.

## Peer authorization

Peers are identified by the mesh system id in their client certificate and matched against the system recorded for each node in the raft membership (`MeshNode`).

| Request | Allowed from |
| --- | --- |
| Status | any mesh peer |
| Reads, writes | voters and learners |
| Append, vote, pre-vote | the voter whose node id the request's vote claims |
| Add learner, change membership | voters |
| Snapshot upload | the current leader; refused while no leader is known |
| Initialize | the local operator only, never over the network |

Local clients (`RaftNode::client`) and the in-process transport act as the operator and bypass these checks.

Before a node has a membership, it accepts network requests only from peers whose system id is in `NodeConfig::expected_members` (set with `NodeConfig::with_expected_members`; burrow supplies it in production). An empty set refuses every network request until the local operator initializes the node. Until then an expected member gets every access level except Operator, so it can append entries, vote, read, forward leader ops, change membership, and upload snapshots; only `Initialize` stays local. Node ids cannot be checked against systems before a membership exists, so the claimed-id check starts once the node is initialized. After initialization, an `Append`, `Vote`, or `PreVote` that claims a node id absent from the local membership is accepted only from an expected member, so a follower that has not yet replicated a new voter's promotion still accepts that voter as leader and catches up.

### Join tokens

The mesh join token (`pdb::consume_join_token` in `mesh/request-offer`) gates mesh admission: a joiner gets a mesh client certificate only by presenting a single-use admin-issued token. Raft membership builds on that certificate, so a raft peer is already a token-admitted mesh member. The token primitive itself lives in the mesh peer database and is consumed at certificate issuance, so it is not reusable for raft. What remains for raft join gating: `AddLearner` must require a single-use raft join token, issued by a voter and recorded in the replicated store, that the leader consumes in the same log entry that adds the learner.

## Snapshot uploads

One upload is in progress at a time; a different sender may only replace it after it has been idle for the call timeout. Uploads larger than `NodeConfig::max_snapshot_bytes` (default 1 GiB) are rejected.

## Connection limits

The TLS listener bounds the handshake to 5s and each idle connection to 60s. At most 128 handshakes run at once; further accepts are closed immediately so unauthenticated sockets cannot exhaust file descriptors. A connection takes one of 64 permits only after a successful handshake. Each response write is bounded to 10s. A client whose idle connection fails on reuse redials once and resends the request.
