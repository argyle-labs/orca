# backup

## `backup.check`

Check the whole fleet for backup destinations that write the same folder on the same backing (which corrupts backups). Re-publishes this host's resolved destinations, unions every node's, and raises a dismissable notification per collision — non-blocking, "try to correct." Also clears notifications for collisions that no longer exist.

REST: `POST /api/v1/backup.check` (`backupCheck`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `collisions` | `CollisionInfo[]` | no | Fleet-wide same-folder collisions detected (empty = all clear). |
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
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `backup.detail`

Read-only backup detail. `view=providers` lists every backup kind registered with this daemon and the instances each advertises (empty before any provider registers); `view=targets` lists every registered target kind, which fit the current placement, and the targets backups currently fan out to.

REST: `POST /api/v1/backup.detail` (`backupDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `localOnly` | `boolean` | no | INTERNAL. Answer for this system only, skipping the mesh fan-out. Not a CLI flag and not something an operator selects — `#[arg(skip)]` keeps it off the surface entirely, which is the point: `peer` and "which host" are transport concerns that must stay under the hood. It exists because the fan-out dispatches `backup.detail` to each system, and without it every recipient would fan out in turn — an exponential storm across the mesh instead of one round of calls. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `view` | `BackupDetailView` | no | Which facet to report. Defaults to `providers`. One of: `providers`, `targets`. |

### Output (`ProvidersOutput or TargetsOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `configured` | `BackupTargetRef[]` | no | The targets `backup.run` currently fans out to (this host's own `backup`/`targets` config, or the built-in `local` fallback). |
| `placement` | `any` | no |  |
| `providers` | `ProviderInfo[]` | no |  |
| `registered` | `TargetInfo[]` | no | Every registered target kind across the fleet, with placement eligibility as computed on its own system. |
| `systemErrors` | `string[]` | no | Systems that could not be asked. Non-empty means this listing is INCOMPLETE — "no such provider" means something different when part of the fleet was never reached. |

## `backup.list`

List available backups, newest first — the set a restore selects from. Aggregates across every configured target (refreshing each first).

REST: `POST /api/v1/backup.list` (`backupList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `instance` | `string or null` | no | Restrict to one instance within the kind. Omit for every instance. |
| `kind` | `string or null` | no | Restrict to one kind (e.g. `host`). Omit for every kind. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `localOnly` | `boolean` | no | INTERNAL. Answer for this system only. Not an operator-facing flag — see `BackupDetailArgs::local_only`; it terminates the fan-out at one hop so one `backup list` does not storm the mesh. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backups` | `BackupRecord[]` | yes | Matching backups, newest first. |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `systemErrors` | `string[]` | no | Systems that could not be asked. Non-empty means a restore is choosing from an INCOMPLETE set — the backup you want may exist on a host that was never reached. |
| `total` | `integer or null` | no | Total backups across all pages. |

## `backup.overview`

Every recorded backup across the fleet, counted by checksum and kind, with any system that did not answer and any backup that cannot be verified as attention.

REST: `POST /api/v1/backup.overview` (`backupOverview`)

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

## `backup.restore`

Restore a kind/instance from a dated backup. Destructive: without `--id` or `--approve-all` it lists the available backups and restores nothing.

REST: `POST /api/v1/backup.restore` (`backupRestore`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `approveAll` | `boolean` | no | Restore the latest backup without naming an id. The explicit acknowledgement that makes a no-`--id` restore run. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | The backup id to restore (from `backup.list`), or `latest`. REQUIRED for MCP/REST; on the CLI you may instead pass `--approve-all`. |
| `instance` | `string or null` | no | Instance to restore. Defaults to `default`. |
| `kind` | `string` | no | Kind to restore (e.g. `host`). |
| `localOnly` | `boolean` | no | INTERNAL. Restore on this system only — set by the routing hop once the holder has been resolved. Not an operator-facing flag: a restore is addressed by BACKUP ID, and finding its host is orca's problem. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `available` | `BackupRecord[]` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `message` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `record` | `BackupRecord` | no | A produced, listable backup — the unit a restore selects by date. Carries the identity a caller needs to *list* a kind's backups and *pick one by date*, which the `backup.*` tool surface returns. Timestamps are Unix **milliseconds** ([[time-values-in-milliseconds]]). |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `status` | `"awaitingSelection"` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `backup.run`

Run backups. `--kind` backs up that kind; `--all` fans out over every registered kind (log-and-skip on failure). All-kinds is opt-in: with neither, the run refuses and lists the kinds so the caller chooses explicitly. Each kind is written to every configured target that accepts it (this host's `backup`/`targets` config, or the built-in `local` fallback); old backups beyond the retention policy are pruned per instance, per target.

REST: `POST /api/v1/backup.run` (`backupRun`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Back up EVERY registered kind. Opt-in: with neither `--kind` nor `--all`, the run refuses and lists the kinds so a caller chooses explicitly. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `instance` | `string or null` | no | Instance to back up. Omit for every instance the kind advertises. |
| `kind` | `string or null` | no | Kind to back up (e.g. `host`). |
| `localOnly` | `boolean` | no | INTERNAL. Run on this system only. Not an operator-facing flag — see `BackupDetailArgs::local_only`. It terminates the fan-out at one hop. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `errors` | `BackupError[]` | no | Per-(target,kind,instance) failures — the run does not abort on one. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `produced` | `BackupRecord[]` | no | Records produced this run (across every target fanned out to). |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `systemErrors` | `string[]` | no | Systems that could not be asked to run. Distinct from `errors`: those are backups that were ATTEMPTED and failed, these were never started at all, and an operator must be able to tell those apart. |
| `targets` | `string[]` | no | Targets this run wrote to (`<kind>/<name>`). |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `unchanged` | `UnchangedBackup[]` | no | Backups the kind skipped because nothing changed since the latest one. |

## `backup.sync`

Sync one opted-in kind with the other hosts sharing its targets, on THIS host only. For each instance: pull the targets, restore the newest backup if another host wrote it, back up (a kind reporting nothing changed commits nothing), prune, then push the targets that changed. Restoring overwrites live state, so only kinds advertising `syncable` run, never `host`. A failing instance is reported and the rest still sync.

REST: `POST /api/v1/backup.sync` (`backupSync`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `instance` | `string or null` | no | One instance to sync. Omit for every instance the kind advertises here plus every instance already present in the kind's targets, so a host pulls instances it has never backed up. |
| `kind` | `string` | no | Kind to sync (e.g. `game-saves`). Only kinds that advertise `syncable` are accepted; `host` never is. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `errors` | `string[]` | no | Failures not tied to one instance: enumeration, target refresh/open/sync. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `instances` | `SyncInstanceOutcome[]` | no |  |
| `kind` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `targets` | `string[]` | no | Targets bound to the kind that were synced (`<kind>/<name>`). |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `backup.verify`

Test-restore the newest backup of every kind/instance on THIS host: copy its payload from each configured target into scratch, compare the copy's digest with the `payloadDigest` recorded at commit, record the result beside the backup and remove the scratch copy. Live state is never touched. Schedule it with a `schedule` row whose job is `backup.verify`; the backup-safety audit raises an alert when it fails.

REST: `POST /api/v1/backup.verify` (`backupVerify`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `instance` | `string or null` | no | Restrict to one instance within the kind. Omit for every instance. |
| `kind` | `string or null` | no | Restrict to one kind (e.g. `host`). Omit for every kind. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `verified` | `BackupVerifyRow[]` | yes |  |
