# service

## `service.instance.create`

Register a new service.instance endpoint. Errors if `name` is already taken.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `host` | `string` | yes |  |
| `method` | `string` | yes |  |
| `name` | `string` | yes |  |
| `routes` | `Route[]` | no | Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`. |
| `runtime` | `string` | yes |  |

## `service.instance.update`

Modify an existing service.instance endpoint. PATCH semantics — must already exist.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `enabled` | `boolean or null` | no |  |
| `host` | `string or null` | no |  |
| `method` | `string or null` | no |  |
| `name` | `string` | no |  |
| `routes` | `Route[]` | no | Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged. |
| `runtime` | `string or null` | no |  |
