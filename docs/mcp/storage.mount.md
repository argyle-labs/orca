# storage.mount

## `storage.mount.create`

Author a new mount placement. A placement owns no routes — it references a share, whose canonical route set is the failover truth. Errors if the host already has a placement with the same `name` (`UNIQUE(host, name)`), or — the multi-mount guard — a placement already targeting the same `(host, target)`, unless `--force`.

REST: `POST /api/v1/storage.mount.create` (`storageMountCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `force` | `boolean` | no | Override the multi-mount guard: allow authoring a second placement whose `(host, target)` collides with an existing one. Off by default — stacking two mounts at one target is an anomaly the write path blocks. |
| `guest` | `string or null` | no | Apply this placement INSIDE a guest (an LXC vmid or VM name) hosted on `host`, rather than mounting on the host filesystem. When set, `host`'s convergence loop hands the placement to a `GuestMountApplier` (e.g. the proxmox plugin renders an `lxc.mount.entry` so an unprivileged guest gets the share mounted, lifecycle-tied to the guest). Omit for a host mount. |
| `host` | `string (uuid)` | yes | Target host (system id) — the host whose convergence loop materializes it. |
| `name` | `string` | yes | Per-host `name` label for the placement (unique per `host`). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `remountPolicy` | `string or null` | no | Serialized remount policy (per-placement host behaviour). |
| `shareId` | `string (uuid)` | yes | The `shares.id` this placement mounts. |
| `target` | `string` | yes | Absolute mountpoint on `host`. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `enabled` | `boolean` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `health` | `any` | no |  |
| `host` | `MountRef` | no | A reference to another table's row — a field that points at `<table>.id` carries the id nested under the table's name, never a bare `shareId`/`hostId` ([[no-top-level-urls-use-addresses-array]] sibling: reference-object rule). |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string` | no |  |
| `inputs` | `any` | no |  |
| `multiMounted` | `boolean` | no | Whether the convergence tick observed more than one mount stacked at this target (an anomaly: the write path blocks it, a reconcile tolerates and surfaces it here). More than one `active` route implies the same. |
| `name` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `routes` | `MountRoute[]` | no | The share's canonical routes (failover candidates), each annotated with this placement's live state. **The route self-annotates `active`** — there is no separate `activeRoute` scalar. Derived read-only from the joined share; a placement owns no routes of its own. Empty if the share is gone. |
| `share` | `MountRef` | no | A reference to another table's row — a field that points at `<table>.id` carries the id nested under the table's name, never a bare `shareId`/`hostId` ([[no-top-level-urls-use-addresses-array]] sibling: reference-object rule). |
| `summary` | `string` | no | One-line human summary of the intent. |
| `target` | `string` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `storage.mount.delete`

Remove a mount placement by `id`. Idempotent — a missing id reports `changed: false`.

REST: `POST /api/v1/storage.mount.delete` (`storageMountDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string (uuid)` | yes | Placement uuidv7 `id` to remove. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changed` | `boolean` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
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
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `storage.mount.detail`

A single placement by `id`, or by its per-host `(host, name)` pair.

REST: `POST /api/v1/storage.mount.detail` (`storageMountDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `host` | `string or null` | no | Host (system id) — with `--name`, resolves the per-host-unique placement. |
| `id` | `string or null` | no | Placement uuidv7 `id`. Preferred; unambiguous. |
| `name` | `string or null` | no | Per-host `name` label — with `--host`, resolves the placement. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean` | yes |  |
| `health` | `any` | yes |  |
| `host` | `MountRef` | yes | A reference to another table's row — a field that points at `<table>.id` carries the id nested under the table's name, never a bare `shareId`/`hostId` ([[no-top-level-urls-use-addresses-array]] sibling: reference-object rule). |
| `id` | `string` | yes |  |
| `multiMounted` | `boolean` | yes | Whether the convergence tick observed more than one mount stacked at this target (an anomaly: the write path blocks it, a reconcile tolerates and surfaces it here). More than one `active` route implies the same. |
| `name` | `string` | yes |  |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `routes` | `MountRoute[]` | yes | The share's canonical routes (failover candidates), each annotated with this placement's live state. **The route self-annotates `active`** — there is no separate `activeRoute` scalar. Derived read-only from the joined share; a placement owns no routes of its own. Empty if the share is gone. |
| `share` | `MountRef` | yes | A reference to another table's row — a field that points at `<table>.id` carries the id nested under the table's name, never a bare `shareId`/`hostId` ([[no-top-level-urls-use-addresses-array]] sibling: reference-object rule). |
| `target` | `string` | yes |  |

## `storage.mount.list`

Every mount placement, oldest-authored order stable by `(host, name)`, as a plain array of the reference-object view. Optionally scoped to one host.

REST: `POST /api/v1/storage.mount.list` (`storageMountList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `host` | `string or null` | no | Restrict to placements targeting a single host (system id). Omit for all. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`MountView[]`)

## `storage.mount.overview`

Every mount for the fleet or one system, with its sources in rank order, its health and the fix for any that is not mounted.

REST: `POST /api/v1/storage.mount.overview` (`storageMountOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `scopeId` | `string or null` | no | The system to scope to, or none for the fleet. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `attention` | `Attention[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `mounts` | `MountSummary[]` | yes |  |
| `scopes` | `ScopeOption[]` | yes |  |
| `title` | `Segment[]` | yes |  |

## `storage.mount.update`

Edit a mount placement or drive one of the mount imperatives. `action` omitted → PATCH the `mounts` placement row (CRUD); `apply` / `unmount` / `recover` → the autofs-backed imperatives, byte-for-byte unchanged.

REST: `POST /api/v1/storage.mount.update` (`storageMountUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `StorageMountAction or null` | no | Imperative action. Omit to edit the `mounts` placement row (CRUD update). One of: `apply`, `unmount`, `recover`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `enabled` | `boolean or null` | no | Enable/disable this placement. |
| `healthTimeoutSecs` | `integer or null` | no | `action=recover`: per-target liveness-probe timeout in seconds. Defaults to 5. |
| `host` | `string or null` | no | New target host (system id) for this placement. |
| `id` | `string or null` | no | Placement uuidv7 `id` (the row PK). With `action` omitted, the row to edit. With `action=apply` or `action=unmount`, the placement being ADDRESSED: orca acts on the host that row declares as its owner, not on whichever daemon took the call (#647). |
| `name` | `string or null` | no | New per-host `name` label for this placement (unique per `host`). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string or null` | no | `action=unmount`: backend provider name (e.g. `nfs`, `smb`). |
| `remountPolicy` | `string or null` | no | New serialized remount policy for this placement. |
| `shareId` | `string or null` | no | New `shares.id` this placement mounts. |
| `target` | `string or null` | no | New absolute mountpoint on `host`; also the `action=unmount` target. With `action=unmount --id`, optional — it defaults to the addressed placement's own target, and overrides it when given. |
| `trigger` | `boolean or null` | no | `action=apply`: immediately trigger each declared mountpoint after rendering so shares come up now. Defaults to true. |

### Output (`StorageMountEditOutput or StorageMountOutput or MountOutcome or StorageRecoverOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `applied` | `string[]` | no |  |
| `changed` | `string[]` | no | Config files that changed this run (the drift set). Empty = host already matched the declared store. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detail` | `string or null` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `errors` | `string[]` | no | Non-fatal errors during apply/trigger. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `healthy` | `string[]` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `mount` | `MountView` | no | A `mounts` placement projected for the API: the true PK `id`, the per-host `name` label, and `share` / `host` as nested id references. |
| `mounted` | `boolean` | no |  |
| `noStaleFound` | `boolean` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `recovered` | `boolean` | no |  |
| `refusals` | `PlanRefusal[]` | no |  |
| `reloaded` | `boolean` | no | Whether autofs was reloaded (only when something changed). |
| `rendered` | `integer (uint)` | no | Number of enabled network-share mounts rendered into the autofs map. |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `stillStale` | `string[]` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `target` | `string` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `triggered` | `string[]` | no | Mountpoints accessed to force an immediate mount (when `trigger`). |
| `userspaceMounted` | `string[]` | no | Userspace-process (object-store/FUSE) mounts brought up this run, via the owning backend's helper process rather than autofs. |
| `userspaceUnmounted` | `string[]` | no | Userspace-process mounts torn down this run (disabled rows). |

## `storage.mount.view`

One mount: its sources in rank order, its health, where it is mounted and how.

REST: `POST /api/v1/storage.mount.view` (`storageMountView`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `mountId` | `string (uuid)` | yes | The mount. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `facts` | `Fact[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `host` | `Ref or null` | no |  |
| `mount` | `Ref` | yes |  |
| `protocol` | `MountProtocol or null` | no | One of: `nfs`, `smb`. |
| `rankNote` | `Segment[]` | yes |  |
| `remediation` | `RemediationView or null` | no |  |
| `share` | `Ref` | yes |  |
| `sources` | `MountSource[]` | yes |  |
| `status` | `Status` | yes |  |
| `target` | `string` | yes |  |
