# config.source

## `config.source.apply`

Validate, plan and apply the checkout's head on this system. Every problem is reported at once and nothing applies while any remain. A change whose introducing commit lacks the authority it needs is held. An approver with that authority lifts the hold by calling this with `commit` set to the held commit; the approval covers exactly the commits that introduced the held changes. `dryRun` plans without applying.

REST: `POST /api/v1/config.source.apply` (`configSourceApply`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `commit` | `string or null` | no | The commit that was reviewed. Required unless `dryRun`; refused unless the checkout is at exactly this commit. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |

### Output (`RunReport or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `approver` | `Approver or null` | no | The operator who approved the held commit. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `identities` | `CommitIdentity[]` | no | Who each commit that introduced a change maps to. |
| `inputs` | `any` | no |  |
| `outcome` | `RunOutcome` | no |  |
| `plan` | `SourcePlan` | no | What a config repo commit does to this system. Nothing in it has been applied. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `config.source.diff`

Plan the checkout's head without applying it: every object it creates, updates, adopts or deletes on this system, the authority each needs, the commit that introduced it and whether that commit carries the authority, and every problem in the commit at once. Also validates every fleet-wide document under `config/_fleet/`. Read-only.

REST: `POST /api/v1/config.source.diff` (`configSourceDiff`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `fleetDocuments` | `FleetDocumentCheck[]` | yes | Every fleet-wide document under `config/_fleet/`, validated against its typed schema. |
| `report` | `any` | yes |  |

## `config.source.event.list`

The config repo pipeline's audit trail, newest first: webhook deliveries, pulls, plans, rejections, holds, applies and failures, each with its commit and actor.

REST: `POST /api/v1/config.source.event.list` (`configSourceEventList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `limit` | `integer or null` | no | Most events to return, newest first. Default 100, max 1000. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `events` | `SourceEvent[]` | yes |  |

## `config.source.object.list`

Every live object on this system that the config repo declares, with the file that declares it and the commit that applied it.

REST: `POST /api/v1/config.source.object.list` (`configSourceObjectList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `objects` | `ObjectSource[]` | yes | Every live object the config repo declares, with the file and commit that applied it. |

## `config.source.propose`

Propose a change to a fleet document under `config/_fleet/` for review: validate the new document against its typed schema, commit it on a new `orca/propose/<id>` branch from `base` as orca's own unsigned, non-admin identity, push the branch, and open a change request on the config repo's forge through the registered change host. Nothing changes until a person with `admin` authority merges it with a signed commit and the config pipeline applies it. `dryRun` validates and plans without writing.

REST: `POST /api/v1/config.source.propose` (`configSourcePropose`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `base` | `string` | yes | The commit the edit was made against; the proposal branch starts there, so a newer change to the document shows as a conflict on the forge. |
| `document` | `string` | yes | File name under `config/_fleet/`, e.g. `rollout.toml`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `setting` | `string or null` | no | The setting this change proposes, when a setting asked for it. |
| `text` | `string` | yes | The whole new document. It must pass the document's typed validation. |
| `title` | `string` | yes | Title of the change request. |
| `value` | `string or null` | no | The value the setting would take once the change is merged and applied. |

### Output (`ExecutionPlan or Proposal`)

| Field | Type | Required | Description |
|---|---|---|---|
| `branch` | `string` | no | The pushed branch carrying the commit. |
| `change` | `any` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `commit` | `string` | no |  |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `document` | `string` | no |  |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string` | no |  |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `setting` | `string or null` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `value` | `string or null` | no |  |

## `config.source.pull`

Fast-forward the checkout to the configured branch, cloning it when absent. Applies nothing; the watcher or `config.source.apply` does.

REST: `POST /api/v1/config.source.pull` (`configSourcePull`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `head` | `string` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `previous` | `string or null` | no |  |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `config.source.signer.delete`

Remove a signing principal's binding; commits it signs then carry no authority.

REST: `POST /api/v1/config.source.signer.delete` (`configSourceSignerDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `principal` | `string` | yes | The principal to unbind. |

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

## `config.source.signer.list`

Every signing principal bound to an orca user. A verified commit carries the bound user's authority; an unbound signer carries none.

REST: `POST /api/v1/config.source.signer.list` (`configSourceSignerList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `signers` | `SignerBinding[]` | yes |  |

## `config.source.signer.upsert`

Bind a signing principal from the allowed-signers file to an orca user, so commits it signs carry that user's authority. Kept on this system only; it never replicates.

REST: `POST /api/v1/config.source.signer.upsert` (`configSourceSignerUpsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `principal` | `string` | yes | The principal git reports for a verified signature, as listed in the allowed-signers file. |
| `userId` | `string (uuid)` | yes | Id of the orca user, a UUIDv7. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `boundAtMs` | `integer (int64)` | no |  |
| `boundBy` | `string` | no | The operator who made the binding. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string` | no | UUIDv7. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `principal` | `string` | no | The principal git reports for a verified signature. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `userId` | `string` | no | Id of the orca user, a UUIDv7. |

## `config.source.status`

Report the config repo: its setting, the checkout's head, the last applied commit, any commit held for an approver, and daemon liveness. Read-only.

REST: `POST /api/v1/config.source.status` (`configSourceStatus`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `appliedCommit` | `string or null` | no | The last commit this system applied. |
| `checkoutPresent` | `boolean` | yes |  |
| `daemonLive` | `boolean` | yes | Whether the daemon is live enough to validate (config schemas registered). |
| `head` | `string or null` | no | The commit the checkout is at. |
| `held` | `HeldPlan or null` | no | A commit waiting for an approver with the authority it needs. |
| `liveConfigRows` | `integer (uint)` | yes |  |
| `liveUnitOps` | `integer (uint)` | yes |  |
| `liveness` | `string` | yes |  |
| `repo` | `ConfigRepo or null` | no | The configured config repo; absent until one is set. |
| `schemasRegistered` | `integer (uint)` | yes |  |

## `config.source.sync`

Do what the watcher does now: pull, then validate, plan and apply or hold the new head with only the authority of the commits that introduced each change. A head that is already applied, held or rejected is left alone.

REST: `POST /api/v1/config.source.sync` (`configSourceSync`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `head` | `string` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `previous` | `string or null` | no | The commit this system had applied before the sync. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `run` | `RunReport or null` | no | What the new commit did. Absent when the head was already applied, is held, or was already rejected. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
