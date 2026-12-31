# service

## `service.create`

Create a service artifact. `action=deploy` builds the backend's `WorkloadSpec` and places it on a matching deploy target — the service backend describes *what* to run; the deploy target runs it (composition, not duplication). `action=backup` snapshots a service instance's config/data, delegating to the backend's own backup engine (no duplicate logic here).

REST: `POST /api/v1/service.create` (`serviceCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `ServiceCreateAction or null` | no | Which create action to run: `deploy` or `backup`. One of: `deploy`, `backup`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `endpoint` | `EndpointArgs` | no |  |
| `loopbackPublish` | `boolean` | no | `deploy`: also publish every port on `127.0.0.1`, for same-host clients such as a reverse proxy whose upstream is loopback. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `targetId` | `string or null` | no | `deploy`: UUID of the deploy target to launch on (see `deploy.list`). Absent = the single target matching `--host` + `--runtime`. |

### Output (`DeployOutcome or BackupOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `artifact` | `BackupArtifact` | no | A backup artifact produced by [`ServiceBackend::backup`], restorable via [`ServiceBackend::restore`]. The path is on the deploy target's filesystem. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detail` | `string or null` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string or null` | no | Runtime-native id the target assigned (CT id, container id, VMID). |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `state` | `string or null` | no | State after the operation (`running`, `stopped`, …), best-effort. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `workload` | `string` | no | The workload name acted on. |

## `service.detail`

Detail for a service instance. `view=status` returns health/diagnostics.

REST: `POST /api/v1/service.detail` (`serviceDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `endpoint` | `EndpointArgs` | no |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `view` | `ServiceDetailView` | no | Which facet to report. Defaults to `status`. One of: `status`. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `string` | no |  |
| `healthy` | `boolean` | yes |  |
| `info` | `any` | no |  |

## `service.health`

Fleet-wide service health. With no `--service`, probes every REGISTERED INSTANCE concurrently (each under a short timeout) and returns a typed row per instance, projected into the generic `contract::health::Health` enum. A provider with no registered instance reports `unknown` and says so — it is not probed, because there is no address to probe, and a provider nobody registered is not a provider that is down. Register one with `service.instance.create --route`. With `--service`, probes just that named provider using the endpoint given on the call. This is an explicit on-demand aggregate — not a cached poll, and never wired into `service.list`/`containers.list`/`system.list` hot reads.

REST: `POST /api/v1/service.health` (`serviceHealth`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `host` | `string` | no | Deploy-target host the instance runs on, for a single-provider probe. |
| `instance` | `string` | no | Instance name for a single-provider probe. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `routes` | `string[]` | no | Reachability routes for a single-provider probe, repeatable, each `kind:scheme://host[:port]` (see `service.deploy --route`). Probed in priority order until one answers. |
| `service` | `string or null` | no | Probe only this provider. Omit for the fleet-wide aggregate across every registered backend. |
| `timeoutMs` | `integer or null` | no | Per-backend probe timeout in milliseconds (clamped to [100, 5000]; default 1000). Bounds the aggregate so one slow backend can't stall it. |
| `token` | `string` | no | API token / credential for a single-provider probe. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `errors` | `string[]` | no | Per-backend probe failures (timeouts, transport errors). Recorded, not fatal — a failing backend still appears in `services` as `unknown`. |
| `services` | `ServiceHealthRow[]` | no | One row per probed backend, sorted by provider name. |

## `service.list`

Every service backend registered with this daemon, with the runtimes and lifecycle capabilities each advertises. Empty before any service plugin loads.

REST: `POST /api/v1/service.list` (`serviceList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `providers` | `ServiceProvider[]` | yes |  |
| `total` | `integer or null` | no | Total providers across all pages. |

## `service.overview`

Every service instance orca manages and where it runs, counted by runtime and system, with any turned-off service as attention.

REST: `POST /api/v1/service.overview` (`serviceOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `attention` | `Attention[]` | yes |  |
| `breakdown` | `Block[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `services` | `ServiceRow[]` | yes |  |

## `service.update`

Update a running service instance. `action=configure` applies a service-specific config payload idempotently; `action=restore` restores the instance from a backup artifact path (`--from`).

REST: `POST /api/v1/service.update` (`serviceUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `ServiceUpdateAction or null` | no | Which update action to run: `configure` or `restore`. One of: `configure`, `restore`. |
| `config` | `string` | no | `configure`: service-specific configuration payload (JSON the backend interprets). Defaults to `{}`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `endpoint` | `EndpointArgs` | no |  |
| `from` | `string or null` | no | `restore`: path of the backup artifact to restore from. |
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
| `ok` | `boolean` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `service.view`

One service: where it runs, its state, and how many routes it has, by seam. Its addresses are on its routes page.

REST: `POST /api/v1/service.view` (`serviceView`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `serviceId` | `string (uuid)` | yes | The service. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `attention` | `Attention[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `sections` | `ServiceSection[]` | yes |  |
| `service` | `Ref` | yes |  |
| `subtitle` | `Segment[]` | yes |  |
