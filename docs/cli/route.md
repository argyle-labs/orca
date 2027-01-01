# `orca route`

Manage route

## `orca route bulk-patch`

Plan a PATCH of every route a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--target` | `TARGET` | no |  | The id of the workload the route publishes. |
| `--fqdn` | `FQDN` | no |  | Routes whose internal DNS name is this name or ends with it. |
| `--public` | `true \| false` | no |  | Only routes with (`true`) or without (`false`) a public name. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no |  | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca route create`

Create route; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--target` | `TARGET` | yes |  | The id of the workload to publish. |
| `--fqdn` | `FQDN` | no |  |  |
| `--lan` | `LAN` | no |  |  |
| `--tailnet` | `TAILNET` | no |  |  |
| `--public` | `PUBLIC` | no |  |  |
| `--proxy` | `PROXY` | no |  | The proxy upstream as JSON, e.g. `{"scheme":"http","port":32400}`. |

## `orca route delete`

Delete route; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca route get`

Read route.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca route list`

List route: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--target` | `TARGET` | no |  | The id of the workload the route publishes. |
| `--fqdn` | `FQDN` | no |  | Routes whose internal DNS name is this name or ends with it. |
| `--public` | `true \| false` | no |  | Only routes with (`true`) or without (`false`) a public name. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `target \| fqdn` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca route patch`

Set fields of route; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--fqdn` | `FQDN` | no |  |  |
| `--lan` | `LAN` | no |  |  |
| `--tailnet` | `TAILNET` | no |  |  |
| `--public` | `PUBLIC` | no |  |  |
| `--proxy` | `PROXY` | no |  | The proxy upstream as JSON, e.g. `{"scheme":"http","port":32400}`. |

## Example

```sh
orca route bulk-patch
```
