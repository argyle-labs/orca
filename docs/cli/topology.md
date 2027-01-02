# `orca topology`

Manage topology

## `orca topology get`

Read topology.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca topology list`

List topology: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--kind` | `system \| workload \| route \| network \| device \| share \| endpoint \| unknown` | no |  |  |
| `--status` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--system` | `SYSTEM` | no |  | Only nodes on this system workload id, and the system itself. |
| `--network` | `NETWORK` | no |  | Only nodes on this network id, and the network itself. |
| `--sort` | `kind \| name \| status \| findings` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca topology watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--kind` | `system \| workload \| route \| network \| device \| share \| endpoint \| unknown` | no |  |  |
| `--status` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--system` | `SYSTEM` | no |  | Only nodes on this system workload id, and the system itself. |
| `--network` | `NETWORK` | no |  | Only nodes on this network id, and the network itself. |
| `--sort` | `kind \| name \| status \| findings` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca topology get --id <ID>
```
