# account

## `account.create`

Record an account on a unit, backed by an orca secret no other account uses. With managed, the provider creates it on the unit from the secret's current value.

REST: `POST /api/v1/account.create` (`accountCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `kind` | `AccountKind` | yes | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | no |  |
| `name` | `string` | yes |  |
| `ownerUserId` | `string or null` | no | The orca user this app login belongs to. Owning it is the authority to reveal or rotate it through `account.credential.*`. Only an `app_user` account can have an owner. |
| `provider` | `string` | yes |  |
| `roles` | `string[]` | no |  |
| `secretRef` | `string` | yes |  |
| `tags` | `string[]` | no |  |
| `unitId` | `string (uuid)` | yes |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `createdAt` | `integer (int64)` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `enabled` | `boolean` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string (uuid)` | no |  |
| `inputs` | `any` | no |  |
| `kind` | `AccountKind` | no | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | no |  |
| `name` | `string` | no |  |
| `ownerUserId` | `string or null` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `provider` | `string` | no |  |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `roles` | `string[]` | no |  |
| `secretRef` | `string` | no |  |
| `state` | `AccountState` | no | One of: `pending`, `active`. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tags` | `string[]` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `unitId` | `string (uuid)` | no |  |
| `updatedAt` | `integer (int64)` | no |  |

## `account.delete`

Forget an account. Refused while other units hold it or a rotation is unfinished. A managed account is deleted from its unit first. The secret is left in place and reported.

REST: `POST /api/v1/account.delete` (`accountDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string (uuid)` | yes |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `deleted` | `boolean` | no |  |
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
| `secretExists` | `boolean` | no |  |
| `secretRef` | `string` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `account.detail`

One account by id. Never returns a credential value.

REST: `POST /api/v1/account.detail` (`accountDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `createdAt` | `integer (int64)` | yes |  |
| `enabled` | `boolean` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `kind` | `AccountKind` | yes | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | yes |  |
| `name` | `string` | yes |  |
| `ownerUserId` | `string or null` | no |  |
| `provider` | `string` | yes |  |
| `roles` | `string[]` | yes |  |
| `secretRef` | `string` | yes |  |
| `state` | `AccountState` | yes | One of: `pending`, `active`. |
| `tags` | `string[]` | yes |  |
| `unitId` | `string (uuid)` | yes |  |
| `updatedAt` | `integer (int64)` | yes |  |

## `account.list`

List accounts on every unit, filtered by unit, kind or tag. Never returns a credential value.

REST: `POST /api/v1/account.list` (`accountList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no |  |
| `kind` | `AccountKind or null` | no | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `limit` | `integer or null` | no |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `tag` | `string or null` | no |  |
| `unitId` | `string or null` | no |  |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `accounts` | `Account[]` | yes |  |
| `nextCursor` | `string or null` | no |  |
| `total` | `integer or null` | no |  |

## `account.overview`

Every account orca manages, counted by kind and app, with its roles.

REST: `POST /api/v1/account.overview` (`accountOverview`)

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

## `account.recover`

Finish an interrupted rotation: restore the stored value held before it and push that value to the owning unit and every bound holder. Refused while any orca process on this host is still rotating the account.

REST: `POST /api/v1/account.recover` (`accountRecover`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string (uuid)` | yes |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `failure` | `RotateFailure or null` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `name` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `rollbackErrors` | `string[]` | no |  |
| `rotationId` | `string or null` | no |  |
| `secretRef` | `string` | no |  |
| `status` | `RotateStatus` | no | One of: `planned`, `rotated`, `failed`, `rolled_back`, `rollback_incomplete`, `recovered`. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `targets` | `RotateTarget[]` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `vaultRestored` | `boolean or null` | no |  |

## `account.rotate`

Rotate a managed account's credential: store a new value keeping the previous one restorable, apply it on the owning unit and every bound holder, then verify all of them. Any failure restores every unit and the stored value. dryRun lists the units that would change.

REST: `POST /api/v1/account.rotate` (`accountRotate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `preview` | `boolean` | no |  |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `failure` | `RotateFailure or null` | no |  |
| `name` | `string` | yes |  |
| `rollbackErrors` | `string[]` | no |  |
| `rotationId` | `string or null` | no |  |
| `secretRef` | `string` | yes |  |
| `status` | `RotateStatus` | yes | One of: `planned`, `rotated`, `failed`, `rolled_back`, `rollback_incomplete`, `recovered`. |
| `targets` | `RotateTarget[]` | yes |  |
| `vaultRestored` | `boolean or null` | no |  |

## `account.update`

Change an account's roles, enabled state or tags. A managed account's roles and enabled state are applied on its unit first.

REST: `POST /api/v1/account.update` (`accountUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `clearOwner` | `boolean` | no | Take this app login away from its owner. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `enabled` | `boolean or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `ownerUserId` | `string or null` | no | Hand this app login to another orca user. |
| `roles` | `array or null` | no |  |
| `tags` | `array or null` | no |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `createdAt` | `integer (int64)` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `enabled` | `boolean` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string (uuid)` | no |  |
| `inputs` | `any` | no |  |
| `kind` | `AccountKind` | no | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | no |  |
| `name` | `string` | no |  |
| `ownerUserId` | `string or null` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `provider` | `string` | no |  |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `roles` | `string[]` | no |  |
| `secretRef` | `string` | no |  |
| `state` | `AccountState` | no | One of: `pending`, `active`. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tags` | `string[]` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `unitId` | `string (uuid)` | no |  |
| `updatedAt` | `integer (int64)` | no |  |

## `account.verify`

Check that the live credential on the owning unit and every bound holder matches the stored value. Reports drift per unit; never returns a value.

REST: `POST /api/v1/account.verify` (`accountVerify`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string (uuid)` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inSync` | `boolean` | no |  |
| `inputs` | `any` | no |  |
| `name` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `secretRef` | `string` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `targets` | `VerifyTarget[]` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
