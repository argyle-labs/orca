# reclaim.policy

## `reclaim.policy.show`

The reclaim policy in effect on this host: the most specific stored scope's policy, absent fields taking their defaults.

REST: `POST /api/v1/reclaim.policy.show` (`reclaimPolicyShow`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `buildCacheKeepBytes` | `integer or null` | no | Shrink the build cache to this many bytes. Default 10 GiB. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `critFreePct` | `integer or null` | no | Critical when a filesystem has less than this percent free. Default 5. |
| `danglingImages` | `boolean or null` | no | Remove untagged images. Default true. |
| `danglingVolumes` | `boolean or null` | no | Remove anonymous volumes nothing mounts. Default true. |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `keepTagsPerRepo` | `integer or null` | no | Newest tagged images kept per repository regardless of age. Default 2. |
| `neverStartedHours` | `integer or null` | no | Remove containers created but never started once this many hours old. 0 turns the rule off. Default 24. |
| `orphanVolumeDays` | `integer or null` | no | Remove named volumes nothing owns or mounts once this many days old. 0 turns the rule off. Default 7. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `protect` | `string[]` | no | Ids, names, image references or owner names never removed. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `scheduleHours` | `integer or null` | no | Run this policy on its own every this many hours. Absent or 0: never runs unattended. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `unusedContainerDays` | `integer or null` | no | Remove stopped containers nothing owns once unused this many days. 0 turns the rule off. Default 14. |
| `unusedImageDays` | `integer or null` | no | Remove tagged images no container uses once unused this many days, beyond the newest kept per repository. 0 turns the rule off. Default 30. |
| `unusedNetworks` | `boolean or null` | no | Remove networks nothing owns or uses. Default true. |
| `warnFreePct` | `integer or null` | no | Warn when a filesystem has less than this percent free. Default 15. |
| `warnReclaimableBytes` | `integer or null` | no | Warn when the policy could reclaim at least this many bytes. Default 20 GiB. |

## `reclaim.policy.upsert`

Replace the reclaim policy at one scope. Setting `scheduleHours` opts this host into reclaiming on its own on that interval.

REST: `POST /api/v1/reclaim.policy.upsert` (`reclaimPolicyUpsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `buildCacheKeepBytes` | `integer or null` | no | Shrink the build cache to this many bytes. Default 10 GiB. |
| `critFreePct` | `integer or null` | no | Critical when a filesystem has less than this percent free. Default 5. |
| `danglingImages` | `boolean or null` | no | Remove untagged images. Default true. |
| `danglingVolumes` | `boolean or null` | no | Remove anonymous volumes nothing mounts. Default true. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `keepTagsPerRepo` | `integer or null` | no | Newest tagged images kept per repository regardless of age. Default 2. |
| `neverStartedHours` | `integer or null` | no | Remove containers created but never started once this many hours old. 0 turns the rule off. Default 24. |
| `orphanVolumeDays` | `integer or null` | no | Remove named volumes nothing owns or mounts once this many days old. 0 turns the rule off. Default 7. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `protect` | `string[]` | no | Ids, names, image references or owner names never removed. |
| `scheduleHours` | `integer or null` | no | Run this policy on its own every this many hours. Absent or 0: never runs unattended. |
| `scope` | `string or null` | no | `fleet`, `class:<name>` or `member:<id>`; the most specific scope's policy applies whole. Defaults to this member. |
| `unusedContainerDays` | `integer or null` | no | Remove stopped containers nothing owns once unused this many days. 0 turns the rule off. Default 14. |
| `unusedImageDays` | `integer or null` | no | Remove tagged images no container uses once unused this many days, beyond the newest kept per repository. 0 turns the rule off. Default 30. |
| `unusedNetworks` | `boolean or null` | no | Remove networks nothing owns or uses. Default true. |
| `warnFreePct` | `integer or null` | no | Warn when a filesystem has less than this percent free. Default 15. |
| `warnReclaimableBytes` | `integer or null` | no | Warn when the policy could reclaim at least this many bytes. Default 20 GiB. |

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
| `policy` | `ReclaimPolicy` | no | What a host reclaim may remove and when the monitor speaks up. Every absent field takes its default. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `scope` | `string` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `warning` | `string or null` | no |  |
