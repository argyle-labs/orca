# models

A model orca can talk to: where it runs, the provider's model name, and whether it is the default.

## Operations

### `models_list`

List models: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/models` | `models_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which models a list returns. |
| `sort` | query | `Sort_for_ModelSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaModel[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_OrcaModel` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `models_create`

Create models; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/models` | `models_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`ModelDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `apiKey` | `string or null` | no | The API key. Write-only: it is never returned. |
| `endpoint` | `string or null` | no | Required for `lmstudio`, `ollama` and `backend`, refused for `agent-host`. |
| `isDefault` | `boolean` | no | Make this the default; the previous default is cleared. |
| `modelName` | `string` | no |  |
| `name` | `string` | yes |  |
| `provider` | `ModelProvider` | yes | Where a model runs. One of: `backend`, `lmstudio`, `ollama`, `agent-host`, `unknown`. |

#### Response 200 (`Mutation_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaModel` | no | A model orca can talk to: where it runs, the provider's model name, and whether it is the default. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `models_bulk_patch`

Plan a PATCH of every models a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/models` | `models_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_ModelFilter_and_ModelChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ModelChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_ModelFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaModel` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `models_get`

Read models.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/models/{id}` | `models_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`OrcaModel`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_OrcaModel` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `models_patch`

Set fields of models; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/models/{id}` | `models_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_ModelKey_and_ModelChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `apiKey` | `string or null` | no | A new API key; an empty value removes the stored key. Write-only: it is never returned. |
| `enabled` | `boolean or null` | no |  |
| `endpoint` | `string or null` | no | The endpoint; an empty value removes it. |
| `isDefault` | `boolean or null` | no | Make this the default; the previous default is cleared. |
| `modelName` | `string or null` | no |  |
| `provider` | `ModelProvider or null` | no | One of: `backend`, `lmstudio`, `ollama`, `agent-host`, `unknown`. |

#### Response 200 (`Mutation_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaModel` | no | A model orca can talk to: where it runs, the provider's model name, and whether it is the default. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `models_delete`

Delete models; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/models/{id}` | `models_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_OrcaModel`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaModel` | no | A model orca can talk to: where it runs, the provider's model name, and whether it is the default. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BulkFilter_for_ModelFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `enabled` | `boolean or null` | no |  |
| `health` | `HealthState or null` | no | One of: `ok`, `degraded`, `down`, `unknown`. |
| `isDefault` | `boolean or null` | no |  |
| `name` | `string or null` | no |  |
| `provider` | `ModelProvider or null` | no | One of: `backend`, `lmstudio`, `ollama`, `agent-host`, `unknown`. |

### `BulkResult_for_OrcaModel`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_OrcaModel[]` | yes |  |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAt` | `Timestamp or null` | no | When `activities.patch` starts answering `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revision` | `string or null` | no | Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `Finding`

One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `detail` | `string` | no |  |
| `kind` | `FindingKind` | yes | What is wrong; one of the kinds its source declared. |
| `remediation` | `Remediation[]` | no | The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`. |
| `severity` | `DiagnosticSeverity` | yes | How serious a [`Finding`] is. Ordered least→most severe. One of: `ok`, `info`, `warn`, `crit`. |
| `source` | `string` | no |  |
| `subject` | `string` | yes |  |

### `Health`

The health carried by every resource: its state and its findings.

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no |  |
| `state` | `HealthState` | yes | Overall health of a resource. One of: `ok`, `degraded`, `down`, `unknown`. |

### `ModelChanges`

The model fields to set; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `apiKey` | `string or null` | no | A new API key; an empty value removes the stored key. Write-only: it is never returned. |
| `enabled` | `boolean or null` | no |  |
| `endpoint` | `string or null` | no | The endpoint; an empty value removes it. |
| `isDefault` | `boolean or null` | no | Make this the default; the previous default is cleared. |
| `modelName` | `string or null` | no |  |
| `provider` | `ModelProvider or null` | no | One of: `backend`, `lmstudio`, `ollama`, `agent-host`, `unknown`. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/models"
```
