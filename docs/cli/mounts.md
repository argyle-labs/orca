# `orca mounts`

Manage mounts

## `orca mounts bulk-patch`

Plan a PATCH of every mounts a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--share-id` | `SHARE_ID` | no |  |  |
| `--host` | `HOST` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca mounts create`

Create mounts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--share-id` | `SHARE_ID` | yes |  |  |
| `--host` | `HOST` | no |  | The system to mount on; this one when omitted. |
| `--target` | `TARGET` | yes |  |  |
| `--guest` | `GUEST` | no |  |  |
| `--remount-policy` | `REMOUNT_POLICY` | no |  |  |
| `--force` | `flag` | no | `false` | Allow a second mount at a target the system already mounts. |

## `orca mounts delete`

Delete mounts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca mounts get`

Read mounts.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca mounts list`

List mounts: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--share-id` | `SHARE_ID` | no |  |  |
| `--host` | `HOST` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| host` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca mounts patch`

Set fields of mounts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--share-id` | `SHARE_ID` | no |  |  |
| `--target` | `TARGET` | no |  |  |
| `--guest` | `GUEST` | no |  | An empty value removes it. |
| `--enabled` | `true \| false` | no |  |  |
| `--remount-policy` | `REMOUNT_POLICY` | no |  |  |

## `orca mounts remount`

Manage remount

### `orca mounts remount create`

Record one of the remount of mounts by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca mounts watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--share-id` | `SHARE_ID` | no |  |  |
| `--host` | `HOST` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| host` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca mounts bulk-patch
```
