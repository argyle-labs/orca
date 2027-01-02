# activities

Something waiting on a person: an action a blocked call raised, or a plan a dry run recorded.

## Operations

### `activities_list`

List activities: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/activities` | `activities_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which activities a list returns. |
| `sort` | query | `Sort_for_ActivitySortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_ActivityItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ActivityItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_ActivityItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `activities_bulk_patch`

Plan a PATCH of every activities a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/activities` | `activities_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_ActivityFilter_and_ActivityChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ActivityChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_ActivityFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_ActivityItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_ActivityItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `activities_get`

Read activities.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/activities/{id}` | `activities_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`ActivityItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | yes | A plan's changes. |
| `code` | `string or null` | no |  |
| `confirmation` | `Confirmation or null` | no | What completing a plan needs. |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `detail` | `string` | yes |  |
| `expiresAt` | `Timestamp or null` | no | When a plan expires. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `ActivityKind` | yes | What an activity is. One of: `action`, `plan`. |
| `outcome` | `string or null` | no |  |
| `principal` | `string or null` | no | Who made the call. |
| `refusals` | `PlanRefusal[]` | yes | Why parts of a plan cannot be applied. |
| `result` | `JsonAny or null` | no | The output of the call a completing patch ran; only on that patch's reply. |
| `state` | `ActionState` | yes |  |
| `steps` | `ManualSteps or null` | no | An action's steps. |
| `tool` | `string` | yes | The tool the activity runs. |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_ActivityItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `activities_patch`

Set fields of activities; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/activities/{id}` | `activities_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_ActivityKey_and_ActivityChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `confirmation` | `string or null` | no | Completing a plan: the phrase its `confirmation` asks for, when it is `typed`. |
| `secretValues` | `string[]` | no | Completing an action: the secret values it asks for, as `name=value`. Never returned or stored in a plan. |
| `state` | `ActivityTransition or null` | no | One of: `completed`, `dismissed`. |
| `values` | `string[]` | no | Completing an action: the plain values it asks for, as `name=value`. |

#### Response 200 (`Mutation_for_ActivityItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ActivityItem` | no | Something waiting on a person: an action a blocked call raised, or a plan a dry run recorded. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `ActivityChanges`

Complete or dismiss an activity.

| Field | Type | Required | Description |
|---|---|---|---|
| `confirmation` | `string or null` | no | Completing a plan: the phrase its `confirmation` asks for, when it is `typed`. |
| `secretValues` | `string[]` | no | Completing an action: the secret values it asks for, as `name=value`. Never returned or stored in a plan. |
| `state` | `ActivityTransition or null` | no | One of: `completed`, `dismissed`. |
| `values` | `string[]` | no | Completing an action: the plain values it asks for, as `name=value`. |

### `BulkFilter_for_ActivityFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `health` | `HealthState or null` | no | One of: `ok`, `degraded`, `down`, `unknown`. |
| `kind` | `ActivityKind or null` | no | One of: `action`, `plan`. |
| `state` | `ActionState or null` | no |  |
| `tool` | `string or null` | no |  |

### `BulkResult_for_ActivityItem`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_ActivityItem[]` | yes |  |

### `Confirmation`

What the operator must do before `activities.patch` runs the plan.

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"click"` | no |  |
| `phrase` | `string` | no |  |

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

### `ManualSteps`

Ordered operator steps that unblock a capability orca cannot apply itself.

| Field | Type | Required | Description |
|---|---|---|---|
| `actionId` | `string or null` | no | The pending action item orca keeps for these steps. |
| `completion` | `Completion or null` | no |  |
| `missingAccess` | `MissingAccess or null` | no |  |
| `reason` | `string` | yes | Why this is manual (e.g. "Unraid exposes no API for this setting"). |
| `steps` | `ManualStep[]` | yes |  |
| `unblocks` | `string or null` | no | What becomes possible once the steps are done. |
| `warning` | `string or null` | no |  |

### `PlanRefusal`

Why part of a plan cannot be applied. A plan with refusals can be shown but `activities.patch` refuses it.

| Field | Type | Required | Description |
|---|---|---|---|
| `item` | `string` | yes | The target the refusal is about. |
| `reason` | `string` | yes |  |

### `PlannedChange`

One thing a verb would do. `target` is the addressable thing being changed (a host, a container, a datastore path), `action` what would happen to it.

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `string` | yes | What would happen to it: `create`, `delete`, `overwrite`, `restart`, … |
| `detail` | `string or null` | no | Optional specifics: old → new, sizes, counts. |
| `fields` | `FieldChange[]` | no | The fields an edit changes, with their values before and after. |
| `target` | `string` | yes | What would be changed — a host, unit, container, path. Addressable, so an operator can tell two otherwise-identical changes apart. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/activities"
```
