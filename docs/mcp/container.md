# container

## `container.create`

Run a one-shot command inside a container/CT and return its captured output (`action=exec`). Routes to the owning runtime adapter (`docker exec` / `pct exec`). The building block for operator shells and the migration engine's in-guest steps.

REST: `POST /api/v1/container.create` (`containerCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `ContainerCreateAction or null` | no | Which create action to run. `exec` is currently the only one. One of: `exec`. |
| `cmd` | `string[]` | no | Command + args to run inside the container, e.g. `--cmd sh --cmd -c --cmd "echo hi"`. The first element is the program. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string` | no | Container / CT id (docker id-or-name, lxc vmid). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `runtime` | `string or null` | no | Which runtime owns the container. Optional when only one runtime is present on the host. |
| `stdin` | `string or null` | no | Optional data fed to the command's standard input. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `exitCode` | `integer or null` | no | Process exit code, when the runtime reported it. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `stderr` | `string` | no |  |
| `stdout` | `string` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `container.detail`

Detail for a container. `view=logs` tails the container's logs, routing to the owning runtime adapter (docker via the engine API, lxc via the CT's own journal over `pct exec`). `remote_ok` is the default, so this works across the mesh through `mesh/exec`.

REST: `POST /api/v1/container.detail` (`containerDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | no | Container / CT id (docker id-or-name, lxc vmid). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `runtime` | `string or null` | no | Which runtime owns the container. Optional when only one runtime is present on the host. |
| `system` | `string or null` | no | The system this container lives on, by id or display name. Optional: orca finds the owner itself when this is omitted. Pass it to skip the search, or to disambiguate an id that exists on more than one system. Naming the system is addressing the container precisely, not choosing where to run (#647). |
| `tail` | `integer or null` | no | Maximum number of recent log lines to return (default 200). |
| `view` | `ContainerDetailView` | no | Which facet to report. Defaults to `logs`. One of: `logs`. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |
| `logs` | `string` | yes | Combined stdout+stderr log body, newest-`tail` lines. |
| `runtime` | `string` | yes |  |

## `container.list`

List containers across every registered adapter on this host. When the adapter registry is empty (no host bootstrap ran, no adapters wired in tests), [`adapters::builtin_adapters`] is consulted as a fallback so the tool is useful straight out of the box.

REST: `POST /api/v1/container.list` (`containerList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean or null` | no | Include stopped / exited / dead containers in addition to running. Defaults to true — the reconciler's whole point is acting on non-running rows. |
| `allSystems` | `boolean or null` | no | Report containers across EVERY system in the mesh. Each row already carries the system it lives on. Opt-in, not the default: this fans out live to every system, which is exactly what the hot read paths are barred from doing. A caller that wants the fleet picture asks for it. |
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `runtime` | `string or null` | no | Restrict to one runtime. When unset, every detected runtime on this host contributes rows. |
| `system` | `string or null` | no | Report the containers belonging to ONE system, by its id (the stable machine id) or its display name. Omit for this system. The system is the RESOURCE this names — "a system's containers" — never a host selector. orca resolves the id to a route internally; the caller never says where to run (#647). |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `adapterErrors` | `AdapterListError[]` | no | Per-adapter failure rows. An adapter that errors during `list()` does not fail the whole tool — its kind + error message land here so the caller sees the partial picture explicitly. |
| `containers` | `Container[]` | yes | Container rows aggregated across every registered adapter on this host, sorted by `(host, name)`. |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `runtimes` | `string[]` | yes | Runtimes the local host successfully detected via the probe. |
| `systemErrors` | `string[]` | no | Systems that could not be asked during an `--all-systems` fan-out, one entry each. Recorded, never fatal: a fleet view missing one host is still worth having, but only if it says which host is missing. An empty list on a fan-out means every system answered. |
| `total` | `integer or null` | no | Total containers across all pages. |
| `truncated` | `boolean` | no | True when some system's answer was capped, so the fleet view is incomplete. |

## `container.update`

Drive a container-lifecycle imperative. `reconcile`/`reconcile_dry` run a (real / plan-only) reconcile pass across every registered adapter; `unhold` clears a `Held` breaker record; `unwedge` manually triggers recovery for a wedged container — routing through the same free fns the auto-recovery loop uses (one handler, many skins, [[feedback-cli-api-mcp-one-path]]).

REST: `POST /api/v1/container.update` (`containerUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `ContainerUpdateAction or null` | no | Which update action to run. One of: `reconcile`, `reconcile_dry`, `unhold`, `unwedge`. |
| `containerId` | `string or null` | no | Runtime-native container id (docker id, lxc vmid as a string). Required for `unhold`/`unwedge`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `host` | `string or null` | no | Host the container lives on. Required for `unhold`/`unwedge`. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `runtime` | `string or null` | no | Runtime kind (`docker`, `lxc`, `podman`, `nspawn`). For reconcile it filters adapters (omit = all); for unhold/unwedge it is required and names the target record. |

### Output (`ReconcileOutput or ContainersUnholdOutput or ContainersUnwedgeOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `adapterErrors` | `AdapterFailure[]` | no | Adapter `list()` failures. An adapter erroring on `list` does not fail the whole reconcile. |
| `attemptDurationSecs` | `number (double)` | no | Wall-clock seconds from start of the attempt to post-probe. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `containerId` | `string` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | True when the call ran in dry mode (no `.start()` calls, no breaker arming). Stale-mount probes still ran — they're read- only. |
| `error` | `string or null` | no | Adapter error message when the recovery call itself failed. `None` when the recovery call returned Ok, regardless of `recovered`. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `host` | `string` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `postProbe` | `string` | no | `live` / `wedged` / `unknown` / `not_applicable` — what liveness reported after the recovery call returned. |
| `previouslyHeldSince` | `string or null` | no | `held_since` from the cleared record, RFC 3339. `None` if the record's prior held_since was unset (shouldn't happen for a real Held record, but the type doesn't enforce that). |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `recovered` | `boolean` | no | True iff the post-attempt liveness probe came back `Live`. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `rows` | `ReconcileRow[]` | no | One row per container the reconciler considered. |
| `runtime` | `string` | no |  |
| `startErrors` | `StartFailure[]` | no | Adapter `start()` failures captured during execution. Empty in dry mode. |
| `status` | `string` | no | Status after the unhold — always `"watching"`. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
