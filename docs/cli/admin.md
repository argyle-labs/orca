# `orca admin`

Local-only administration: user recovery and the root-only privileged appliers the daemon calls via `sudo -n`. Never exposed over REST/MCP.

## `orca admin cron-apply`

Privileged crontab access: reads a JSON `CronOp` (`read`, or a hash-checked `write` of one user's crontab) from stdin, capped in size, and runs `crontab -u <user> -l` / `crontab -u <user> -` as root. Only users listed in the root-owned `/etc/orca/cron-users` are served; uid 0 never is. Invoked by the daemon via `sudo -n` for `system.cron.*`. Never exposed over REST/MCP/peer.

## `orca admin lxc-dev-passthrough`

Privileged device passthrough for Proxmox LXC: reads a JSON `LxcDevPassthroughOp` (`{vmid, dev_path}`) from stdin and runs `pct set <vmid> -dev0 <dev_path>` as root, with `dev_path` checked against a fixed allowlist. Invoked by the daemon via `sudo -n` — the privileged surface for binding a host device into an LXC. Never exposed over REST/MCP/peer.

## `orca admin lxc-exec`

Privileged in-container exec for Proxmox LXC: reads a JSON `LxcExecOp` (`{vmid, argv}`) from stdin and runs `pct exec <vmid> -- <argv>` as root, with `argv[0]` checked against a fixed allowlist. Invoked by the daemon via `sudo -n` — the privileged surface for LXC deployment updates. Never exposed over REST/MCP/peer.

## `orca admin lxc-push`

Privileged file push for Proxmox LXC: reads a JSON `LxcPushOp` (`{vmid, path, contents, mode?, owner?}`) from stdin and runs `pct push <vmid> <host-tmp> <path>` as root, staging the bytes in a root-chosen O_EXCL temp file (never a caller-supplied host path). Invoked by the daemon via `sudo -n` — the privileged surface for `guest write_file`. Never exposed over REST/MCP/peer.

## `orca admin mesh-firewall-apply`

Apply the mesh firewall as root: reads a JSON `MeshFirewallIntent` (mesh and raft ports, listen addresses, admitted peers) from stdin, capped in size, and replaces the `inet orca_mesh` nftables table so only admitted peers reach those ports. Invoked by the daemon via `sudo -n`; never exposed over REST/MCP/peer.

## `orca admin plugin-apply`

Generic privileged seam for plugins: reads `{plugin, op, payload}` JSON from stdin, resolves `plugin` only in the installed-plugin dir, checks its binary (owned by the invoking user) against the sha256 in the root-owned trust store written by `admin plugin-trust`, and runs it as root as `<plugin> --privileged-op` with `{op, payload}` on stdin, a clean env, its own process group and a timeout. Relays the plugin's JSON reply and exit status. Invoked via `sudo -n`; never exposed over REST/MCP/peer.

## `orca admin plugin-trust`

Record the invoking user's installed `<name>` plugin binary as trusted for `plugin-apply`, in the root-owned store under `/etc/orca/plugin-trust`, once its `<name>.minisig` release signature verifies against a trusted key and names this plugin and binary hash. Must run as root. Re-run after every plugin update.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<NAME>` | `NAME` | yes |  | Installed plugin name (the file under `~/.orca/plugins`) |
| `--unsigned` | `flag` | no | `false` | Development only: record the binary without a signature check |

## `orca admin plugin-trust-signed`

`plugin-trust` with the signature required and the plugin name read from stdin, so its sudoers grant names no argument wildcard. Invoked by the daemon via `sudo -n` after a catalog install saves a signature.

## `orca admin storage-apply`

Privileged autofs applier: reads a JSON `PrivilegedOp` from stdin and executes it as root (write validated config files + restart autofs, or force-unmount wedged mounts). Invoked by the daemon via `sudo -n` — the one privileged surface for storage. Never exposed over REST/MCP/peer.

## `orca admin unit-migrate`

Move orca's `orca.service` system unit onto `orca-daemon.service` as root. Takes no input; invoked by the daemon via `sudo -n` at startup. Never exposed over REST/MCP/peer.

## Example

```sh
orca admin cron-apply
```
