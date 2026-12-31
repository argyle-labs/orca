# system.info

## `system.info.claims.list`

Cursor-paginated list of the topology claims this host reports — the one list on the fat host snapshot that grows with hosted VMs/containers. Mirrors `system.list` / `containers.list`.

REST: `POST /api/v1/system.info.claims.list` (`systemInfoClaimsList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, 200]`; defaults to 50. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `claims` | `TopologyClaim[]` | yes | Claims on this page (VMs/containers/LXCs this host runs). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `total` | `integer or null` | no | Total claims across all pages. |

## `system.info.detail`

Fat host snapshot for one host: OS, hardware, per-process CPU, network interfaces, GPUs, filesystem capacity, and the metrics history ring. Pass `chartWidth`+`chartHeight` to additionally get SVG-projected metric charts. On-demand and peer-dispatchable — never embedded in the mesh roster.

REST: `POST /api/v1/system.info.detail` (`systemInfoDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `chartHeight` | `integer or null` | no | SVG-space height to project the chart series against. Requires `chartWidth`. |
| `chartPoints` | `integer or null` | no | Tail length of history to project into the chart series. Defaults to ≈1h of samples. Only consulted when charts are requested. |
| `chartWidth` | `integer or null` | no | SVG-space width to project the chart series against. Supply with `chartHeight` to have the response fill its `charts` section. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `charts` | `SystemChartsView or null` | no | Chart-ready SVG-space metric series (CPU/mem/GPU history), projected to the caller's `chartWidth`/`chartHeight`. Absent unless both dimensions are supplied. Folded in from the former `system.detail_view` tool. |
| `host` | `any` | yes |  |
