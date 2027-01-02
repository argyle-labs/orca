# TaskHost

Lists, follows and cancels a provider's long-running tasks.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `TaskHost` | `task` | 1 | — |

## Ops

### `cancel_task`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `taskId` | `string` | yes | Id the provider gave the task. |

#### Output (`ProviderTask`)

| Field | Type | Required | Description |
|---|---|---|---|
| `error` | `string or null` | no | Why the task failed. |
| `finishedAt` | `Timestamp or null` | no |  |
| `kind` | `string` | yes | Provider-defined job kind, e.g. `gc`, `verify`, `scan`. |
| `startedAt` | `Timestamp or null` | no |  |
| `state` | `TaskState` | yes | One of: `queued`, `running`, `succeeded`, `failed`, `cancelled`. |
| `target` | `string or null` | no | What the task acts on, e.g. a datastore or library. |
| `taskId` | `string` | yes | Id the provider gave the task. |

Errors: `anyhow::Error`

### `list_tasks`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `runningOnly` | `boolean` | no |  |
| `search` | `string or null` | no | Matched server-side against task kind and target. |

#### Output (`Page_for_ProviderTask`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ProviderTask[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `task_log`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `taskId` | `string` | yes | Id the provider gave the task. |

#### Output (`Page_for_TaskLogLine`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `TaskLogLine[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `task_status`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `taskId` | `string` | yes | Id the provider gave the task. |

#### Output (`ProviderTask`)

| Field | Type | Required | Description |
|---|---|---|---|
| `error` | `string or null` | no | Why the task failed. |
| `finishedAt` | `Timestamp or null` | no |  |
| `kind` | `string` | yes | Provider-defined job kind, e.g. `gc`, `verify`, `scan`. |
| `startedAt` | `Timestamp or null` | no |  |
| `state` | `TaskState` | yes | One of: `queued`, `running`, `succeeded`, `failed`, `cancelled`. |
| `target` | `string or null` | no | What the task acts on, e.g. a datastore or library. |
| `taskId` | `string` | yes | Id the provider gave the task. |

Errors: `anyhow::Error`
