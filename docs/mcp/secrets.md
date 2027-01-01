# secrets

## `secrets_bulk_patch`

Plan a PATCH of every secrets a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/secrets` (`secrets_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `SecretChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_SecretFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_OrcaSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaSecret` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `secrets_create`

Create secrets; `dryRun` returns the plan.

REST: `POST /v1/secrets` (`secrets_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `description` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `grants` | `array or null` | no | Who may read the value. |
| `name` | `string` | yes |  |
| `path` | `string or null` | no | The value's path in its source; required for every source but `inline`. |
| `source` | `string` | no | The source holding the value; `inline` when omitted. |
| `value` | `string or null or object` | no | The value of an `inline` secret. Write-only: it is never returned. |

### Output (`Mutation_for_OrcaSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSecret` | no | A reference to a secret: the source that holds the value and its path there. The value is read only through a reveal. |

## `secrets_delete`

Delete secrets; `dryRun` returns the plan.

REST: `DELETE /v1/secrets/{id}` (`secrets_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_OrcaSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSecret` | no | A reference to a secret: the source that holds the value and its path there. The value is read only through a reveal. |

## `secrets_get`

Read secrets.

REST: `GET /v1/secrets/{id}` (`secrets_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`OrcaSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `description` | `string or null` | no |  |
| `grants` | `SecretAccessGrant[]` | no | Who may read the value besides the plugin whose namespace holds it. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes |  |
| `path` | `string` | yes | The value's path in its source, e.g. `op://orca/gitea/token`; empty for `inline`. |
| `source` | `string` | yes | The source holding the value: `inline` (orca's encrypted store) or a registered secrets backend such as `onepassword`. |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |

## `secrets_list`

List secrets: paged, searchable, filterable and sortable.

REST: `GET /v1/secrets` (`secrets_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `SecretFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_SecretSortKey or null` | no |  |

### Output (`Page_for_OrcaSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaSecret[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `secrets_patch`

Set fields of secrets; `dryRun` returns the plan.

REST: `PATCH /v1/secrets/{id}` (`secrets_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `description` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `grants` | `array or null` | no | Every grant the secret should have; replaces the current grants. |
| `id` | `string (uuid)` | yes |  |
| `path` | `string or null` | no |  |
| `source` | `string or null` | no |  |
| `value` | `string or null or object` | no | A new value, written through the source; set only by a PATCH of one secret, never a bulk patch. Write-only: it is never returned. |

### Output (`Mutation_for_OrcaSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSecret` | no | A reference to a secret: the source that holds the value and its path there. The value is read only through a reveal. |

## `secrets_reveals_create`

Record one of the reveals of secrets by `id`.

REST: `POST /v1/secrets/{id}/reveals` (`secrets_reveals_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `reason` | `string` | yes |  |

### Output (`Mutation_for_SecretReveal`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SecretReveal` | no | A secret's value, read for the stated reason. |

## `secrets_upsert`

Create or replace secrets by its natural key; `dryRun` returns the plan.

REST: `PUT /v1/secrets` (`secrets_upsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `description` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `grants` | `array or null` | no | Who may read the value. |
| `name` | `string` | yes |  |
| `path` | `string or null` | no | The value's path in its source; required for every source but `inline`. |
| `source` | `string` | no | The source holding the value; `inline` when omitted. |
| `value` | `string or null or object` | no | The value of an `inline` secret. Write-only: it is never returned. |

### Output (`Mutation_for_OrcaSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSecret` | no | A reference to a secret: the source that holds the value and its path there. The value is read only through a reveal. |
