# secrets

## `secrets_bulk_patch`

Plan a PATCH of every secrets a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `SecretChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_SecretFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `secrets_create`

Create secrets; `dryRun` returns the plan.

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

## `secrets_delete`

Delete secrets; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `secrets_get`

Read secrets.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `secrets_list`

List secrets: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `SecretFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_SecretSortKey or null` | no |  |

## `secrets_patch`

Set fields of secrets; `dryRun` returns the plan.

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

## `secrets_reveals_create`

Record one of the reveals of secrets by `id`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `reason` | `string` | yes |  |
