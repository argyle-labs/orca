# topology

One node of the fleet graph: systems, workloads of every kind, routes, networks, devices, shares and service endpoints, joined from the mesh cache with their edges, status and finding counts.

## Operations

### `topology_list`

List topology: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/topology` | `topology_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which topology nodes a list returns. |
| `sort` | query | `Sort_for_TopologySortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_TopologyNode`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `TopologyNode[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_TopologyNode` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `topology_get`

Read topology.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/topology/{id}` | `topology_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`TopologyNode`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_TopologyNode` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `Finding`

One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `detail` | `string` | no |  |
| `kind` | `FindingKind` | yes | What is wrong; one of the kinds its source declared. |
| `remediation` | `Remediation[]` | no | The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`. |
| `severity` | `DiagnosticSeverity` | yes | How serious a [`Finding`] is. Ordered least→most severe. One of: `ok`, `info`, `warn`, `crit`. |
| `source` | `string` | no |  |
| `subject` | `string` | yes |  |

### `TopologyEdge`

An edge from this node to another node of the graph.

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `TopologyEdgeKind` | yes | How one topology node relates to another. One of: `runs_on`, `publishes`, `on_network`, `mounts`, `serves`. |
| `to` | `string` | yes |  |

### `TopologyLink`

The resource item a node opens in the UI.

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |
| `resource` | `TopologyResource` | yes | The v1 resource a topology node opens. One of: `workloads`, `routes`, `networks`, `devices`, `shares`. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/topology"
```
