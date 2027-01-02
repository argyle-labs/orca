# `orca areas`

Manage areas

## `orca areas bulk-patch`

Plan a PATCH of every areas a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `home \| floor \| room \| unknown` | no |  |  |
| `--parent-id` | `PARENT_ID` | no |  | Only the areas directly inside this one. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca areas create`

Create areas; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | The area's unique name. |
| `--kind` | `home \| floor \| room \| unknown` | no |  |  |
| `--parent` | `PARENT` | no |  | The id or name of the parent; an empty value removes it. |

## `orca areas delete`

Delete areas; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca areas get`

Read areas.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca areas list`

List areas: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `home \| floor \| room \| unknown` | no |  |  |
| `--parent-id` | `PARENT_ID` | no |  | Only the areas directly inside this one. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| kind` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca areas patch`

Set fields of areas; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--name` | `NAME` | no |  | A new name; areas inside it follow it. |
| `--kind` | `home \| floor \| room \| unknown` | no |  |  |
| `--parent` | `PARENT` | no |  | The id or name of the parent; an empty value removes it. |

## `orca areas watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `home \| floor \| room \| unknown` | no |  |  |
| `--parent-id` | `PARENT_ID` | no |  | Only the areas directly inside this one. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| kind` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca areas bulk-patch
```
