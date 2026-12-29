# raft-store

`orca-raft-store` replicates a SQLite key/value state machine with openraft over the mesh mTLS transport.

## Client sessions and retried writes

Each `RaftClient` is a session with a random id and a serial that increases by one per write. The state machine records the last applied serial per session and answers every write with `Written::Applied { index }` or `Written::Duplicate { index }`, so a retried write is never mistaken for a fresh one.

A client never issues serial `n + 1` while `n` is unresolved: if a write fails or times out, the next `write` first resubmits `n` until it gets a definitive answer.

The state machine keeps at most `NodeConfig::max_sessions` sessions (default 4096), evicting the least recently written. A write whose session row is missing and whose serial is greater than 1 is refused as an unknown session, because it may already have been applied before eviction. Set the cap with `NodeConfig::with_limits`.

## Peer authorization

Peers are identified by the mesh system id in their client certificate and matched against the system recorded for each node in the raft membership (`MeshNode`).

| Request | Allowed from |
| --- | --- |
| Status | any mesh peer |
| Reads, writes | voters and learners |
| Append, vote, initialize, add learner, change membership | voters |
| Snapshot upload | the current leader |

Local clients (`RaftNode::client`) and the in-process transport act as the operator and bypass these checks. A node with no membership yet accepts raft traffic from any mesh peer, and `Initialize` only from a peer named in the proposed membership.

## Snapshot uploads

One upload is in progress at a time; a different sender may only replace it after it has been idle for the call timeout. Uploads larger than `NodeConfig::max_snapshot_bytes` (default 1 GiB) are rejected.

## Connection limits

The TLS listener bounds the handshake to 5s and each idle connection to 60s. A connection takes one of 64 permits only after a successful handshake.
