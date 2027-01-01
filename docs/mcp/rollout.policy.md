# rollout.policy

## `rollout.policy.apply`

Validate and apply the fleet update policy at the config repo commit this system last applied (`config/_fleet/rollout.toml`, read from that commit, never the unapplied head or a working tree), on the controller it names. The commit that last changed the document must carry `admin` authority. Every problem in the document is reported at once and nothing is applied unless it is all valid. Returns the revision and what changes; pass that revision back as `--revision` to apply exactly what was reviewed. The applying operator's authority is what automatic rolls act with, so re-applying an unchanged document renews it. Other systems holding a policy for a different controller drop it. `dryRun` validates and diffs without applying.

REST: `POST /api/v1/rollout.policy.apply` (`rolloutPolicyApply`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `revision` | `string or null` | no | The sha256 revision that was reviewed (from a dry run). When given, the apply is refused unless the committed document is exactly that revision. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PolicyChange[]` | yes | What changes relative to the applied policy; everything is `added` on a first apply. |
| `handover` | `HandoverResult[]` | yes | Every other system asked to drop a policy naming a different controller, so only one controller ever rolls. |
| `origin` | `string` | yes | The file the policy was read from. |
| `outcome` | `PolicyApplyOutcome` | yes | One of: `validated`, `applied`, `unchanged`. |
| `previousRevision` | `string or null` | no |  |
| `revision` | `string` | yes |  |

## `rollout.policy.detail`

Show the applied fleet update policy: the meerkat document, its revision, who applied it, and what it means for every system (update mode, channel, ring, UTC maintenance window). Read-only.

REST: `POST /api/v1/rollout.policy.detail` (`rolloutPolicyDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `note` | `string or null` | no | Why there is no policy, when there is none. |
| `policy` | `PolicyView or null` | no | The applied policy. Absent until one is applied from meerkat. |

## `rollout.policy.retire`

Drop this system's rollout policy unless it names `controller`. Sent by `rollout.policy.apply` to every other system when a controller is named, so a former controller stops rolling.

REST: `POST /api/v1/rollout.policy.retire` (`rolloutPolicyRetire`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `controller` | `string (uuid)` | yes | The id of the system that is now the controller. |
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
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `outcome` | `HandoverOutcome` | no | One of: `retired`, `not_held`, `kept`, `unreachable`. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
