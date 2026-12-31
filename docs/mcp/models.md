# models

## `models_bulk_patch`

Plan a PATCH of every models a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ModelChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ModelFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `models_create`

Create models; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `apiKey` | `string or null or object` | no | The API key. Write-only: it is never returned. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `endpoint` | `string or null` | no | Required for `lmstudio`, `ollama` and `backend`, refused for `agent-host`. |
| `isDefault` | `boolean` | no | Make this the default; the previous default is cleared. |
| `modelName` | `string` | no |  |
| `name` | `string` | yes |  |
| `provider` | `ModelProvider` | yes | Where a model runs. One of: `backend`, `lmstudio`, `ollama`, `agent-host`, `unknown`. |

## `models_delete`

Delete models; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `models_get`

Read models.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `models_list`

List models: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ModelFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ModelSortKey or null` | no |  |

## `models_patch`

Set fields of models; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `apiKey` | `string or null or object` | no | A new API key; an empty value removes the stored key. Write-only: it is never returned. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `endpoint` | `string or null` | no | The endpoint; an empty value removes it. |
| `id` | `string (uuid)` | yes |  |
| `isDefault` | `boolean or null` | no | Make this the default; the previous default is cleared. |
| `modelName` | `string or null` | no |  |
| `provider` | `ModelProvider or null` | no | One of: `backend`, `lmstudio`, `ollama`, `agent-host`, `unknown`. |
