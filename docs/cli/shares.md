# `orca shares`

Manage shares

## `orca shares bulk-patch`

Plan a PATCH of every shares a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--backend` | `BACKEND` | no |  |  |
| `--fstype` | `FSTYPE` | no |  |  |
| `--replication` | `REPLICATION` | no |  |  |
| `--exported` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca shares create`

Create shares; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--backend` | `BACKEND` | yes |  |  |
| `--fstype` | `FSTYPE` | yes |  |  |
| `--options` | `OPTIONS` | no | `` |  |
| `--credential` | `CREDENTIAL` | no |  | Write-only: it is never returned. |
| `--replication` | `REPLICATION` | no |  |  |
| `--sync-target` | `SYNC_TARGETS...` | no |  |  |
| `--exported` | `flag` | no | `false` |  |
| `--route` | `ROUTES...` | no |  | Repeatable: `--route kind=url` or a JSON object. |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca shares delete`

Delete shares; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca shares get`

Read shares.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca shares list`

List shares: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--backend` | `BACKEND` | no |  |  |
| `--fstype` | `FSTYPE` | no |  |  |
| `--replication` | `REPLICATION` | no |  |  |
| `--exported` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| backend` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |
| `--mesh` | `MESH` | no |  | Only rows whose home is this mesh. |

## `orca shares patch`

Set fields of shares; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--backend` | `BACKEND` | no |  |  |
| `--fstype` | `FSTYPE` | no |  |  |
| `--options` | `OPTIONS` | no |  |  |
| `--credential` | `CREDENTIAL` | no |  | A new credential; an empty value removes it. Write-only: it is never returned. |
| `--replication` | `REPLICATION` | no |  | The replication id; an empty value removes it. |
| `--sync-target` | `SYNC_TARGETS...` | no |  | Replaces the sync targets. |
| `--exported` | `true \| false` | no |  |  |
| `--route` | `ROUTES...` | no |  | Replaces the routes. A route turned off is drained: this system's placements are released. |
| `--enabled` | `true \| false` | no |  |  |
| `--repair` | `REPAIR` | no |  | Repair permission drift on each route path served here, using the mode and owner sibling shares carry. A token already run changes nothing. |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca shares watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--backend` | `BACKEND` | no |  |  |
| `--fstype` | `FSTYPE` | no |  |  |
| `--replication` | `REPLICATION` | no |  |  |
| `--exported` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| backend` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca shares bulk-patch
```
