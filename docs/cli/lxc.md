# `orca lxc`

Manage lxc

## `orca lxc dev_passthrough`

Bind a host device node into an LXC guest's `dev0` slot — mirrors the `orca admin lxc-dev-passthrough` privilege boundary. Admin-only and side-effecting; the device path is checked against a fixed allowlist root-side.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--vmid` | `VMID` | yes |  | Target Proxmox LXC vmid. |
| `--dev-path` | `DEV_PATH` | yes |  | Host device path to bind. Must be on [`DEV_PASSTHROUGH_ALLOWLIST`] exactly. |

## Example

```sh
orca lxc dev_passthrough --vmid <VMID> --dev-path <DEV_PATH>
```
