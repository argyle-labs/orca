# notify

## `notify.create`

`action=ingest` polls every registered external source and reconciles what they report into alerts; `action=send` fires an ephemeral event through the installed dispatcher (no persistent state). Alerts themselves are the `alerts` resource.

REST: `POST /api/v1/notify.create` (`notifyCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `NotifyCreateAction or null` | no | Which create action to run: `ingest` or `send`. One of: `ingest`, `send`. |
| `body` | `string or null` | no | `send`: optional body. |
| `class` | `string or null` | no | `send`: event class — `heartbeat`\|`drift`\|`rotation`\|`lifecycle`\|`alert`\| `approval`. Defaults to `alert`. |
| `click` | `string or null` | no | `send`: optional tap-through URL surfaced as the click target. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `host` | `string or null` | no | `send`: host this event is about (not necessarily this host). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `severity` | `string or null` | no | `send`: severity `info`\|`warn`\|`error`\|`critical`. Defaults to `info`. |
| `source` | `string or null` | no | `send`: origin, e.g. `unraid@<host>` or `diagnostics:proxmox`. |
| `title` | `string or null` | no | `send`: notification title. |

### Output (`IngestReport or NotifySendOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `configured` | `boolean` | no | True when the global dispatcher was installed and ran. False when notifications are unconfigured on this host (no backends to send to). |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `results` | `NotifySendBackendResult[]` | no |  |
| `risk` | `any` | no |  |
| `sources` | `SourceIngestReport[]` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `notify.overview`

What orca has raised, counted by severity, with active warnings and errors as attention.

REST: `POST /api/v1/notify.overview` (`notifyOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `AllowedAction[]` | yes |  |
| `attention` | `Attention[]` | yes |  |
| `blocks` | `Block[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `subtitle` | `array or null` | no |  |
| `tiles` | `Tile[]` | yes |  |
| `title` | `Segment[]` | yes |  |

## `notify.update`

Run the diagnostics→alerts reconcile pass: every open diagnostics finding is raised as an alert and every alert whose finding cleared is dismissed.

REST: `POST /api/v1/notify.update` (`notifyUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `cleared` | `string[]` | no | Keys auto-dismissed because their finding cleared. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `raised` | `string[]` | no | Keys of notifications raised (created or reactivated) this pass. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
