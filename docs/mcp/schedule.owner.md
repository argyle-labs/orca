# schedule.owner

## `schedule.owner.list`

List this host's schedules that the scheduler refuses to run for want of a valid local owner. Re-save each one to take ownership; nothing is assigned.

REST: `POST /api/v1/schedule.owner.list` (`scheduleOwnerList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `ownerless` | `OwnerlessSchedule[]` | yes |  |
