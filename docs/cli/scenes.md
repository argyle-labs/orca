# `orca scenes`

Manage scenes

## `orca scenes bulk-patch`

Plan a PATCH of every scenes a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--area-id` | `AREA_ID` | no |  |  |
| `--active` | `true \| false` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca scenes create`

Create scenes; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--area-id` | `AREA_ID` | yes |  |  |
| `--brightness` | `BRIGHTNESS` | no | `100` |  |
| `--color-temp` | `COLOR_TEMP` | no |  |  |

## `orca scenes delete`

Delete scenes; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca scenes get`

Read scenes.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca scenes list`

List scenes: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--area-id` | `AREA_ID` | no |  |  |
| `--active` | `true \| false` | no |  |  |
| `--sort` | `name \| brightness \| created-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca scenes patch`

Set fields of scenes; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--name` | `NAME` | no |  |  |
| `--area-id` | `AREA_ID` | no |  |  |
| `--brightness` | `BRIGHTNESS` | no |  |  |
| `--color-temp` | `COLOR_TEMP` | no |  | The colour temperature; `null`, or an empty value, clears it. |
| `--active` | `true \| false` | no |  |  |

## `orca scenes watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--area-id` | `AREA_ID` | no |  |  |
| `--active` | `true \| false` | no |  |  |
| `--sort` | `name \| brightness \| created-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca scenes bulk-patch
```
