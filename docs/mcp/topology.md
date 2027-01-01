# topology

## `topology.node`

One system or workload in the topology: its details and where to go from it.

REST: `POST /api/v1/topology.node` (`topologyNode`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `nodeId` | `string (uuid)` | yes | The system or workload in the topology. |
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

## `topology.view`

The fleet as one tree: clusters, systems and what each runs, filtered to any system, with what needs attention in the part shown.

REST: `POST /api/v1/topology.view` (`topologyView`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `filterId` | `string or null` | no | The system to show the subtree of, or none for everything. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `attention` | `Attention[]` | yes |  |
| `filters` | `ScopeOption[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `roots` | `TopologyNode[]` | yes |  |
