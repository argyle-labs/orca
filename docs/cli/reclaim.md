# `orca reclaim`

Manage reclaim

## `orca reclaim apply`

Apply the reclaim policy on this host. Each kind is re-inventoried and re-classified right before removal, so nothing removed was decided from a stale list; then the build cache is shrunk to its cap. Reports what was removed, what the engine refused, and the bytes measured freed. With dryRun it returns the plan and removes nothing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--provider` | `PROVIDER` | no |  | Ask only this provider. Omit to ask every provider on this host. |

## `orca reclaim monitor`

Findings for this host: filesystems below the free-space thresholds and engines holding more reclaimable space than the policy allows, each with the reclaim that fixes it, plus whether and when the policy runs on its own.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--provider` | `PROVIDER` | no |  | Ask only this provider. Omit to ask every provider on this host. |

## `orca reclaim plan`

Classify every resource on this host against the reclaim policy: what it would remove under which rule, what it keeps and why, and the bytes it expects to free. Resources a removed container frees are reconsidered when the policy is applied.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--provider` | `PROVIDER` | no |  | Ask only this provider. Omit to ask every provider on this host. |

## `orca reclaim policy`

Manage policy

### `orca reclaim policy show`

The reclaim policy in effect on this host: the most specific stored scope's policy, absent fields taking their defaults.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

### `orca reclaim policy upsert`

Replace the reclaim policy at one scope. Setting `scheduleHours` opts this host into reclaiming on its own on that interval.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--scope` | `SCOPE` | no |  | `fleet`, `class:<name>` or `member:<id>`; the most specific scope's policy applies whole. Defaults to this member. |
| `--dangling-images` | `true \| false` | no |  | Remove untagged images. Default true. |
| `--dangling-volumes` | `true \| false` | no |  | Remove anonymous volumes nothing mounts. Default true. |
| `--never-started-hours` | `NEVER_STARTED_HOURS` | no |  | Remove containers created but never started once this many hours old. 0 turns the rule off. Default 24. |
| `--unused-container-days` | `UNUSED_CONTAINER_DAYS` | no |  | Remove stopped containers nothing owns once unused this many days. 0 turns the rule off. Default 14. |
| `--unused-image-days` | `UNUSED_IMAGE_DAYS` | no |  | Remove tagged images no container uses once unused this many days, beyond the newest kept per repository. 0 turns the rule off. Default 30. |
| `--keep-tags-per-repo` | `KEEP_TAGS_PER_REPO` | no |  | Newest tagged images kept per repository regardless of age. Default 2. |
| `--orphan-volume-days` | `ORPHAN_VOLUME_DAYS` | no |  | Remove named volumes nothing owns or mounts once this many days old. 0 turns the rule off. Default 7. |
| `--unused-networks` | `true \| false` | no |  | Remove networks nothing owns or uses. Default true. |
| `--build-cache-keep-bytes` | `BUILD_CACHE_KEEP_BYTES` | no |  | Shrink the build cache to this many bytes. Default 10 GiB. |
| `--protect` | `PROTECT...` | no |  | Ids, names, image references or owner names never removed. |
| `--schedule-hours` | `SCHEDULE_HOURS` | no |  | Run this policy on its own every this many hours. Absent or 0: never runs unattended. |
| `--warn-free-pct` | `WARN_FREE_PCT` | no |  | Warn when a filesystem has less than this percent free. Default 15. |
| `--crit-free-pct` | `CRIT_FREE_PCT` | no |  | Critical when a filesystem has less than this percent free. Default 5. |
| `--warn-reclaimable-bytes` | `WARN_RECLAIMABLE_BYTES` | no |  | Warn when the policy could reclaim at least this many bytes. Default 20 GiB. |

## Example

```sh
orca reclaim apply
```
