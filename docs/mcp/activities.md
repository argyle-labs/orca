# activities

## `activities_bulk_patch`

Plan a PATCH of every activities a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/activities` (`activities_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ActivityChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ActivityFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_ActivityItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_ActivityItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `activities_get`

Read activities.

REST: `GET /v1/activities/{id}` (`activities_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`ActivityItem`)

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

## `activities_list`

List activities: paged, searchable, filterable and sortable.

REST: `GET /v1/activities` (`activities_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ActivityFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ActivitySortKey or null` | no |  |

### Output (`Page_for_ActivityItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ActivityItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `activities_patch`

Set fields of activities; `dryRun` returns the plan.

REST: `PATCH /v1/activities/{id}` (`activities_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `confirmation` | `string or null` | no | Completing a plan: the phrase its `confirmation` asks for, when it is `typed`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `secretValues` | `string[] or object` | no | Completing an action: the secret values it asks for, as `name=value`. Never returned or stored in a plan. |
| `state` | `ActivityTransition or null` | no | One of: `completed`, `dismissed`. |
| `values` | `string[]` | no | Completing an action: the plain values it asks for, as `name=value`. |

### Output (`Mutation_for_ActivityItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ActivityItem` | no | Something waiting on a person: an action a blocked call raised, or a plan a dry run recorded. |
