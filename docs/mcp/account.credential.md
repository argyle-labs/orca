# account.credential

## `account.credential.overview`

For the signed-in person: each app login that is theirs, how to sign in to it, every way they can reach it ranked, and the reveal and change-password actions. Never carries a credential value.

REST: `POST /api/v1/account.credential.overview` (`accountCredentialOverview`)

### Input

None.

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

## `account.credential.reveal`

Shows a person their own credential for one app account, signed in themselves. Owning the account is the authority; a delegated token is not the owner acting. Every reveal is audited.

REST: `POST /api/v1/account.credential.reveal` (`accountCredentialReveal`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `username` | `string` | yes |  |
| `value` | `string` | yes |  |

## `account.credential.rotate`

Rotate one app account's credential: a new value is stored, applied in the app, and verified. Its owner, signed in themselves, or an admin may rotate it. The new value is returned once, in this answer, and is never kept in a plan. dryRun returns the plan to pass to activities.patch.

REST: `POST /api/v1/account.credential.rotate` (`accountCredentialRotate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `failedStep` | `RotateStep or null` | no | One of: `store`, `apply_owner`, `apply_consumer`, `verify`, `recover`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `newValue` | `RevealedCredential or null` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `reason` | `string or null` | no |  |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `status` | `RotateStatus` | no | One of: `planned`, `rotated`, `failed`, `rolled_back`, `rollback_incomplete`, `recovered`. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
