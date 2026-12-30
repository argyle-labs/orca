# Datasets, exports and mounts

This page explains how the config repo declares storage (datasets), how storage is shared (exports), how workloads use it (mounts), and how it is replicated and cleaned up.

Status: Proposal.

## Datasets

Each dataset is one file under `datasets/`, named by its path. For example, `datasets/data/media/tv.toml` is the `data/media/tv` dataset. A dataset declares:
- `name`, and optional `aliases`
- `path`
- `primary`, and optional `secondary`
- any number of named exports
- `[dataset.replicate]`
- `[dataset.cleanup]`

References use the name, an alias, or the path, so `tv` and `data/media/tv` resolve to the same dataset. Mounts, backups and replication name the dataset, never a machine. A dataset can therefore move to a new provider or path without editing anything that uses it.

A **provider** (`primary` or `secondary`) is one of:
- a `storage` system, such as an unraid share
- a workload, such as `{ workload = "garage" }` serving S3
- an external provider, such as `{ provider = "backblaze-b2" }`

Buckets are datasets with `kind = "bucket"`. A dataset without a secondary needs no replication.

**Inheritance.** A child inherits its parent's providers. It also inherits the parent's `replicate` and exports, unless it declares its own. Declaring one replaces the inherited block and never merges with it. An inherited export is the parent's export: it has the same identity, and its subpath is the child's path. This is why a child file can be just a name and a path, like [`tv.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/data/media/tv.toml) and [`books.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/data/media/books.toml).

Examples:
- [`data.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/data.toml)
- [`data/media.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/data/media.toml)
- [`data/photos.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/data/photos.toml)
- [`backups.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/backups.toml) (several exports)
- [`backups/network.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/backups/network.toml)
- [`backups/pbs.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/backups/pbs.toml) (own `zfs-send` replicate)
- [`downloads.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/downloads.toml) (cleanup)
- [`isos.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/isos.toml)
- [`orca.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/orca.toml)
- buckets: [`s3-backups.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/s3/backups.toml), [`s3/cache.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/s3/cache.toml), [`s3/offsite.toml`](https://github.com/argyle-labs/meerkat/blob/main/datasets/s3/offsite.toml)

## Exports

`[[dataset.export]]` declares:
- a unique `name`
- `protocol`: `smb`, `nfs`, `s3`, `iscsi` or `webdav`
- `share`, `subpath`, `access` (`ro` or `rw`), `clients`
- the default credential: `user` and `password` refs
- `options` (for example, Time Machine)

SMB is the default protocol. The protocol is chosen per export, so one dataset can carry an SMB export for consumers and an NFS export for one special client.

## Mounts

**Plugin-backed workloads bind mount slots.** A plugin manifest names its mount slots and their container paths (for example a media slot, read-only, and a downloads slot). The workload binds each slot to a dataset in `[mounts]`:

```toml
[mounts]
media     = { dataset = "data/media", access = "ro" }
downloads = "downloads"
```

A bare dataset name takes the slot's default access. The table form adds `access`, `export`, `protocol`, `local` or `credential`. The workload never writes the container path.

**Plugin-less workloads and systems use `[[mount]]`.** A `[[mount]]` names a `dataset`, an `at` path, `access`, and one of:
- `export = "<name>"`, which picks a specific export
- `protocol = "smb"`, which lets orca pick that dataset's export of that protocol
- `local = true`, when the workload's system is the dataset's primary or secondary

### Mount credentials

- **Default:** a mount without `credential` uses its export's default credential.
- **Own:** `credential = { source, path }` (or `{ read, admin }`) gives a workload its own account for that mount, for example one SMB user per consumer.
- **Create and sync:** when a referenced secret does not exist, orca creates it during reconcile. It generates a value, writes it into the named source at that path, and creates the matching account on the export's server with the mount's access. From then on, rotating the secret updates the server account and remounts the consumers. orca reports drift between the secret and the account as a finding. The plan lists every item to create before anything is applied.

## Replication

`[dataset.replicate]` declares:
- `schedule` (cron)
- `method`: `rsync`, `syncthing`, `zfs-send`, `s3` or `pbs-sync`
- `verify`, `retain`, `deletes`, `conflicts`

**syncthing** replicates continuously. Its `schedule` sets orca's verification scan. orca alerts on a scan stuck for more than 1h, on pull errors, and on a missing folder path. With `deletes = "propagate"`, a deletion on one side removes the file on the other. With `conflicts = "remove-older"`, no `.sync-conflict` files are left behind.

Replication is not a backup ([backups.md](backups.md)).

**Moving a dataset's primary:** swap `primary` and `secondary`. orca checks that the new primary's copy is current, remounts the consumers from it, reverses replication, and restarts nothing.

## Cleanup

`[dataset.cleanup]` sets a schedule, `[[dataset.cleanup.rule]]` entries, and a quota.
- Each rule has a `match`: `imported`, `partial`, `stuck` or `orphan`.
- Each rule has an `after` age.
- Each rule has an `action`:
  - `delete`, with optional `keep_seeding`
  - `remediate`: a finding plus a plan
  - `quarantine`: move the file to `.quarantine`, and delete it 14 days later
- The quota sets `max`, `warn_at`, and `on_full = "pause-clients"`.

Files are held while any plugin implementing the `downloads.activity` seam reports them as active or unimported.

## Lint rules

- Names and aliases are unique across the fleet, and every reference resolves to a dataset name or alias.
- Every `[mounts]` key is a mount slot the plugin declares, and every required slot is bound. A workload with a plugin has no mount `at` path.
- Every container mount names a declared dataset. That dataset's primary, and its secondary if one is set, export it to the container's host.
- A dataset with a secondary has a `[dataset.replicate]` with a valid cron schedule and a method both providers support.
- A dataset can have any number of exports of any protocol, each with a unique name.
- A mount picks its protocol by naming an export. SMB is the default when a dataset declares a single export. The named export exists, lists the mounting system in `clients`, and supports the requested access.
- A mount names an export unless its system is the dataset's primary or secondary (`local = true`).
- The primary and the secondary can both serve every export. An s3 `endpoint` must be a declared S3 workload.
- No two exports claim the same share name, bucket or path. Uniqueness is checked over declared exports only.
- A mount without `credential` uses the export's default. A ref that may need creating requires a writable source.
- Every credential is a ref or a `{ read, admin }` pair ([secrets.md](secrets.md#credentials)).
- Cleanup: no rule deletes a file that a `downloads.activity` plugin has not confirmed as imported or abandoned. A dataset with a cleanup and a secondary sets `deletes = "propagate"`, so cleaned-up files do not come back through replication.
