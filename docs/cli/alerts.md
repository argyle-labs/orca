# `orca alerts`

Manage alerts

## `orca alerts bulk-patch`

Plan a PATCH of every alerts a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--key` | `KEY` | no |  |  |
| `--source` | `SOURCE` | no |  |  |
| `--kind` | `KIND` | no |  |  |
| `--subject` | `SUBJECT` | no |  |  |
| `--severity` | `info \| warn \| error \| critical` | no |  |  |
| `--actionable` | `true \| false` | no |  |  |
| `--audience` | `user \| system` | no |  |  |
| `--state` | `active \| dismissed \| suppressed \| resolved` | no |  |  |
| `--user-id` | `USER_ID` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca alerts create`

Create alerts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--key` | `KEY` | yes |  |  |
| `--source` | `SOURCE` | yes |  |  |
| `--kind` | `KIND` | no | `` |  |
| `--subject` | `SUBJECT` | no | `` |  |
| `--source-ref` | `SOURCE_REF` | no |  |  |
| `--severity` | `info \| warn \| error \| critical` | yes |  |  |
| `--actionable` | `flag` | no | `false` |  |
| `--fix` | `FIX` | no |  |  |
| `--title` | `TITLE` | yes |  |  |
| `--body` | `BODY` | no |  |  |
| `--user-id` | `USER_ID` | no |  |  |

## `orca alerts get`

Read alerts.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca alerts list`

List alerts: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--key` | `KEY` | no |  |  |
| `--source` | `SOURCE` | no |  |  |
| `--kind` | `KIND` | no |  |  |
| `--subject` | `SUBJECT` | no |  |  |
| `--severity` | `info \| warn \| error \| critical` | no |  |  |
| `--actionable` | `true \| false` | no |  |  |
| `--audience` | `user \| system` | no |  |  |
| `--state` | `active \| dismissed \| suppressed \| resolved` | no |  |  |
| `--user-id` | `USER_ID` | no |  |  |
| `--sort` | `severity \| created-at \| updated-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca alerts patch`

Set fields of alerts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--remediate` | `flag` | no | `false` | Plan the alert's automatic remediation; apply the returned plan with `activities.patch`. |
| `--state` | `active \| dismissed \| suppressed \| resolved` | no |  | `dismissed` acknowledges it and dismisses it at its source when the source can; `suppressed` ignores it for good. |

## `orca alerts watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--key` | `KEY` | no |  |  |
| `--source` | `SOURCE` | no |  |  |
| `--kind` | `KIND` | no |  |  |
| `--subject` | `SUBJECT` | no |  |  |
| `--severity` | `info \| warn \| error \| critical` | no |  |  |
| `--actionable` | `true \| false` | no |  |  |
| `--audience` | `user \| system` | no |  |  |
| `--state` | `active \| dismissed \| suppressed \| resolved` | no |  |  |
| `--user-id` | `USER_ID` | no |  |  |
| `--sort` | `severity \| created-at \| updated-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca alerts bulk-patch
```
