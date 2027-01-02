# `orca backups`

Manage backups

## `orca backups get`

Read backups.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca backups list`

List backups: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--kind` | `KIND` | no |  |  |
| `--instance` | `INSTANCE` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `kind \| instance` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca backups restore`

Manage restore

### `orca backups restore create`

Record one of the restore of backups by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--backup-id` | `BACKUP_ID` | no |  | The backup id from `runs`; the newest when omitted. |

## `orca backups run`

Manage run

### `orca backups run create`

Record one of the run of backups by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca backups runs`

Manage runs

### `orca backups runs list`

List the runs of one of backups by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca backups watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--kind` | `KIND` | no |  |  |
| `--instance` | `INSTANCE` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `kind \| instance` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca backups get --id <ID>
```
