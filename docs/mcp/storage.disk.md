# storage.disk

## `storage.disk.overview`

Each system's fullest disk and how full it is. SMART is not reported by any provider yet.

REST: `POST /api/v1/storage.disk.overview` (`storageDiskOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `scopeId` | `string or null` | no | The system to scope to, or none for the fleet. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `attention` | `Attention[]` | yes |  |
| `groups` | `DiskGroup[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `scopes` | `ScopeOption[]` | yes |  |
| `title` | `Segment[]` | yes |  |
