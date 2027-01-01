# ScheduleHost

Lists, edits and runs a provider's own recurring jobs.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ScheduleHost` | `schedule` | 1 | — |

## Ops

### `delete_schedule`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `scheduleId` | `string` | yes | Id the provider gave the recurring job. |

#### Output

None.

Errors: `anyhow::Error`

### `list_schedules`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `search` | `string or null` | no | Matched server-side against job kind and target. |

#### Output (`Page_for_ProviderSchedule`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ProviderSchedule[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `run_schedule`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `scheduleId` | `string` | yes | Id the provider gave the recurring job. |

#### Output (`TaskRef`)

| Field | Type | Required | Description |
|---|---|---|---|
| `taskId` | `string` | yes | Id the provider gave the task. |

Errors: `anyhow::Error`

### `set_schedule`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cron` | `string` | yes |  |
| `enabled` | `boolean` | no |  |
| `kind` | `string` | yes |  |
| `scheduleId` | `string or null` | no |  |
| `target` | `string or null` | no |  |

#### Output (`ProviderSchedule`)

| Field | Type | Required | Description |
|---|---|---|---|
| `cron` | `string` | yes |  |
| `enabled` | `boolean` | yes |  |
| `kind` | `string` | yes | Provider-defined job kind, e.g. `sync`, `verify`, `prune`. |
| `lastRunAt` | `Timestamp or null` | no |  |
| `lastState` | `TaskState or null` | no | One of: `queued`, `running`, `succeeded`, `failed`, `cancelled`. |
| `scheduleId` | `string` | yes | Id the provider gave the recurring job. |
| `target` | `string or null` | no | What the job acts on, e.g. a datastore or remote. |

Errors: `anyhow::Error`
