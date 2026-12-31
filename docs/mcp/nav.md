# nav

## `nav.search`

Pages and tabs the caller may open, ranked for what they typed: label prefix first, then substring.

REST: `POST /api/v1/nav.search` (`navSearch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `query` | `string` | yes | What the person typed. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `empty` | `Segment[]` | yes |  |
| `results` | `NavResult[]` | yes |  |

## `nav.view`

The app navigation for the caller: sections, items and area tabs. A member sees their media; admins also see the fleet, access and delivery.

REST: `POST /api/v1/nav.view` (`navView`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `sections` | `NavSection[]` | yes |  |
