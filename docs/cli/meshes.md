# `orca meshes`

Manage meshes

## `orca meshes bulk-patch`

Plan a PATCH of every meshes a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--state` | `local \| awaiting-local \| awaiting-remote \| active \| revoked` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca meshes create`

Create meshes; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--token` | `TOKEN` | yes |  | A one-time token from the other mesh's `meshes/{id}/invite`. |

## `orca meshes delete`

Delete meshes; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca meshes get`

Read meshes.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca meshes grants`

Manage grants

### `orca meshes grants list`

List the grants of one of meshes by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca meshes invite`

Manage invite

### `orca meshes invite create`

Record one of the invite of meshes by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--route` | `ROUTES...` | no |  |  |
| `--expected-ca-fp` | `EXPECTED_CA_FP` | no |  | The other mesh's CA fingerprint, from its `meshes` link code. The invite opens only to that CA. |
| `--revoke` | `REVOKE` | no |  | Revoke the unredeemed invite with this nonce instead of making one. |

## `orca meshes list`

List meshes: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--state` | `local \| awaiting-local \| awaiting-remote \| active \| revoked` | no |  |  |
| `--sort` | `name` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca meshes patch`

Set fields of meshes; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--approve` | `true \| false` | no |  | `true` approves the link and signs this mesh's grant; read-only scopes when `granted` is absent. |
| `--scope` | `GRANTED...` | no |  | Repeatable `verb:resource`, e.g. `read:workloads`. |

## `orca meshes watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--state` | `local \| awaiting-local \| awaiting-remote \| active \| revoked` | no |  |  |
| `--sort` | `name` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca meshes bulk-patch
```
