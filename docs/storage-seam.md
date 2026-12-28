# Storage seam: shares, replication, backup safety

One core seam covers shares, replication and backup safety. Syncthing, NFS,
SMB, garage and S3 plugins implement it, so the same verbs work for every
provider. Types live in the `storage` crate (re-exported as
`plugin_toolkit::storage`); verbs live in `system-storage` and `backup`.

## Shares

`storage.share.list --live` lists what every registered `StorageBackend`
exposes through `list_shares`. Each row is a `storage::Share`:

| Field | Meaning |
|---|---|
| `id` | Stable id within the provider. |
| `kind` | `folder` (Syncthing), `export` (NFS), `share` (SMB), `bucket` (S3/garage). |
| `path` | Path the share holds on the serving side. |
| `members` | Endpoint ids or names that hold or are granted the share. |
| `access` | `read_write`, `read_only` or `unknown`. |
| `health` | `healthy`, `degraded` or `unknown`. |
| `source`, `target`, `fstype`, `mounted` | Mount view of the share. |

A plugin implements `StorageBackend::list_shares`, advertises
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

Verbs:

| Verb | What it does |
|---|---|
| `storage.replication.detail` | The row plus the live `ReplicationStatus`. |
| `storage.replication.audit` | Checks the status against the declared mode. `bidirectional` passes only when every member is `send_receive`, shared with every member, connected, idle, has its folder path and has 0 errors. `one_way` expects the source `send_only` and every other member `receive_only`; the source must be a declared member. A relationship with no members, no answering provider or a member the provider does not report fails. Returns every failed check. |
| `storage.replication.reconcile` | Calls the provider's `reconcile`, then returns the new audit. `dryRun` returns the current audit only. |
| `storage.replication.repair` | Calls the provider's `repair` with `--action`, then returns the new audit. `dryRun` returns the current audit only. |

The mount failover gate runs the same audit. A share whose `replication`
relationship fails it never swaps its active route.

## Backup safety

Every backup commit records `payloadDigest`: `sha256:` over the payload tree
(sorted relative paths, each with its file's sha256).

| Verb | What it does |
|---|---|
| `backup.verify` | Test restore. Copies the newest backup of each kind/instance into scratch, compares the copy's digest with `payloadDigest`, records the result beside the backup and removes the scratch copy. Schedule it with a `schedule` row whose job is `backup.verify`. |
| `backup.audit` | One entry per kind/instance with these checks. |

`backup.audit` checks:

| Check | Passes when |
|---|---|
| `sharedStorage` | A backup sits on a target marked `shared`. |
| `replicated` | That target lies under a mounted share whose replication passes `storage.replication.audit`. |
| `checksum` | The newest backup recorded a `payloadDigest`. |
| `testRestore` | The newest `backup.verify` result passed. |
| `copies` | Live data plus every verified holder is at least 3. |
| `media` | Copies sit on at least 2 storage members. |
| `offsite` | Always `gap` until an offsite storage provider exists (#1707). |

An entry passes when no check is `fail`. A `gap` is shown and never counted as
satisfied.
