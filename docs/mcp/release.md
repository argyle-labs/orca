# release

## `release.promote`

Promote one plain version from beta to stable by clearing the prerelease flag on its orca release and on the same version of each named plugin, through the registered release host. Nothing rebuilds: stable gets the assets beta already has. Every release must be published with assets before anything changes. `dryRun` returns the plan without changing anything.

REST: `POST /api/v1/release.promote` (`releasePromote`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `host` | `string or null` | no | Release host to use. Omit when exactly one is registered. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `plugins` | `string[]` | no | Plugin names whose release of the same version is promoted alongside orca. |
| `version` | `string` | yes | Plain version to promote, e.g. `0.3.1` (leading `v` optional). |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `applied` | `boolean` | yes | `true` when the steps were applied; `false` for a dry run. |
| `host` | `string` | yes |  |
| `steps` | `PromoteStep[]` | yes |  |
| `tag` | `string` | yes |  |
