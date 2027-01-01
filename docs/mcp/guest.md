# guest

## `guest.exec`

Run an allowlisted command inside a guest, returning its captured stdout/stderr/exit code. Routes to the LXC seam or the VM guest-agent backend by the guest's kind. Admin-only and side-effecting — mirrors the `orca admin lxc-exec` privilege boundary.

REST: `POST /api/v1/guest.exec` (`guestExec`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `argv` | `string[]` | no | Command + args to run inside the guest. `argv[0]` must be on the lxc-exec allowlist or the seam refuses it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string` | no | Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from the unit registry's kind for this id). |
| `node` | `string or null` | no | PVE node within the scope. For an LXC, the orca member of that name runs the request; omitted, this host does. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `scope` | `string or null` | no | PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it. |
| `timeoutMs` | `integer or null` | no | Overall deadline in milliseconds. Omit for the provider default. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `exitCode` | `integer or null` | no | Process exit code, when it terminated normally. `None` if it was killed by a signal (see [`signal`](ExecOutput::signal)) or timed out before exiting. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `signal` | `integer or null` | no | Signal/exception number, when the process was abnormally terminated. |
| `stderr` | `string` | no | Captured stderr (UTF-8 lossy), up to the request's output cap. |
| `stderrTruncated` | `boolean` | no | stderr was truncated (by the guest agent or by the output cap). |
| `stdout` | `string` | no | Captured stdout (UTF-8 lossy), up to the request's output cap. |
| `stdoutTruncated` | `boolean` | no | stdout was truncated (by the guest agent or by the output cap). |
| `summary` | `string` | no | One-line human summary of the intent. |
| `timedOut` | `boolean` | no | The deadline elapsed before the process exited; output is whatever was captured up to that point and `exit_code` is `None`. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `guest.read_packages`

Read a guest's OS release and installed-package databases through a fixed command set.

REST: `POST /api/v1/guest.read_packages` (`guestReadPackages`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | no | Target guest id (a Proxmox vmid — LXC or VM). |
| `node` | `string or null` | no | PVE node within the scope. Only the VM/guest-agent backend needs it. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `scope` | `string or null` | no | PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `apkInstalled` | `string or null` | no |  |
| `dpkgStatus` | `string or null` | no |  |
| `osRelease` | `string or null` | no |  |
| `rpmPackages` | `string or null` | no |  |
| `truncated` | `boolean` | yes |  |

## `guest.write_file`

Write a file into a guest — the confined `pct push` seam for an LXC, the guest-agent `file-write` for a VM. Admin-only and side-effecting — mirrors the `orca admin lxc-push` privilege boundary; the payload never rides argv.

REST: `POST /api/v1/guest.write_file` (`guestWriteFile`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `allowUnparseable` | `boolean` | no | Push the bytes even if they do not parse as the format `path`'s extension declares. The escape hatch for repairing an already-corrupt file with an intermediate state; every use is logged at WARN with the parse error. |
| `contents` | `string` | no | File contents. Slice-2 CLI surface takes UTF-8 text mapped to bytes; a future slice can add a base64/`@file` form for binary/secret payloads. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string` | no | Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from the unit registry's kind for this id). |
| `mode` | `string or null` | no | POSIX mode as an octal string (e.g. `0640`). Omit for the guest default. |
| `node` | `string or null` | no | PVE node within the scope. For an LXC, the orca member of that name runs the request; omitted, this host does. |
| `owner` | `string or null` | no | Owner as `user` or `user:group`. Omit for the guest default. |
| `path` | `string` | no | Absolute destination path inside the guest. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `scope` | `string or null` | no | PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it. |

### Output (`null or ExecutionPlan`)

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
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
