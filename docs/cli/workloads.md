# `orca workloads`

Manage workloads

## `orca workloads get`

Read workloads.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca workloads list`

List workloads: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--parent` | `PARENT` | no |  | Only the direct children of this workload id. |
| `--kind` | `machine \| vm \| lxc \| docker \| podman \| cloud \| external \| runner \| agent \| unknown` | no |  |  |
| `--member` | `true \| false` | no |  |  |
| `--plugin` | `PLUGIN` | no |  |  |
| `--state` | `running \| stopped \| paused \| asleep \| waking \| unknown` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--area-id` | `AREA_ID` | no |  |  |
| `--sort` | `name \| kind \| health \| updated-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca workloads logs`

Manage logs

### `orca workloads logs list`

List the logs of one of workloads by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## Example

```sh
orca workloads get --id <ID>
```
