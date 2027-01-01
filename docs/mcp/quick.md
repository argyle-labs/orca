# quick

## `quick.view`

A compact panel for thin clients: ordered sections of items, each with a status, an optional badge and the offers it allows (open-url, copy, run-plan through plan/apply, navigate). Admins see what needs attention and every system; everyone sees their apps and this mesh. Plugins add sections with a `<plugin>.quick.contribute` tool; core mints their offers and checks the caller's role. Answers from a cache refreshed every 15 seconds.

REST: `POST /api/v1/quick.view` (`quickView`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `attentionCount` | `integer (uint32)` | yes |  |
| `highest` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `refreshedAt` | `integer or null` | no |  |
| `sections` | `QuickSection[]` | yes |  |
