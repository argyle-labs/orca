# Host reclaim

Host reclaim frees disk held by container engines: containers, images,
volumes, networks and build cache. Core owns the policy, the classifier,
the schedule and the verbs. An engine plugin implements the `host_reclaim`
seam and only reports and removes what it is told to.

## Operations

The v1 API has no host reclaim operations yet. Each is a gap, linked below.

| Operation | Role | What it does |
| --- | --- | --- |
| [inventory](dev/api-cutover-gaps/slices/storage.md#hostinventory) | any | Every resource on the host's engines: kind, state (`running`, `stopped`, `never_started`, `dangling`, `tagged`, `present`), age, unique and shared bytes, owner, users, labels, and any protection the provider reports. |
| [usage](dev/api-cutover-gaps/slices/storage.md#hostusage) | any | Filesystem capacity and per-kind engine totals. |
| [plan](dev/api-cutover-gaps/slices/storage.md#reclaimplan) | any | Classifies every resource against the policy: what would go under which rule, what stays and why, and the bytes expected. |
| [apply](dev/api-cutover-gaps/slices/storage.md#reclaimapply) | admin | Applies the policy. A dry run returns the plan and removes nothing. |
| [monitor](dev/api-cutover-gaps/slices/storage.md#reclaimmonitor) | any | Free-space and reclaimable-space findings with the reclaim that fixes them, and the schedule. |
| [policy show](dev/api-cutover-gaps/slices/storage.md#reclaimpolicyshow) | any | The policy in effect on this host. |
| [policy upsert](dev/api-cutover-gaps/slices/storage.md#reclaimpolicyupsert) | admin | Stores the policy at `fleet`, `class:<name>` or `member:<id>`; the most specific scope applies whole. |

## Policy

| Field | Default | ReclaimRule |
| --- | --- | --- |
| `danglingImages` | `true` | Untagged images. |
| `danglingVolumes` | `true` | Anonymous volumes nothing mounts. |
| `neverStartedHours` | `24` | Containers created but never started, older than this. |
| `unusedContainerDays` | `14` | Stopped containers nothing owns, unused this long. |
| `unusedImageDays` | `30` | Tagged images nothing uses, unused this long, beyond the newest kept per repository. |
| `keepTagsPerRepo` | `2` | Newest tagged images per repository that always stay. |
| `orphanVolumeDays` | `7` | Named volumes with no owner and no user, created this long ago. |
| `unusedNetworks` | `true` | Networks nothing owns or uses. |
| `buildCacheKeepBytes` | 10 GiB | Build cache is shrunk to this cap. |
| `protect` | empty | Ids, names, image references or owner names that always stay. |
| `scheduleHours` | unset | Opt-in: run the policy unattended this often. |
| `warnFreePct` / `critFreePct` | `15` / `5` | Monitor thresholds per filesystem. |
| `warnReclaimableBytes` | 20 GiB | Monitor warns when the plan would free this much. |

A `0` age turns that rule off.

Always kept, with the reason reported: anything on the protect list or
protected by its provider, anything whose owner the provider could not
resolve, anything belonging to a managed stack, anything with an `orca.*`
label, anything running, and anything another resource uses. Containers,
named volumes and networks of an unmanaged project also stay. An owner the
provider cannot resolve protects only that resource; it never stops the rest
of the run.

## Apply

Apply never replays a list. For each kind in turn (containers, images,
volumes, networks) it takes a fresh inventory, classifies it, and removes
that kind's candidates. A container removed first frees its image for the
image pass. The engine's refusals are reported as skipped. Then the build
cache is pruned to its cap. Bytes freed are the provider's measured bytes
per removal (a removal it could not measure is counted as unmeasured, one
already gone counts as zero) plus the measured build cache change, and the report adds the
free space each filesystem gained.

## Monitor

The `reclaim` diagnostics provider reports a finding when a filesystem drops
below the free-space thresholds or the plan would free more than
`warnReclaimableBytes`; each carries the `reclaim-apply` repair, which runs
only when confirmed. With `scheduleHours` set, the daemon applies the policy
on that interval.

The storage quota janitor's `buildCacheKeepBytes` and `pruneDanglingImages`
steps run through the same seam.

## The `host_reclaim` seam

A plugin registers a provider with `Plugin::host_reclaim`. Ops:

- `inventory` → `HostInventory`
- `usage` → `HostUsage`
- `remove(RemoveRequest)` → one `RemovalResult` per resource, each removed
  independently and without force, with the bytes it freed
- `prune_build_cache(BuildCachePruneRequest)` → sizes before and after, bytes
  freed, and the bytes still held by images or running builds
