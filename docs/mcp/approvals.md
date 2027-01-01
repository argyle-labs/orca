# approvals

## `approvals_bulk_patch`

Plan a PATCH of every approvals a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/approvals` (`approvals_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ApprovalChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ApprovalFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_Approval`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Approval` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `approvals_get`

Read approvals.

REST: `GET /v1/approvals/{id}` (`approvals_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`Approval`)

| Field | Type | Required | Description |
|---|---|---|---|
| `decidedBy` | `string or null` | no |  |
| `expiresAt` | `integer (int64)` | yes |  |
| `id` | `string` | yes |  |
| `planSummary` | `string` | yes |  |
| `requesterUserId` | `string` | yes |  |
| `state` | `ApprovalStatus` | yes | Where an approval request stands. One of: `pending`, `approved`, `denied`, `expired`, `executed`. |
| `targetSummary` | `string` | yes |  |
| `tool` | `string` | yes |  |

## `approvals_list`

List approvals: paged, searchable, filterable and sortable.

REST: `GET /v1/approvals` (`approvals_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ApprovalFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ApprovalSortKey or null` | no |  |

### Output (`Page_for_Approval`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Approval[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `approvals_patch`

Set fields of approvals; `dryRun` returns the plan.

REST: `PATCH /v1/approvals/{id}` (`approvals_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `decision` | `ApprovalChoice or null` | no | One of: `approve`, `deny`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_Approval`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Approval` | no | A request to run a high-risk action, decided by someone other than its requester. |
