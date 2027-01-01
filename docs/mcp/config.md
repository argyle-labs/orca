# config

## `config.delete`

Delete a config row owned by the local host.

REST: `POST /api/v1/config.delete` (`configDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `host` | `string or null` | no | Owning system id. Defaults to this host. |
| `name` | `string` | yes |  |
| `noun` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `removed` | `boolean` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `config.detail`

Fetch a single config row by noun+name.

REST: `POST /api/v1/config.detail` (`configDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | Row name (e.g. "plex", "host.backup"). |
| `noun` | `string` | yes | Row noun (service, schedule, backup_job, …). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `cspRestartPending` | `boolean or null` | no |  |
| `effectiveCsp` | `string or null` | no |  |
| `row` | `ConfigRowOut or null` | no |  |

## `config.lint`

Load a fleet config tree and report every structural problem at once: unclaimed files, TOML syntax, unknown keys, closed-set values, malformed routes and secret refs, and plain strings that look like secrets. Each problem names its file, line and column. Reads only the tree; changes nothing.

REST: `POST /api/v1/config.lint` (`configLint`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `path` | `string` | yes | Root of the fleet config tree to lint. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `files` | `integer (uint)` | yes |  |
| `problems` | `LintProblem[]` | yes |  |
| `root` | `string` | yes |  |

## `config.list`

List config rows. Optionally filter by noun and/or host_owner.

REST: `POST /api/v1/config.list` (`configList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `host` | `string or null` | no | Filter by owning system id. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `noun` | `string or null` | no | Filter by noun (service, schedule, backup_job, nfs_watch, …). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `rows` | `ConfigRowOut[]` | yes |  |
| `total` | `integer or null` | no | Total rows across all pages. |

## `config.upsert`

Upsert a config row. Refuses to write rows owned by a different host — cross-host writes route via the mesh once peer-tool dispatch lands (§3.3).

REST: `POST /api/v1/config.upsert` (`configUpsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `host` | `string or null` | no | Owning system id. Defaults to this host. Must equal this host until cross-host routing lands (§3.3). |
| `json` | `string` | yes | JSON payload for the row. Must be a valid JSON document. |
| `name` | `string` | yes |  |
| `noun` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `created` | `boolean` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `row` | `ConfigRowOut` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
