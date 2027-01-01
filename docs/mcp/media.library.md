# media.library

## `media.library.dedupe`

Collapse duplicate copies of one identity within a scope. Each backend reports the changes it made, or under dry-run the changes it would make.

REST: `POST /api/v1/media.library.dedupe` (`mediaLibraryDedupe`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string or null` | no | Ask only this backend. Omit to fan out to every capable backend. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `ids` | `string[]` | no | Scope to one item by external id `<source>:<id>`. Repeatable. |
| `library` | `string or null` | no | Scope to one backend-local library/section. |
| `mediaType` | `string` | no | Media type whose backends are asked. |
| `path` | `string or null` | no | Scope to one filesystem path. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `title` | `string or null` | no | Scope to one item by title. |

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
| `mediaType` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `results` | `MediaBackendResult_MaintenanceReport[]` | no | One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `media.library.scan`

Scan/refresh a library scope (whole library, one section, one path, or one item) on every server of the media type that advertises `scan`, or on `--backend` only.

REST: `POST /api/v1/media.library.scan` (`mediaLibraryScan`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string or null` | no | Ask only this backend. Omit to fan out to every capable backend. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `ids` | `string[]` | no | Scope to one item by external id `<source>:<id>`. Repeatable. |
| `library` | `string or null` | no | Scope to one backend-local library/section. |
| `mediaType` | `string` | no | Media type whose backends are asked. |
| `path` | `string or null` | no | Scope to one filesystem path. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `title` | `string or null` | no | Scope to one item by title. |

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
| `mediaType` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `results` | `MediaBackendResult_MediaMutation[]` | no | One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `media.library.status`

What each server of the media type holds for a scope: item count and identity-keyed entries with the editions held.

REST: `POST /api/v1/media.library.status` (`mediaLibraryStatus`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string or null` | no | Ask only this backend. Omit to fan out to every capable backend. |
| `ids` | `string[]` | no | Scope to one item by external id `<source>:<id>`. Repeatable. |
| `library` | `string or null` | no | Scope to one backend-local library/section. |
| `mediaType` | `string` | no | Media type whose backends are asked. |
| `path` | `string or null` | no | Scope to one filesystem path. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `title` | `string or null` | no | Scope to one item by title. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `mediaType` | `string` | yes |  |
| `results` | `MediaBackendResult_LibraryState[]` | yes | One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb. |
