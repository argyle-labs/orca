# web

## `web.update`

The single web-route ownership tool. Mutates only when `--path` and `--owner` are both given: it makes that provider the active owner of that exact path and persists the choice; a bad selection is refused non-fatally (the incumbent keeps serving). Omit both args and it is a pure read, reporting every registered path, its active owner, and any contenders. Mirrors how a contested `/` is resolved: the user picks a different UI plugin here.

REST: `POST /api/v1/web.update` (`webUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `owner` | `string or null` | no | Provider name to make the active owner of `--path`. Requires `--path`. |
| `path` | `string or null` | no | Exact route path to assign an owner for (e.g. `/`). Omit to read-only probe the route table. |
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
| `notes` | `string[]` | no | Human-readable notes (e.g. why a selection was refused). |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `routes` | `WebRouteStatus[]` | no | Every registered exact path and its active owner + contenders. |
| `selected` | `WebRouteStatus or null` | no | Set when this call assigned an owner (`path` was provided). |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
