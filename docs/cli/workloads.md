# `orca workloads`

Manage workloads

## `orca workloads devices`

Manage devices

### `orca workloads devices create`

Record one of the devices of workloads by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  | Why the device is bound; kept in the audit log. |
| `--dev-path` | `DEV_PATH` | yes |  | The host device; it must be on the passthrough allowlist. |

## `orca workloads exec`

Manage exec

### `orca workloads exec create`

Record one of the exec of workloads by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  | Why the command runs; kept in the audit log. |
| `--arg` | `ARG...` | no |  | Command and args; `argv[0]` must be on the lxc-exec allowlist. |
| `--timeout-ms` | `TIMEOUT_MS` | no |  |  |
| `--scope` | `SCOPE` | no |  | PVE endpoint the guest lives in; only a VM needs it. |
| `--node` | `NODE` | no |  | PVE node; for an LXC the orca member of that name runs it. |

## `orca workloads files`

Manage files

### `orca workloads files create`

Record one of the files of workloads by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  | Why the file is written; kept in the audit log. |
| `--path` | `PATH` | yes |  | Absolute destination path inside the guest. |
| `--contents` | `CONTENTS` | yes |  |  |
| `--mode` | `MODE` | no |  | POSIX mode as octal, e.g. `0640`. |
| `--owner` | `OWNER` | no |  | `user` or `user:group`. |
| `--scope` | `SCOPE` | no |  |  |
| `--node` | `NODE` | no |  |  |
| `--allow-unparseable` | `flag` | no | `false` | Push bytes that do not parse as the path's format; logged at WARN. |

## `orca workloads get`

Read workloads.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca workloads harden`

Manage harden

### `orca workloads harden create`

Record one of the harden of workloads by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--change` | `convert-to-rootless-podman \| drop-socket-mount \| drop-privileged \| drop-host-network \| drop-host-pid \| set-non-root-user \| drop-capability \| make-mount-read-only \| stop-root-daemon` | yes |  |  |
| `--target` | `TARGET` | no |  | The socket, capability or mount source the change applies to. |
| `--source-path` | `SOURCE_PATH` | no |  | The compose file or quadlet the workload is declared in. |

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
| `--mesh` | `MESH` | no |  | Only rows whose home is this mesh. |

## `orca workloads logs`

Manage logs

### `orca workloads logs list`

List the logs of one of workloads by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca workloads packages`

Manage packages

### `orca workloads packages create`

Record one of the packages of workloads by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  | Why the guest is read; kept in the audit log. |
| `--scope` | `SCOPE` | no |  |  |
| `--node` | `NODE` | no |  |  |

## `orca workloads reconcile`

Manage reconcile

### `orca workloads reconcile create`

Record one of the reconcile of workloads by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--runtime` | `RUNTIME` | no |  | Only this runtime: `docker`, `lxc`, `podman` or `nspawn`. |

## `orca workloads watch`

Stream every change to the rows a query matches, as it happens.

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

## Example

```sh
orca workloads devices create --id <ID> --reason <REASON> --dev-path <DEV_PATH>
```
