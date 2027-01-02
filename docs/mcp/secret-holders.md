# secret-holders

## `secret-holders_create`

Create secret-holders; `dryRun` returns the plan.

REST: `POST /v1/secret-holders` (`secret-holders_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string` | yes | The secrets source serving the vault, e.g. `onepassword`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `systemId` | `string` | yes |  |
| `vault` | `string` | yes |  |

### Output (`Mutation_for_SecretHolderView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SecretHolderView` | no | A system declared to hold one vault's read-only token. Only a system whose hardening audit attests it isolated may hold one; every other system forwards its reads of that vault to a holder. |

## `secret-holders_delete`

Delete secret-holders; `dryRun` returns the plan.

REST: `DELETE /v1/secret-holders/{id}` (`secret-holders_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_SecretHolderView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SecretHolderView` | no | A system declared to hold one vault's read-only token. Only a system whose hardening audit attests it isolated may hold one; every other system forwards its reads of that vault to a holder. |

## `secret-holders_get`

Read secret-holders.

REST: `GET /v1/secret-holders/{id}` (`secret-holders_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`SecretHolderView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string` | yes | The secrets source serving the vault, e.g. `onepassword`. |
| `declaredAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `id` | `string` | yes | `<vault>@<system>`. |
| `isolated` | `boolean` | yes | Whether the system's latest hardening audit still attests it isolated; a holder that is not serves no reads. |
| `systemId` | `string` | yes |  |
| `vault` | `string` | yes |  |

## `secret-holders_list`

List secret-holders: paged, searchable, filterable and sortable.

REST: `GET /v1/secret-holders` (`secret-holders_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `SecretHolderFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_SecretHolderSortKey or null` | no |  |

### Output (`Page_for_SecretHolderView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `SecretHolderView[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |
