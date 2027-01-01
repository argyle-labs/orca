# sessions

## `sessions_create`

Create sessions; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `password` | `string or object` | yes | Write-only: it is never returned. |
| `username` | `string` | yes |  |

## `sessions_delete`

Delete sessions; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
