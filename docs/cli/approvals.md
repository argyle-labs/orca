# `orca approvals`

Manage approvals

## `orca approvals bulk-patch`

Plan a PATCH of every approvals a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--tool` | `TOOL` | no |  |  |
| `--state` | `pending \| approved \| denied \| expired \| executed` | no |  |  |
| `--requester-user-id` | `REQUESTER_USER_ID` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca approvals get`

Read approvals.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca approvals list`

List approvals: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--tool` | `TOOL` | no |  |  |
| `--state` | `pending \| approved \| denied \| expired \| executed` | no |  |  |
| `--requester-user-id` | `REQUESTER_USER_ID` | no |  |  |
| `--sort` | `id` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca approvals patch`

Set fields of approvals; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--decision` | `approve \| deny` | no |  |  |

## `orca approvals watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--tool` | `TOOL` | no |  |  |
| `--state` | `pending \| approved \| denied \| expired \| executed` | no |  |  |
| `--requester-user-id` | `REQUESTER_USER_ID` | no |  |  |
| `--sort` | `id` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca approvals bulk-patch
```
