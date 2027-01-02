# backups

## `backups_get`

Read backups.

REST: `GET /v1/backups/{id}` (`backups_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`BackupJob`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backups` | `integer (uint64)` | yes | How many backups the targets hold for this job. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `instance` | `string` | yes |  |
| `kind` | `string` | yes |  |
| `last` | `BackupRecord or null` | no | The newest backup across every target. |
| `targets` | `string[]` | yes | The targets (`<kind>/<name>`) this job is written to. |
| `title` | `string` | yes |  |

## `backups_list`

List backups: paged, searchable, filterable and sortable.

REST: `GET /v1/backups` (`backups_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `BackupFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_BackupSortKey or null` | no |  |

### Output (`Page_for_BackupJob`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `BackupJob[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `backups_restore_create`

Record one of the restore of backups by `id`.

REST: `POST /v1/backups/{id}/restore` (`backups_restore_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backupId` | `string or null` | no | The backup id from `runs`; the newest when omitted. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_BackupRestoreOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BackupRestoreOutput` | no | The outcome of a restore call: either it ran, or it refused pending a selection and returned the choices. |

## `backups_run_create`

Record one of the run of backups by `id`.

REST: `POST /v1/backups/{id}/run` (`backups_run_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_BackupRunOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BackupRunOutput` | no |  |

## `backups_runs_list`

List the runs of one of backups by `id`, paged.

REST: `GET /v1/backups/{id}/runs` (`backups_runs_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_BackupRecord`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `BackupRecord[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |
