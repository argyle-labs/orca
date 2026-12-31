# identity.privilege

## `identity.privilege.repair`

Rewrite only `/etc/sudoers.d/orca` (and its Unraid flash copy and boot block) for the service user. `dryRun` returns the current and rendered bodies and their line diff without writing.

REST: `POST /api/v1/identity.privilege.repair` (`identityPrivilegeRepair`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `serviceUser` | `string or null` | no |  |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `current` | `string or null` | no |  |
| `diff` | `string[]` | yes |  |
| `dropIn` | `Freshness` | yes | One of: `current`, `stale`. |
| `outcome` | `SudoersRepairOutcome` | yes | One of: `planned`, `executed`. |
| `path` | `string` | yes |  |
| `privilegedCopy` | `Freshness` | yes | One of: `current`, `stale`. |
| `rendered` | `string` | yes |  |
| `unraid` | `UnraidPersistence or null` | no |  |
| `user` | `string` | yes |  |
