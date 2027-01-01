# change

## `change.overview`

The config repo this system follows, what it applied, and any commit held for approval.

REST: `POST /api/v1/change.overview` (`changeOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `AllowedAction[]` | yes |  |
| `attention` | `Attention[]` | yes |  |
| `blocks` | `Block[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `subtitle` | `array or null` | no |  |
| `tiles` | `Tile[]` | yes |  |
| `title` | `Segment[]` | yes |  |
