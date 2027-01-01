# profiles

## `profiles_bulk_patch`

Plan a PATCH of every profiles a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/profiles` (`profiles_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ProfileChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ProfileFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_OrcaProfile`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaProfile` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `profiles_create`

Create profiles; `dryRun` returns the plan.

REST: `POST /v1/profiles` (`profiles_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `description` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `name` | `string` | yes |  |

### Output (`Mutation_for_OrcaProfile`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaProfile` | no | A profile you own or were given access to: its name and your access. The active one is set with `PATCH /v1/sessions/current`. |

## `profiles_delete`

Delete profiles; `dryRun` returns the plan.

REST: `DELETE /v1/profiles/{id}` (`profiles_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_OrcaProfile`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaProfile` | no | A profile you own or were given access to: its name and your access. The active one is set with `PATCH /v1/sessions/current`. |

## `profiles_get`

Read profiles.

REST: `GET /v1/profiles/{id}` (`profiles_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`OrcaProfile`)

| Field | Type | Required | Description |
|---|---|---|---|
| `access` | `ProfileAccess` | yes | What a user may do in a profile. One of: `owner`, `collaborator`, `viewer`, `unknown`. |
| `active` | `boolean` | yes | This is the caller's active profile. |
| `description` | `string or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes |  |
| `ownerUserId` | `string` | yes |  |

## `profiles_list`

List profiles: paged, searchable, filterable and sortable.

REST: `GET /v1/profiles` (`profiles_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ProfileFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ProfileSortKey or null` | no |  |

### Output (`Page_for_OrcaProfile`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaProfile[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `profiles_patch`

Set fields of profiles; `dryRun` returns the plan.

REST: `PATCH /v1/profiles/{id}` (`profiles_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `description` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string or null` | no |  |

### Output (`Mutation_for_OrcaProfile`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaProfile` | no | A profile you own or were given access to: its name and your access. The active one is set with `PATCH /v1/sessions/current`. |
