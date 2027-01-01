# Storage seam: shares, replication, backup safety

One core seam covers shares, replication and backup safety. Syncthing, NFS,
SMB, garage and S3 plugins implement it, so the same verbs work for every
provider. Types live in the `storage` crate (re-exported as
`plugin_toolkit::storage`); verbs live in `system-storage` and `backup`.

## Shares

Shares are the v1 `shares` resource; see [`api-v1.md`](api-v1.md#share). A
plugin implements `StorageBackend::list_shares`, advertises
`StorageCapability::List`, and registers with `Plugin::storage(..)`.

## Replication

A `storage.replication` row names a `provider`, a `folder`, a `mode` and its
members:

- `mode`: `bidirectional` (the default when empty) or `one_way` with `source`
  set to the sending member.
- `members`: comma-separated endpoint ids or names (`willow,maple`). When empty,
  the row's routes are sent instead.

Core sends each member as a `ReplicationMember { endpoint, route }`. A provider
resolves `endpoint` against its registered endpoints first and falls back to
matching `route` against those endpoints' routes. A route is never used as an
endpoint name.

A plugin implements `ReplicationStatusProvider` and registers with
`Plugin::replication(..)`:

| Method | What it does |
|---|---|
| `status(folder, members)` | Returns `ReplicationStatus` with one `MemberStatus` per member: `mode` (`send_receive`, `send_only`, `receive_only`), `connected`, `shared`, `state` (`idle`, `scanning`, `syncing`, `path_missing`, `error`, `unknown`), `state_since_ms` and `errors` (path and message). |
| `reconcile(folder, members, mode)` | Puts the provider in the declared mode: sets each member's mode, shares the folder with every member and connects them. |
| `repair(folder, members, action)` | `rescan`, `clear_errors` (retry failed pulls and clear the errors list) or `recreate_path` (create a missing folder path). |

The `storage-replication` audit checks the status against the declared mode and raises an alert per failing relationship. `bidirectional` passes only when every member is `send_receive`, shared with every member, connected, idle, has its folder path and has 0 errors. `one_way` expects the source `send_only` and every other member `receive_only`; the source must be a declared member. A relationship with no members, no answering provider or a member the provider does not report fails.

Replication detail, reconcile and repair have no v1 operation yet; `shares`
will absorb them. See
[storage.replication.detail](dev/api-cutover-gaps/slices/storage.md#storagereplicationdetail),
[reconcile](dev/api-cutover-gaps/slices/storage.md#storagereplicationreconcile) and
[repair](dev/api-cutover-gaps/slices/storage.md#storagereplicationrepair).

The mount failover gate runs the same audit. A share whose `replication`
relationship fails it never swaps its active route.

## Backup safety

Every backup commit records `payloadDigest`: `sha256:` over the payload tree
(sorted relative paths, each with its file's sha256).

The `backup-safety` audit raises an alert per kind/instance that fails one of
these checks. Test restore has no v1 operation yet; see
[backup.verify](dev/api-cutover-gaps/slices/storage.md#backupverify).

The checks:

| Check | Passes when |
|---|---|
| `sharedStorage` | A backup sits on a target marked `shared`. |
| `replicated` | That target lies under a mounted share whose replication passes the replication audit. |
| `checksum` | The newest backup recorded a `payloadDigest`. |
| `testRestore` | The newest test-restore result passed. |
| `copies` | Live data plus every verified holder is at least 3. |
| `media` | Copies sit on at least 2 storage members. |
| `offsite` | Always `gap` until an offsite storage provider exists (#1707). |

An entry passes when no check is `fail`. A `gap` is shown and never counted as
satisfied.
