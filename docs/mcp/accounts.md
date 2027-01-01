# accounts

## `accounts_bulk_patch`

Plan a PATCH of every accounts a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/accounts` (`accounts_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AccountChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_AccountListFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Account` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `accounts_create`

Create accounts; `dryRun` returns the plan.

REST: `POST /v1/accounts` (`accounts_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `kind` | `AccountKind` | yes | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | no | The provider creates it on the unit from the secret's current value. |
| `name` | `string` | yes |  |
| `ownerUserId` | `string or null` | no | The orca user this app login belongs to. Owning it is the authority to reveal or rotate it through `users/{id}/credentials`. Only an `app_user` account can have an owner. |
| `provider` | `string` | yes |  |
| `roles` | `string[]` | no |  |
| `secretRef` | `string` | yes |  |
| `tags` | `string[]` | no |  |
| `unitId` | `string (uuid)` | yes |  |

### Output (`Mutation_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Account` | no | A login on a unit, backed by an orca secret no other account uses. A credential value is never returned. |

## `accounts_delete`

Delete accounts; `dryRun` returns the plan.

REST: `DELETE /v1/accounts/{id}` (`accounts_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Account` | no | A login on a unit, backed by an orca secret no other account uses. A credential value is never returned. |

## `accounts_get`

Read accounts.

REST: `GET /v1/accounts/{id}` (`accounts_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `enabled` | `boolean` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `kind` | `AccountKind` | yes | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | yes |  |
| `name` | `string` | yes |  |
| `ownerUserId` | `string or null` | no |  |
| `provider` | `string` | yes |  |
| `roles` | `string[]` | yes |  |
| `secretRef` | `string` | yes |  |
| `state` | `AccountState` | yes | One of: `pending`, `active`. |
| `tags` | `string[]` | yes |  |
| `unitId` | `string (uuid)` | yes |  |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |

## `accounts_holders_create`

Record one of the holders of accounts by `id`.

REST: `POST /v1/accounts/{id}/holders` (`accounts_holders_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `consumerUnitId` | `string (uuid)` | yes |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `provider` | `string` | yes |  |
| `setting` | `string` | yes |  |

### Output (`Mutation_for_AccountHolder`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountHolder` | no |  |

## `accounts_holders_list`

List the holders of one of accounts by `id`, paged.

REST: `GET /v1/accounts/{id}/holders` (`accounts_holders_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_AccountHolder`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `AccountHolder[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `accounts_list`

List accounts: paged, searchable, filterable and sortable.

REST: `GET /v1/accounts` (`accounts_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `AccountListFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_AccountSortKey or null` | no |  |

### Output (`Page_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Account[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `accounts_patch`

Set fields of accounts; `dryRun` returns the plan.

REST: `PATCH /v1/accounts/{id}` (`accounts_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `clearOwner` | `boolean` | no | Take this app login away from its owner. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `ownerUserId` | `string or null` | no | Hand this app login to another orca user. |
| `roles` | `array or null` | no |  |
| `tags` | `array or null` | no |  |

### Output (`Mutation_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Account` | no | A login on a unit, backed by an orca secret no other account uses. A credential value is never returned. |

## `accounts_recover_create`

Record one of the recover of accounts by `id`.

REST: `POST /v1/accounts/{id}/recover` (`accounts_recover_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_AccountRotateReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountRotateReport` | no |  |

## `accounts_rotate_create`

Record one of the rotate of accounts by `id`.

REST: `POST /v1/accounts/{id}/rotate` (`accounts_rotate_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_AccountRotateReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountRotateReport` | no |  |

## `accounts_rotations_list`

List the rotations of one of accounts by `id`, paged.

REST: `GET /v1/accounts/{id}/rotations` (`accounts_rotations_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_Rotation`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Rotation[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `accounts_unbind_create`

Record one of the unbind of accounts by `id`.

REST: `POST /v1/accounts/{id}/unbind` (`accounts_unbind_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `consumerUnitId` | `string (uuid)` | yes |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `setting` | `string` | yes |  |

### Output (`Mutation_for_AccountUnbound`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountUnbound` | no | Whether the holder binding was forgotten. |

## `accounts_verify_create`

Record one of the verify of accounts by `id`.

REST: `POST /v1/accounts/{id}/verify` (`accounts_verify_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_AccountVerifyReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountVerifyReport` | no |  |
