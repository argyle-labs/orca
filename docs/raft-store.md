# raft-store

`orca-raft-store` is the consistent tier: openraft over the mesh mTLS transport, applying committed writes to the tables that declare `tier = "consistent"` ([`orca-macros.md`](orca-macros.md)).

Consistent tables: `sessions`, `user_passkeys`, `federation_links`, `federation_grants`, `mesh_revocations`.

## The daemon

Every system runs one node on the mesh port + 3 (12005 by default), on its own two-thread runtime, with its raft log in `<state dir>/raft`. The state machine applies commits to the consistent tables in the local orca database, so local reads, joins and triggers see them.

A system in no mesh runs no node. Its [first user's sign-up](auth.md#first-user) founds a one-system mesh and starts the node in the running daemon.

Membership follows the roster every 30 seconds, using `[mesh.store]` of `fleet.toml` ([`fleet-config/fleet.md`](fleet-config/fleet.md)); voters are also published through `contract::set_raft_voters`. Named voters vote, excluded systems run no node and reach a voter over the mesh, and every other system is a learner. With no voter named, the lowest node id votes alone. The lowest-id voter initializes an empty cluster. The leader adds new systems as learners, then changes the voter set, then removes learners that left the roster. A node id is the FNV-1a hash of the system id. Before a system joins, the leader dials it and requires its mesh server certificate to name that system and its node id to derive from it; a mismatched member is refused.

A CLI process runs no node: it sends consistent writes and reads to the local daemon's node over mTLS. With no daemon, they fail with `Unavailable` telling the user to start orca.

## The `consistent` API

`db::consistent::Consistent<R>` has the shape of `db::table::Table<R>`:

- `get`, `all` and `matching` read the local applied state.
- `get_linearizable` first waits until the local state has applied the leader's read index.
- `insert`, `upsert`, `update` (mutable columns only), `delete` and `compare_delete` return a `WriteOutcome`: `Applied`, `Conflict`, `Missing` or `Rejected`.
- `db::consistent::transaction(|batch| ...)` commits several ops as one entry. A `Conflict` or `Rejected` op rolls back the whole entry.

The state machine applies a write on its own connection to the orca database, so a write made inside a local transaction (`in_transaction`, `Db::tx`) would wait on its caller. It is refused: commit the local part first, and undo it if the write fails.

Writes go to the leader. Without a quorum, or in a process that runs no node, a write fails closed with `Unavailable`, which maps to an `unavailable` error with remediation. Reads keep answering from the local state, so existing sessions and passkey sign-in verify offline.

## Migration

The first time a node leads, it proposes one `Import` op per consistent table not yet recorded in `raft_imported`. The op records the table and inserts the leader's local rows keyed by primary key, skipping keys that exist, so it applies once. After that, the table is read and written only through `consistent`.

## Verification

A table may declare `verify` on its `tier = "consistent"` attribute. After every op, the state machine checks the resulting row; a row that fails, such as a passkey, link or grant with a bad or missing seal, or a revocation without a mesh CA signature, rejects the op and rolls back its entry. Imported and snapshot rows that fail are skipped.

## Snapshots

A stored snapshot is a SQLite file encrypted with this host's database key, holding the consistent tables and the raft bookkeeping tables (`raft_applied`, `raft_sessions`, `raft_imported`). To send one, the leader reads its rows and streams them over raft mTLS; the receiver holds them in memory (at most `NodeConfig::max_snapshot_bytes`), replaces those tables in its own database in one transaction, runs every table's `on_apply` hook, and stores its own encrypted snapshot.

## Client sessions and retried writes

Each `RaftClient` is a session with a random id and a serial that increases by one per write. The state machine records the last applied serial per session and answers every write with `Written::Applied { index }` or `Written::Duplicate { index }`, so a retried write is never mistaken for a fresh one.

A client never issues serial `n + 1` while `n` is unresolved: if a write fails or times out, the next `write` first resubmits `n` until it gets a definitive answer.

When the state machine answers a write with unknown session, the client starts a new session (fresh random id, serial reset) and returns `SessionEvicted::OutcomeUnknown` carrying the lost `StoreOp`. The caller decides whether to reissue it. When an unresolved earlier write hits an unknown session on resubmission, the client rotates the session the same way and returns `SessionEvicted::EarlierWriteLost` carrying both the lost `StoreOp` and the current one, which was not sent.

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

Before a node has a membership, it accepts network requests only from peers whose system id is in `NodeConfig::expected_members`, a map from node id to system id (set with `NodeConfig::with_expected_members`; the fleet config repo supplies it in production). An empty map refuses every network request until the local operator initializes the node. Until then an expected member gets every access level except Operator, so it can read, forward leader ops, change membership, and upload snapshots; only `Initialize` stays local. An `Append`, `Vote`, or `PreVote` is accepted only when its claimed node id maps to the caller's system in the expected members. After initialization, an `Append`, `Vote`, or `PreVote` that claims a node id absent from the local membership is accepted only when the expected members map that id to the caller's system, so a follower that has not yet replicated a new voter's promotion still accepts that voter as leader and catches up, while an expected member cannot forge another absent id.

### Join tokens

The mesh join token (`pdb::consume_join_token` in `mesh/request-offer`) gates mesh admission: a joiner gets a mesh client certificate only by presenting a single-use admin-issued token. Raft membership builds on that certificate, so a raft peer is already a token-admitted mesh member. The token primitive itself lives in the mesh peer database and is consumed at certificate issuance, so it is not reusable for raft. What remains for raft join gating: `AddLearner` must require a single-use raft join token, issued by a voter and recorded in the replicated store, that the leader consumes in the same log entry that adds the learner.

## Snapshot uploads

One upload is in progress at a time; a different sender may only replace it after it has been idle for the call timeout. Uploads larger than `NodeConfig::max_snapshot_bytes` (default 1 GiB) are rejected.

## Connection limits

The TLS listener bounds the handshake to 5s and each idle connection to 60s. At most 128 handshakes run at once; further accepts are closed immediately so unauthenticated sockets cannot exhaust file descriptors. One source holds at most 4 of them; a source is the canonical IP (IPv4-mapped IPv6 counts as IPv4), with IPv6 grouped by /64 prefix. A connection takes one of 64 permits only after a successful handshake. Each response write is bounded to 10s. A client drops an idle connection unused for 45s, or one that is readable or at EOF before the write, and dials fresh. A client whose idle connection fails on write redials once and resends the request; once a request has been written it is never resent.
