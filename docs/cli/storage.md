# `orca storage`

Manage storage

## `orca storage detail`

Capacity/usage for a volume on a named backend. Errors if the provider is unknown or does not advertise the `usage` capability. Object stores that cannot report usage return a documented stub from the backend — this view surfaces whatever the backend implements without special-casing any kind.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--view` | `usage` | no | `usage` | Which facet to report. Defaults to `usage`. |
| `--provider` | `PROVIDER` | yes |  | Backend provider name (e.g. an object store). |
| `--id` | `ID` | yes |  | Share/volume id to report on (`s3://bucket/prefix`, …). |

## `orca storage disk`

Manage disk

### `orca storage disk overview`

Each system's fullest disk and how full it is. SMART is not reported by any provider yet.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--scope-id` | `SCOPE_ID` | no |  | The system to scope to, or none for the fleet. |

## `orca storage export`

Manage export

### `orca storage export delete`

Withdraw the export at `path` on `provider`; the data is left untouched. `dryRun` returns the before/after without writing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--provider` | `PROVIDER` | yes |  |  |
| `--path` | `PATH` | yes |  |  |

### `orca storage export update`

Create or replace the export at `path` on `provider`. Clients must be IP addresses or CIDRs no wider than /24 (v4) or /64 (v6) unless `allowUnsafe`; options come from an allowlist. `dryRun` returns the before/after without writing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--provider` | `PROVIDER` | yes |  |  |
| `--path` | `PATH` | yes |  |  |
| `--client` | `CLIENTS...` | yes |  |  |
| `--option` | `OPTIONS...` | no |  |  |
| `--fsid` | `FSID` | no |  |  |
| `--allow-unsafe` | `flag` | no |  | DANGEROUS: permits `no_root_squash`, `insecure`, `no_all_squash`, fsid `0`/`root` and clients wider than /24 (v4) or /64 (v6). |

## `orca storage exports`

What this host *serves* to the network — the NFS/SMB server exports each registered backend publishes, distinct from the shares it mounts. Backends that don't advertise the `exports` capability are skipped; per-backend failures are collected into `errors` rather than failing the whole call. Empty until a backend implements `list_exports` (nfs reading `/etc/exports` / `showmount -e`, unraid reading share config).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--provider` | `PROVIDER` | no |  | Restrict enumeration to a single backend by provider name. Empty = all backends that advertise the `exports` capability. |

## `orca storage list`

Every storage backend registered with this daemon, with the capabilities each advertises. Empty before any storage adapter has bootstrapped.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca storage lock`

Lease a path on this member so the storage quota janitor leaves it, everything under it and anything containing it alone until the lease expires or is unlocked. Without orca, holding an exclusive flock on an `.orca-in-use` file inside a directory protects it the same way.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--path` | `PATH` | yes |  |  |
| `--holder` | `HOLDER` | yes |  | Who holds the lease, e.g. a job or user name. |
| `--ttl-secs` | `TTL_SECS` | no |  | Lease length. Default 1h; capped by the quota config's `maxLeaseSecs` (default 24h). |

## `orca storage lock`

Manage lock

### `orca storage lock list`

Storage leases on this member.

### `orca storage lock reset`

Move a corrupt lease file aside (as a uniquely named `.corrupt` file) and start with no leases. Every lease it held is dropped.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

## `orca storage mount`

Manage mount

### `orca storage mount create`

Author a new mount placement. A placement owns no routes — it references a share, whose canonical route set is the failover truth. Errors if the host already has a placement with the same `name` (`UNIQUE(host, name)`), or — the multi-mount guard — a placement already targeting the same `(host, target)`, unless `--force`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | Per-host `name` label for the placement (unique per `host`). |
| `--share-id` | `SHARE_ID` | yes |  | The `shares.id` this placement mounts. |
| `--host` | `HOST` | yes |  | Target host (system id) — the host whose convergence loop materializes it. |
| `--target` | `TARGET` | yes |  | Absolute mountpoint on `host`. |
| `--remount-policy` | `REMOUNT_POLICY` | no |  | Serialized remount policy (per-placement host behaviour). |
| `--guest` | `GUEST` | no |  | Apply this placement INSIDE a guest (an LXC vmid or VM name) hosted on `host`, rather than mounting on the host filesystem. When set, `host`'s convergence loop hands the placement to a `GuestMountApplier` (e.g. the proxmox plugin renders an `lxc.mount.entry` so an unprivileged guest gets the share mounted, lifecycle-tied to the guest). Omit for a host mount. |
| `--force` | `flag` | no |  | Override the multi-mount guard: allow authoring a second placement whose `(host, target)` collides with an existing one. Off by default — stacking two mounts at one target is an anomaly the write path blocks. |

### `orca storage mount delete`

Remove a mount placement by `id`. Idempotent — a missing id reports `changed: false`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  | Placement uuidv7 `id` to remove. |

### `orca storage mount detail`

A single placement by `id`, or by its per-host `(host, name)` pair.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | no |  | Placement uuidv7 `id`. Preferred; unambiguous. |
| `--host` | `HOST` | no |  | Host (system id) — with `--name`, resolves the per-host-unique placement. |
| `--name` | `NAME` | no |  | Per-host `name` label — with `--host`, resolves the placement. |

### `orca storage mount list`

Every mount placement, oldest-authored order stable by `(host, name)`, as a plain array of the reference-object view. Optionally scoped to one host.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--host` | `HOST` | no |  | Restrict to placements targeting a single host (system id). Omit for all. |

### `orca storage mount overview`

Every mount for the fleet or one system, with its sources in rank order, its health and the fix for any that is not mounted.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--scope-id` | `SCOPE_ID` | no |  | The system to scope to, or none for the fleet. |

### `orca storage mount update`

Edit a mount placement or drive one of the mount imperatives. `action` omitted → PATCH the `mounts` placement row (CRUD); `apply` / `unmount` / `recover` → the autofs-backed imperatives, byte-for-byte unchanged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `apply \| unmount \| recover` | no |  | Imperative action. Omit to edit the `mounts` placement row (CRUD update). |
| `--id` | `ID` | no |  | Placement uuidv7 `id` (the row PK). With `action` omitted, the row to edit. With `action=apply` or `action=unmount`, the placement being ADDRESSED: orca acts on the host that row declares as its owner, not on whichever daemon took the call (#647). |
| `--name` | `NAME` | no |  | New per-host `name` label for this placement (unique per `host`). |
| `--share-id` | `SHARE_ID` | no |  | New `shares.id` this placement mounts. |
| `--host` | `HOST` | no |  | New target host (system id) for this placement. |
| `--target` | `TARGET` | no |  | New absolute mountpoint on `host`; also the `action=unmount` target. With `action=unmount --id`, optional — it defaults to the addressed placement's own target, and overrides it when given. |
| `--remount-policy` | `REMOUNT_POLICY` | no |  | New serialized remount policy for this placement. |
| `--enabled` | `true \| false` | no |  | Enable/disable this placement. |
| `--trigger` | `true \| false` | no |  | `action=apply`: immediately trigger each declared mountpoint after rendering so shares come up now. Defaults to true. |
| `--provider` | `PROVIDER` | no |  | `action=unmount`: backend provider name (e.g. `nfs`, `smb`). |
| `--health-timeout-secs` | `HEALTH_TIMEOUT_SECS` | no |  | `action=recover`: per-target liveness-probe timeout in seconds. Defaults to 5. |

### `orca storage mount view`

One mount: its sources in rank order, its health, where it is mounted and how.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--mount-id` | `MOUNT_ID` | yes |  | The mount. |

## `orca storage overview`

Storage for the fleet or one system: each system's disk use and mount count, mounts and shares at a glance, disks filling up as attention, and this system's disk use over time.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--scope-id` | `SCOPE_ID` | no |  | The system to scope to, or none for the fleet. |

## `orca storage quota`

Manage quota

### `orca storage quota config`

Manage config

#### `orca storage quota config upsert`

Replace the storage quota config at one scope after validating it: bases may not be `/`, `$HOME`, its ancestors or system directories (fleet and class bases are checked for shape only, as existence is per member), the floor is capped at 90%, and every root must be a valid path or glob. Only rows this member wrote count; replicated rows are ignored.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--scope` | `SCOPE` | no |  | `fleet`, `class:<name>` (e.g. `class:ci-runner`) or `member:<id>`; the most specific scope wins per field and per path class. Defaults to this member. |
| `--enabled` | `true \| false` | no |  | Run the janitor on the scheduler. The verbs work whenever budgets exist. |
| `--bases` | `BASES...` | no |  | Directories every root must resolve strictly inside. `/`, `$HOME`, its ancestors and system directories are refused. The most specific scope that sets bases replaces every broader scope's bases. |
| `--floor-pct` | `FLOOR_PCT` | no |  | Minimum free space per volume, percent of its size. Default 15, max 90. |
| `--floor-min-age-secs` | `FLOOR_MIN_AGE_SECS` | no |  | Floor eviction only takes items untouched for at least this long. Default 6h. |
| `--floor-max-bytes` | `FLOOR_MAX_BYTES` | no |  | Most bytes floor eviction may delete per run. Default 50 GiB. |
| `--floor-max-units` | `FLOOR_MAX_UNITS` | no |  | Most items floor eviction may delete per run. Default 20. |
| `--budgets` | `BUDGETS...` | no |  | Per-class budgets. On the CLI, one JSON object per flag: `--budgets '{"class":"cargo-target","budgetBytes":1,"roots":["~/code/*/target"]}'`. |
| `--build-cache-keep-bytes` | `BUILD_CACHE_KEEP_BYTES` | no |  | Prune every container runtime's build cache down to this many bytes on every run. Absent leaves build caches alone. `dockerBuildCacheKeepBytes` is read as an alias so rows stored under the earlier key still apply. |
| `--prune-dangling-images` | `true \| false` | no |  | Remove every container runtime's dangling images on every run. |
| `--max-lease-secs` | `MAX_LEASE_SECS` | no |  | Longest `storage.lock` lease this member grants. Default 24h. |
| `--auto-apply` | `true \| false` | no |  | Let the scheduled janitor delete on its own. Default false: it proposes the plan to a grant holder, who applies it with `storage.quota.enforce`. |

### `orca storage quota enforce`

Delete items older than their class's max age, then least-recently-used items in rebuildable path classes (`cargo-target`, `ci-cache`, `sccache`, `tmp`) until every class is within budget, then (bounded by min age and per-run caps) until every volume is above the free floor. Never touches anything outside a declared root, and skips items whose cargo/CI lock is held. With `buildCacheKeepBytes` set, also prunes the build cache of every container runtime that supports it; with `pruneDanglingImages`, removes their dangling images. `dryRun` lists exactly what would be deleted and deletes nothing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

### `orca storage quota list`

Usage of each declared path class against its budget, and free space of every volume a root lives on against the free floor. Reads only; results are cached for a minute.

## `orca storage replication`

Manage replication

### `orca storage replication create`

Register a new storage.replication endpoint. Errors if `name` is already taken.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--id` | `ID` | yes |  |  |
| `--provider` | `PROVIDER` | yes |  |  |
| `--folder` | `FOLDER` | yes |  |  |
| `--mode` | `MODE` | no |  |  |
| `--source` | `SOURCE` | no |  |  |
| `--members` | `MEMBERS` | no |  |  |
| `--route` | `ROUTES...` | no |  | Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`. |

### `orca storage replication delete`

Remove a registered storage.replication endpoint. Idempotent.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |

### `orca storage replication detail`

Detail for one replication relationship, folding in its observed [`ReplicationStatus`](storage::ReplicationStatus) with per-member mode, connection, state and errors, resolved host-local on read.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--name` | `NAME` | yes |  | The relationship's role label (the `replications` PK). |

### `orca storage replication list`

List registered storage.replication endpoints.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max endpoints to return this page (clamped to [1, 200]; default 50) |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

### `orca storage replication overview`

Every replication pair for the fleet or one system: its engine, folder and where each copy lives. A pair whose sync state no adapter reports is attention.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--scope-id` | `SCOPE_ID` | no |  | The system to scope to, or none for the fleet. |

### `orca storage replication reconcile`

Put the provider in the relationship's declared mode: set each member's mode, share the folder with every member and connect them. `dryRun` returns the audit findings reconcile would fix without changing anything.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | The relationship's role label (the `replications` PK). |

### `orca storage replication repair`

Apply one repair to a replicated folder on every member: `rescan`, `clear_errors` (retry and clear pull errors) or `recreate_path` (create a missing folder path). Returns the change and the audit afterwards. `dryRun` returns the current audit without changing anything.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | The relationship's role label (the `replications` PK). |
| `--action` | `rescan \| clear-errors \| recreate-path` | yes |  | `rescan` rescans the folder on every member; `clear_errors` retries failed pulls and clears the errors list; `recreate_path` creates the folder path where it is missing. |

### `orca storage replication update`

Modify an existing storage.replication endpoint. PATCH semantics — must already exist.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--id` | `ID` | no |  |  |
| `--provider` | `PROVIDER` | no |  |  |
| `--folder` | `FOLDER` | no |  |  |
| `--mode` | `MODE` | no |  |  |
| `--source` | `SOURCE` | no |  |  |
| `--members` | `MEMBERS` | no |  |  |
| `--route` | `ROUTES...` | no |  | Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged. |
| `--enabled` | `true \| false` | no |  |  |

## `orca storage unlock`

Release a storage lease by id.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  | The lease id, from `storage lock`. |

## Example

```sh
orca storage detail --provider <PROVIDER> --id <ID>
```
