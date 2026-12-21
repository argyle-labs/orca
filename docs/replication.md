# Table replication

Mesh members keep shared tables in sync by exchanging per-table bundles. The
runtime lives in the `orca-replicate` crate (`projects/replicate`). It depends
only on `utils`, and `macro-runtime` re-exports it, so derive output still
resolves through `::macro_runtime`.

## Registration

Every replicated table submits one `ReplicatedRegistration`. It carries the
table name, an `export` fn, a `merge` fn, the JSON keys a peer may write, and
an optional `peer_delete` gate. `#[derive(Replicated)]` emits the registration
for a fixed field set. `endpoint_resource!(… lww = "…")` tables have a dynamic
column set (the PK, the declared fields, and the built-in `addresses`,
`enabled` and timestamp columns). For those, the macro emits two one-line
wrappers that call `replicate_table` with the table's column list.

The bundle is a heterogeneous set of per-table rows with dynamic columns, so it
crosses the wire as JSON. A bundle holds at most `MAX_BUNDLE_ROWS` (100 000)
rows.

## Export

`export_table` runs `SELECT <columns> FROM <table> ORDER BY <pk> ASC` and
returns a JSON array of `{column: value}` objects. Cells are TEXT or INTEGER;
REAL and NULL round-trip, and BLOB is carried losslessly as a byte array. A
nested object or array (for example `addresses`) travels in its compact string
form.

## Last-write-wins

Every merge is last-write-wins on the table's `lww` column. An incoming row
whose `lww` is not strictly newer than the local copy is skipped, so a peer can
never regress fresher local state. Text clocks compare as strings (ISO
timestamps sort lexically) and integer clocks compare numerically. If the
shapes can't be compared, the incoming row is never treated as newer.

An incoming clock must parse as a canonical RFC 3339 millisecond timestamp or
unix millis. It must also be no more than `MAX_LWW_SKEW_MILLIS` (five minutes)
ahead of local time. Otherwise the row is rejected with an audit record.

A `deleted` flag is an ordinary replicated column. A tombstone and a later
re-create both converge by the clock, and a stale delete never undoes a newer
resurrection.

## PK upsert (`merge_table`)

The default merge upserts on the PK. Every column except the PK, `lww` and the
`peer_writable` entries keeps its local value. A `column.key` entry lets a peer
write a single key of a JSON column. The fn returns the number of rows written.

## Origin-authoritative merge (`merge_table_origin_owned`)

For tables where only the creating system may change certain columns,
`OriginOwned` names the `origin` column (the creator's system id, set on
creation and never rewritten by a merge) and the `owned` columns.

- A peer may introduce a row only with its own id as `origin`.
- Only the row's origin may change its `owned` columns.
- Every row must also pass the table's `check` validator.

Anything else is dropped with an audit rejection, so a paired member cannot
repoint or delete another system's row.

## Natural-key merge (`merge_table_natural`)

Some tables have an independently minted surrogate PK, but their real identity
is a natural key. Mounts are the example: the PK is a uuidv7 and the natural key
is `(host, name)`. For these tables, the merge works as follows:

1. Find the local row that matches the incoming natural key.
2. Skip the incoming row unless its `lww` is strictly newer.
3. Delete any local row that matches the natural key or the incoming PK, so
   neither the PK nor a `UNIQUE(natural_key)` index can collide.
4. Insert the incoming row.

If the incoming PK and natural key match different local rows, the row is
skipped. Only `lww` and the `peer_writable` columns take the peer's value, so
the PK converges only when it is listed there.

### Preserve columns

`preserve` lists host-local columns that a peer must never overwrite. These are
per-tick runtime values such as a mount's `health` and `active_route`, and the
exporter leaves them out. Because the merge is a delete followed by an insert,
these columns would otherwise reset to their defaults. Instead, the local values
are read before the delete and re-applied after the insert. A row with no prior
local copy keeps the `CREATE TABLE` defaults.

## Audit

Rejected rows are logged on the `audit` target. Inside `with_merge_peer`,
rejections are batched per `(table, reason)` with a sample key and emitted once
when the merge scope ends. `rejection_counts` exposes the running totals.

## Transport

The sync engine (`db::replicate_engine`) never dials peers itself. A transport
(the mesh crate) implements `ReplicationTransport` and registers it once. Push
and fetch exchange already-verified bundles, so signing and the mTLS dial stay
inside the transport. A `TransportPeer` without a pinned bootstrap key
(`pinned_fp = None`) is skipped, since the engine has no way to authenticate
it. `addr` is opaque to the engine; only the transport interprets it.
