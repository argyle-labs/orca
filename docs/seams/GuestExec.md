# GuestExec

Runs a command inside a guest and writes files into it.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `GuestExec` | `guest_exec` | 1 | `workloads` |

## Ops

### `exec`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `guest` | `GuestRef` | yes | Locates one guest in a provider's own namespace. Kept transport-agnostic: the proxmox VM backend reads `scope` as the PVE endpoint, `node` as the PVE node, and `id` as the vmid; a docker backend would read `scope` as the docker host and `id` as the container; an ssh backend reads `id` as the host. The provider interprets the fields — core never parses them. |
| `request` | `ExecRequest` | yes | A command to run inside a guest, plus the loop policy the provider honours. |

#### Output (`ExecOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `exitCode` | `integer or null` | no | Process exit code, when it terminated normally. `None` if it was killed by a signal (see [`signal`](ExecOutput::signal)) or timed out before exiting. |
| `signal` | `integer or null` | no | Signal/exception number, when the process was abnormally terminated. |
| `stderr` | `string` | yes | Captured stderr (UTF-8 lossy), up to the request's output cap. |
| `stderrTruncated` | `boolean` | no | stderr was truncated (by the guest agent or by the output cap). |
| `stdout` | `string` | yes | Captured stdout (UTF-8 lossy), up to the request's output cap. |
| `stdoutTruncated` | `boolean` | no | stdout was truncated (by the guest agent or by the output cap). |
| `timedOut` | `boolean` | no | The deadline elapsed before the process exited; output is whatever was captured up to that point and `exit_code` is `None`. |

Errors: `anyhow::Error`

### `write_file`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `guest` | `GuestRef` | yes | Locates one guest in a provider's own namespace. Kept transport-agnostic: the proxmox VM backend reads `scope` as the PVE endpoint, `node` as the PVE node, and `id` as the vmid; a docker backend would read `scope` as the docker host and `id` as the container; an ssh backend reads `id` as the host. The provider interprets the fields — core never parses them. |
| `request` | `WriteFileRequest` | yes | A file to write into a guest, with optional POSIX mode/owner. NOTE: not every transport sets mode/owner natively (the QEMU guest agent's `file-write` writes content only), so a provider that lacks native support applies them with a chained `chmod`/`chown` exec after the write. When `mode`/`owner` are `None` the guest's defaults (the agent's effective umask/uid) apply. |

#### Output

None.

Errors: `anyhow::Error`
