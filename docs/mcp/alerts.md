# alerts

## `alerts_bulk_patch`

Plan a PATCH of every alerts a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/alerts` (`alerts_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AlertChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_AlertFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Notification` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `alerts_create`

Create alerts; `dryRun` returns the plan.

REST: `POST /v1/alerts` (`alerts_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `actionable` | `boolean` | no |  |
| `body` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `fix` | `Fix or null` | no |  |
| `key` | `string` | yes |  |
| `kind` | `string` | no |  |
| `severity` | `NotificationSeverity` | yes | Severity ladder. Ordered so `>= Error` is meaningful for audience routing. One of: `info`, `warn`, `error`, `critical`. |
| `source` | `string` | yes |  |
| `sourceRef` | `string or null` | no |  |
| `subject` | `string` | no |  |
| `title` | `string` | yes |  |
| `userId` | `string or null` | no |  |

### Output (`Mutation_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Notification` | no | An alert: something orca or an external source raised, until it is dismissed or suppressed. |

## `alerts_get`

Read alerts.

REST: `GET /v1/alerts/{id}` (`alerts_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actionable` | `boolean` | yes | The user can act on it. |
| `audience` | `NotificationAudience` | yes | `user` when it is actionable or at least `error`. One of: `user`, `system`. |
| `body` | `string or null` | no |  |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `fix` | `Fix or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `key` | `string` | yes | Stable dedup id, e.g. `unraid:<host>:<src_id>` or `diag:<provider>:<id>`. |
| `kind` | `string` | yes | What is wrong, stable within its source. |
| `severity` | `NotificationSeverity` | yes | Severity ladder. Ordered so `>= Error` is meaningful for audience routing. One of: `info`, `warn`, `error`, `critical`. |
| `source` | `string` | yes | Where it came from, e.g. `unraid@<host>`. |
| `sourceRef` | `string or null` | no | The source's own id, used to dismiss it at the source. |
| `state` | `NotificationState` | yes | Lifecycle state. One of: `active`, `dismissed`, `suppressed`, `resolved`. |
| `subject` | `string` | yes | What it is wrong with. |
| `title` | `string` | yes |  |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `userId` | `string or null` | no | The user it is aimed at. |

## `alerts_list`

List alerts: paged, searchable, filterable and sortable.

REST: `GET /v1/alerts` (`alerts_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `AlertFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_AlertSortKey or null` | no |  |

### Output (`Page_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Notification[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `alerts_patch`

Set fields of alerts; `dryRun` returns the plan.

REST: `PATCH /v1/alerts/{id}` (`alerts_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `remediate` | `boolean` | no | Plan the alert's automatic remediation; apply the returned plan with `activities.patch`. |
| `state` | `NotificationState or null` | no | `dismissed` acknowledges it and dismisses it at its source when the source can; `suppressed` ignores it for good. One of: `active`, `dismissed`, `suppressed`, `resolved`. |

### Output (`Mutation_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Notification` | no | An alert: something orca or an external source raised, until it is dismissed or suppressed. |
