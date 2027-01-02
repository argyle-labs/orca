# `orca secret-holders`

Manage secret-holders

## `orca secret-holders create`

Create secret-holders; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--vault` | `VAULT` | yes |  |  |
| `--backend` | `BACKEND` | yes |  | The secrets source serving the vault, e.g. `onepassword`. |
| `--system-id` | `SYSTEM_ID` | yes |  |  |

## `orca secret-holders delete`

Delete secret-holders; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca secret-holders get`

Read secret-holders.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca secret-holders list`

List secret-holders: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--vault` | `VAULT` | no |  |  |
| `--system-id` | `SYSTEM_ID` | no |  |  |
| `--sort` | `id \| vault \| system-id` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca secret-holders watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--vault` | `VAULT` | no |  |  |
| `--system-id` | `SYSTEM_ID` | no |  |  |
| `--sort` | `id \| vault \| system-id` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca secret-holders create --vault <VAULT> --backend <BACKEND> --system-id <SYSTEM_ID>
```
