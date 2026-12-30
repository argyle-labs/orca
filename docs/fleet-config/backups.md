# Backups, 3-2-1 and restore testing

This page explains how the config repo declares backups, how orca enforces 3-2-1, and how restores are proven.

Status: Proposal.

## Shared pieces: `backups/`

**Targets** (`backups/targets/<name>.toml`) say where backups go. A target is a dataset, plus the export or protocol used to reach it, plus a `method`: `restic`, `rsync`, `pbs` or `copy`. It also carries a password ref where the method encrypts, and a `path` template such as `machines/{system}`.
- [`local.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/targets/local.toml): restic over the backups dataset's SMB export
- [`local-smb.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/targets/local-smb.toml): rsync into a per-system folder
- [`s3.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/targets/s3.toml): restic into a garage bucket
- [`pbs.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/targets/pbs.toml): a Proxmox Backup Server datastore
- [`offsite.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/targets/offsite.toml): an encrypted copy in an external bucket

Offsite storage is always a backup target. A dataset never marks itself as a backup. The bucket behind the offsite target is marked `offsite = true` ([`s3/offsite.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/s3/offsite.toml)).

**Types** (`backups/types/<name>.toml`) say how a kind of thing is backed up. Each type has a `method`, a `verify` mode, and defaults for schedule and retention.
- [`files.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/types/files.toml): restic of paths
- [`postgres.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/types/postgres.toml): a consistent `pg_dump`, then shipped to the target
- [`guest.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/types/guest.toml): vzdump of a VM or LXC
- [`config.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/types/config.toml): device config export from switches and the gateway
- [`plugin.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/types/plugin.toml): the plugin's own backup verb

**Policy:** [`policy.toml`](https://github.com/argyle-labs/meerkat/blob/main/backups/policy.toml) sets `copies`, `media` and `offsite`.

## Per-workload backups

Each workload declares its own `[[backup]]` entries. An entry names a `type` and `targets`, plus what to back up: `paths` (for example `appdata`) or a `dataset`. It may also override the `schedule`. See [`immich.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/workloads/immich.toml), which backs up a database, appdata and a photo dataset.

Replication to a secondary is not a backup. A replicated dataset still needs its own `[[backup]]`.

## 3-2-1

Live data does not count as a backup. Each `[[backup]]` needs:
- at least 2 targets
- on at least 2 media
- with at least 1 offsite

That makes 3 copies including the live one.

orca runs each backup on its schedule and verifies it. It reports a missed or failed run as a finding with a fix.

## Restore testing

A type with `verify = "restore-test"` is restored on a schedule (weekly for postgres) into a scratch destination: a scratch path for files, a scratch database for dumps. The restore seam's destination override guarantees that a restore test never touches live data. A failed restore test is a finding on that workload.

**Restoring for real:** use the same restore verb with the live destination. orca plans the restore, and the plan waits for approval because it is destructive.

## Lint rules

- Every workload with data has a `[[backup]]`.
- Each `[[backup]]` names a declared type and declared targets.
- The targets satisfy the 3-2-1 policy: at least 2 targets on at least 2 media, with at least 1 offsite. Live data does not count.
- A target's export exists, and the system running the backup is in its `clients`.
- The method works over the target's protocol. For example, pbs needs its own datastore, and rsync cannot write to s3.
