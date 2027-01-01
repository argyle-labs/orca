# account.rotation

## `account.rotation.list`

The rotation journal of one account, newest first: each rotation's last step and outcome.

REST: `POST /api/v1/account.rotation.list` (`accountRotationList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `rotations` | `Rotation[]` | yes |  |
