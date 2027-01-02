# topology

## `topology_get`

Read topology.

REST: `GET /v1/topology/{id}` (`topology_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`TopologyNode`)

| Field | Type | Required | Description |
|---|---|---|---|
| `edges` | `TopologyEdge[]` | no |  |
| `findings` | `integer (uint32)` | yes |  |
| `id` | `string` | yes |  |
| `kind` | `TopologyNodeKind` | yes | What a topology node stands for. One of: `system`, `workload`, `route`, `network`, `device`, `share`, `endpoint`, `unknown`. |
| `link` | `TopologyLink or null` | no |  |
| `name` | `string` | yes |  |
| `networks` | `string[]` | no | The ids of the networks this node sits on. |
| `status` | `HealthState` | yes | Overall health of a resource. One of: `ok`, `degraded`, `down`, `unknown`. |
| `system` | `string or null` | no | The id of the system workload this node lives on. |
| `vlan` | `integer or null` | no | The 802.1Q VLAN tag of a network node. |

## `topology_list`

List topology: paged, searchable, filterable and sortable.

REST: `GET /v1/topology` (`topology_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `TopologyFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_TopologySortKey or null` | no |  |

### Output (`Page_for_TopologyNode`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `TopologyNode[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |
