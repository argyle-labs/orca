# storage

## `storage.replication.create`

Register a new storage.replication endpoint. Errors if `name` is already taken.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `folder` | `string` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `members` | `string or null` | no |  |
| `mode` | `string or null` | no |  |
| `name` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string` | yes |  |
| `routes` | `Route[]` | no | Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`. |
| `source` | `string or null` | no |  |

## `storage.replication.delete`

Remove a registered storage.replication endpoint. Idempotent.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

## `storage.replication.list`

List registered storage.replication endpoints.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max endpoints to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

## `storage.replication.update`

Modify an existing storage.replication endpoint. PATCH semantics — must already exist.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `enabled` | `boolean or null` | no |  |
| `folder` | `string or null` | no |  |
| `id` | `string or null` | no |  |
| `members` | `string or null` | no |  |
| `mode` | `string or null` | no |  |
| `name` | `string` | no |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string or null` | no |  |
| `routes` | `Route[]` | no | Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged. |
| `source` | `string or null` | no |  |
