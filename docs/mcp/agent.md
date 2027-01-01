# agent

## `agent.detail`

Return the full system prompt for a named orca agent.

REST: `POST /api/v1/agent.detail` (`agentDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |
| `prompt` | `string` | yes |  |

## `agent.list`

List all available orca agents with their names and descriptions.

REST: `POST /api/v1/agent.list` (`agentList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `agents` | `AgentEntry[]` | yes |  |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `total` | `integer or null` | no | Total rows across all pages. |
