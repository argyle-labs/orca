# system.telemetry

## `system.telemetry.list`

Per-host snapshot timeseries, newest-first. Latest snapshot is already on `system.list` (each member row enriches its `system` field from the same `host_status` table), so this verb is the timeseries tail behind it.

REST: `POST /api/v1/system.telemetry.list` (`systemTelemetryList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Read ONE system's telemetry, by its id (the stable `machineId` UUID). Omit for this system. |
| `limit` | `integer or null` | no | Maximum rows to return. Defaults to 256 — a day at 1/min with room to spare; pass lower for sparkline-style queries. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `sinceUnix` | `integer or null` | no | Return only rows with `snapshot_at_unix > since_unix`. Omit for the full retained history (capped in storage). |

### Output (`TelemetrySnapshotRow[]`)
