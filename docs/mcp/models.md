# models

## `models_bulk_patch`

Plan a PATCH of every models a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/models` (`models_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ModelChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ModelFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaModel` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `models_create`

Create models; `dryRun` returns the plan.

REST: `POST /v1/models` (`models_create`)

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

### Output (`Mutation_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaModel` | no | A model orca can talk to: where it runs, the provider's model name, and whether it is the default. |

## `models_delete`

Delete models; `dryRun` returns the plan.

REST: `DELETE /v1/models/{id}` (`models_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaModel` | no | A model orca can talk to: where it runs, the provider's model name, and whether it is the default. |

## `models_get`

Read models.

REST: `GET /v1/models/{id}` (`models_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `apiKeyMasked` | `string or null` | no | The stored API key, masked; absent when none is stored. |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `enabled` | `boolean` | yes |  |
| `endpoint` | `string or null` | no | The server a local provider is reached at: a URL, or `member://<system-id>:<port>[/<path>]` for a mesh member. For `backend`, the name of the plugin backend that serves the model. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `isDefault` | `boolean` | yes | This is the model agents use unless pinned. |
| `modelName` | `string` | yes | The provider's name for the model, e.g. `llama3:70b`; empty for `agent-host`. |
| `name` | `string` | yes | The model's unique name; agents are pinned to it by this name. |
| `provider` | `ModelProvider` | yes | Where a model runs. One of: `backend`, `lmstudio`, `ollama`, `agent-host`, `unknown`. |

## `models_list`

List models: paged, searchable, filterable and sortable.

REST: `GET /v1/models` (`models_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ModelFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ModelSortKey or null` | no |  |

### Output (`Page_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaModel[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `models_patch`

Set fields of models; `dryRun` returns the plan.

REST: `PATCH /v1/models/{id}` (`models_patch`)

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

### Output (`Mutation_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaModel` | no | A model orca can talk to: where it runs, the provider's model name, and whether it is the default. |
