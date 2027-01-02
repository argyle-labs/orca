# areas

A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider.

## Operations

### `areas_list`

List areas: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/areas` | `areas_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which areas a list returns. |
| `sort` | query | `Sort_for_AreaSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `AreaItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_AreaItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `areas_create`

Create areas; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/areas` | `areas_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`AreaDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `AreaKind or null` | no | One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string` | yes | The area's unique name. |
| `parent` | `string or null` | no | The id or name of the parent; an empty value removes it. |

#### Response 200 (`Mutation_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AreaItem` | no | A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `areas_bulk_patch`

Plan a PATCH of every areas a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/areas` | `areas_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_AreaFilter_and_AreaChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AreaChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_AreaFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_AreaItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `areas_get`

Read areas.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/areas/{id}` | `areas_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `AreaKind` | no | Where an area sits in a home: the home, a floor of it, or a room on a floor. One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string` | no | The area's unique name. |
| `parent` | `string or null` | no | The name of the area this one is in; unset for a home. |
| `parentId` | `string or null` | no | The id of the area this one is in; `null` for a home. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_AreaItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `areas_patch`

Set fields of areas; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/areas/{id}` | `areas_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_AreaKey_and_AreaChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `AreaKind or null` | no | One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string or null` | no | A new name; areas inside it follow it. |
| `parent` | `string or null` | no | The id or name of the parent; an empty value removes it. |

#### Response 200 (`Mutation_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AreaItem` | no | A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `areas_delete`

Delete areas; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/areas/{id}` | `areas_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AreaItem` | no | A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `AreaChanges`

The area fields to set; an omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `AreaKind or null` | no | One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string or null` | no | A new name; areas inside it follow it. |
| `parent` | `string or null` | no | The id or name of the parent; an empty value removes it. |

### `BulkFilter_for_AreaFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `health` | `HealthState or null` | no | One of: `ok`, `degraded`, `down`, `unknown`. |
| `kind` | `AreaKind or null` | no | One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string or null` | no |  |
| `parentId` | `string or null` | no | Only the areas directly inside this one. |

### `BulkResult_for_AreaItem`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_AreaItem[]` | yes |  |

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

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/areas"
```
