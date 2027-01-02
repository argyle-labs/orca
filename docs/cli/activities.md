# `orca activities`

Manage activities

## `orca activities bulk-patch`

Plan a PATCH of every activities a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--kind` | `action \| plan` | no |  |  |
| `--state` | `pending \| running \| completed \| dismissed` | no |  |  |
| `--tool` | `TOOL` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca activities get`

Read activities.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca activities list`

List activities: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--kind` | `action \| plan` | no |  |  |
| `--state` | `pending \| running \| completed \| dismissed` | no |  |  |
| `--tool` | `TOOL` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `created-at \| updated-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca activities patch`

Set fields of activities; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--state` | `completed \| dismissed` | no |  |  |
| `--value` | `VALUES...` | no |  | Completing an action: the plain values it asks for, as `name=value`. |
| `--secret-value` | `SECRET_VALUES...` | no |  | Completing an action: the secret values it asks for, as `name=value`. Never returned or stored in a plan. |
| `--confirmation` | `CONFIRMATION` | no |  | Completing a plan: the phrase its `confirmation` asks for, when it is `typed`. |

## `orca activities watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--kind` | `action \| plan` | no |  |  |
| `--state` | `pending \| running \| completed \| dismissed` | no |  |  |
| `--tool` | `TOOL` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `created-at \| updated-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca activities bulk-patch
```
