# `orca guest`

Manage guest

## `orca guest exec`

Run an allowlisted command inside a guest, returning its captured stdout/stderr/exit code. Routes to the LXC seam or the VM guest-agent backend by the guest's kind. Admin-only and side-effecting — mirrors the `orca admin lxc-exec` privilege boundary.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  | Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from the unit registry's kind for this id). |
| `--arg` | `ARG...` | no |  | Command + args to run inside the guest. `argv[0]` must be on the lxc-exec allowlist or the seam refuses it. |
| `--timeout-ms` | `TIMEOUT_MS` | no |  | Overall deadline in milliseconds. Omit for the provider default. |
| `--scope` | `SCOPE` | no |  | PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it. |
| `--node` | `NODE` | no |  | PVE node within the scope. For an LXC, the orca member of that name runs the request; omitted, this host does. |

## `orca guest read_packages`

Read a guest's OS release and installed-package databases through a fixed command set.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  | Target guest id (a Proxmox vmid — LXC or VM). |
| `--scope` | `SCOPE` | no |  | PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it. |
| `--node` | `NODE` | no |  | PVE node within the scope. Only the VM/guest-agent backend needs it. |

## `orca guest write_file`

Write a file into a guest — the confined `pct push` seam for an LXC, the guest-agent `file-write` for a VM. Admin-only and side-effecting — mirrors the `orca admin lxc-push` privilege boundary; the payload never rides argv.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  | Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from the unit registry's kind for this id). |
| `--path` | `PATH` | yes |  | Absolute destination path inside the guest. |
| `--contents` | `CONTENTS` | yes |  | File contents. Slice-2 CLI surface takes UTF-8 text mapped to bytes; a future slice can add a base64/`@file` form for binary/secret payloads. |
| `--mode` | `MODE` | no |  | POSIX mode as an octal string (e.g. `0640`). Omit for the guest default. |
| `--owner` | `OWNER` | no |  | Owner as `user` or `user:group`. Omit for the guest default. |
| `--scope` | `SCOPE` | no |  | PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it. |
| `--node` | `NODE` | no |  | PVE node within the scope. For an LXC, the orca member of that name runs the request; omitted, this host does. |
| `--allow-unparseable` | `flag` | no |  | Push the bytes even if they do not parse as the format `path`'s extension declares. The escape hatch for repairing an already-corrupt file with an intermediate state; every use is logged at WARN with the parse error. |

## Example

```sh
orca guest exec --id <ID>
```
