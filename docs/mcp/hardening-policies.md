# hardening-policies

## `hardening-policies_delete`

Delete hardening-policies; `dryRun` returns the plan.

REST: `DELETE /v1/hardening-policies/{id}` (`hardening-policies_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_HardeningPolicyItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `HardeningPolicyItem` | no | A container hardening policy for the fleet, a class of systems or one member; the narrowest scope wins. |

## `hardening-policies_get`

Read hardening-policies.

REST: `GET /v1/hardening-policies/{id}` (`hardening-policies_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`HardeningPolicyItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes | `fleet`, `class:<name>` or `member:<name>`. |
| `level` | `ScopeLevel` | yes | One of: `fleet`, `class`, `member`. |
| `name` | `string or null` | no |  |
| `policy` | `HardeningPolicy` | yes |  |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |

## `hardening-policies_list`

List hardening-policies: paged, searchable, filterable and sortable.

REST: `GET /v1/hardening-policies` (`hardening-policies_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `HardeningPolicyFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_HardeningPolicySortKey or null` | no |  |

### Output (`Page_for_HardeningPolicyItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `HardeningPolicyItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `hardening-policies_upsert`

Create or replace hardening-policies by its natural key; `dryRun` returns the plan.

REST: `PUT /v1/hardening-policies` (`hardening-policies_upsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `level` | `ScopeLevel` | yes | One of: `fleet`, `class`, `member`. |
| `name` | `string or null` | no | The class or member name; absent for `fleet`. |
| `policy` | `HardeningPolicy` | yes |  |

### Output (`Mutation_for_HardeningPolicyItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `HardeningPolicyItem` | no | A container hardening policy for the fleet, a class of systems or one member; the narrowest scope wins. |
