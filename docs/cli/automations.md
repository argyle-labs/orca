# `orca automations`

Manage automations

## `orca automations bulk-patch`

Plan a PATCH of every automations a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--enabled` | `true \| false` | no |  | Only automations that are on, or off. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca automations create`

Create automations; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | The automation's unique name. |
| `--description` | `DESCRIPTION` | no |  | The description; an empty value removes it. |
| `--enabled` | `true \| false` | no |  |  |
| `--mode` | `single \| restart \| queued \| parallel \| unknown` | no |  |  |
| `--definition` | `DEFINITION` | no |  | The definition in the provider's own format. |

## `orca automations delete`

Delete automations; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca automations get`

Read automations.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca automations list`

List automations: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--enabled` | `true \| false` | no |  | Only automations that are on, or off. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca automations patch`

Set fields of automations; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--name` | `NAME` | no |  | A new name. |
| `--description` | `DESCRIPTION` | no |  | The description; an empty value removes it. |
| `--enabled` | `true \| false` | no |  |  |
| `--mode` | `single \| restart \| queued \| parallel \| unknown` | no |  |  |
| `--definition` | `DEFINITION` | no |  | The definition in the provider's own format. |

## `orca automations watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--enabled` | `true \| false` | no |  | Only automations that are on, or off. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca automations bulk-patch
```
