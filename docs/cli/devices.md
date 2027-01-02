# `orca devices`

Manage devices

## `orca devices bulk-patch`

Plan a PATCH of every devices a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `network \| client \| compute \| storage \| sensor \| light \| switch \| media \| peripheral \| unknown` | no |  |  |
| `--mac` | `MAC` | no |  |  |
| `--ip` | `IP` | no |  |  |
| `--area` | `AREA` | no |  |  |
| `--claimed-by` | `CLAIMED_BY` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca devices get`

Read devices.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca devices list`

List devices: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `network \| client \| compute \| storage \| sensor \| light \| switch \| media \| peripheral \| unknown` | no |  |  |
| `--mac` | `MAC` | no |  |  |
| `--ip` | `IP` | no |  |  |
| `--area` | `AREA` | no |  |  |
| `--claimed-by` | `CLAIMED_BY` | no |  |  |
| `--sort` | `name \| kind` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca devices patch`

Set fields of devices; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--claimed-by` | `CLAIMED_BY` | no |  | The id of the user who owns the device; an empty value releases it. |

## `orca devices watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `network \| client \| compute \| storage \| sensor \| light \| switch \| media \| peripheral \| unknown` | no |  |  |
| `--mac` | `MAC` | no |  |  |
| `--ip` | `IP` | no |  |  |
| `--area` | `AREA` | no |  |  |
| `--claimed-by` | `CLAIMED_BY` | no |  |  |
| `--sort` | `name \| kind` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca devices bulk-patch
```
