# Guest exec on Proxmox LXCs

`guest.exec` and `guest.write_file` reach inside an LXC through the core-owned
`proxmox-lxc` provider. The non-root daemon calls `sudo -n orca admin lxc-exec`
(or `lxc-push`), and that helper runs `pct exec` / `pct push` as root on the
Proxmox node.

## Routing

The caller addresses the guest by its vmid. Core finds the owning Proxmox node
from the topology claims (`kind = lxc`, `runs_on`); pass `scope` (the PVE
endpoint) when two clusters use the same vmid. Core then forwards the call over
`mesh/exec` to the orca member on that node, addressed by its machine id. A
relayed call never forwards again. On the receiving node the root helper
refuses any vmid without a `/etc/pve/lxc/<vmid>.conf` on that node.

The forwarded call carries the caller's identity: the receiving member checks
the role (`admin` for both tools) against that caller's token, exactly as for a
direct call.

A forwarded call waits for the command's own limit plus a grace period, and the
mesh dialer does not retry it on another address once the request is sent.

## Modes

| mode | what runs | limit |
| --- | --- | --- |
| `run` (default) | `argv`, checked against the allowlist, waited on | 300s; `apk` and `/usr/bin/update` 30m |
| `update` | orca's own recipe for `updater` (`apt`, `apk`, `community`), detached in the host unit `orca-lxc-exec-<vmid>.service` | 2h (`RuntimeMaxSec`); the call itself returns at once |
| `status` | `systemctl show` of that unit: `ActiveState`, `SubState`, `Result`, `ExecMainStatus`, `InvocationID` | 30s |
| `log` | the journal of the unit's latest run (last 200 lines) | 30s |
| `repair_vzdump` | clears a stale vzdump lock: only when the CT config's `lock` is `snapshot-delete`, a snapshot named `vzdump*` has `snapstate: delete`, and `/var/log/pve/tasks/active` shows no vzdump for the CT. It runs `pct delsnapshot <vmid> <name> --force 1` for those snapshots, then `pct unlock` if the lock remains. Any other lock (`backup`, `migrate`, ...) or snapshot is refused untouched | 30s per step |
| `checksum` | `sha256sum` of one vzdump archive of this CT (`argv` = its path under `/var/lib/vz/dump/` or `/mnt/pve/<storage>/dump/`, no symlinks), on the host | 30m |

`update` takes no command text. While a run is active, the CT's unit refuses
another start. The recipes are:

- `apt`: `DEBIAN_FRONTEND=noninteractive`, `apt-get update`, `apt-get -y dist-upgrade`
  keeping changed config files (`--force-confdef --force-confold`), `apt-get -y autoremove`
- `apk`: `apk update -q && apk upgrade`
- `community`: `/usr/bin/update`

A `run` also waits at most its limit plus 10s on the daemon side, so the helper's own timeout reports first. When a `run` hits its limit, the result carries `timedOut` and the output
captured so far.

## Exec allowlist

`argv[0]` is a bare name or an exact path under `/usr/bin`, `/bin`, `/usr/sbin`
or `/sbin`:

- `apt-get`, `apt`: package subcommands only, no `-o`/`-c`/`--option`/`--config-file`, no `.deb` paths
- `dpkg` (read-only queries), `dpkg-query`
- `systemctl`: lifecycle and read verbs, no `-H`/`-M`/`--host`/`--machine`/`--root`/`--image`
- `apk`: exactly one of `update` / `upgrade`, plus `-q`, `--quiet`, `--no-cache`
- `/usr/bin/update`: exact path, no arguments
- `needrestart -b -r l`: exactly that (batch, list only, restarts nothing)
- `true`, `df`, `ls`, `stat`, `cat`, `head`, `tail` (no sensitive paths)

## Write paths

`guest.write_file` writes under `/etc/`, `/opt/`, `/srv/`, `/var/lib/`, plus
`/.pxarexclude` and `/run/orca-update-backup.json`. It refuses package-manager,
auth, cron, init and shell-profile config: `/etc/passwd`, `/etc/group`,
`/etc/pam.d/`, `/etc/security/`, `/etc/ld.so.*`, `/etc/profile*`,
`/etc/bash.bashrc`, `/etc/environment`, `/etc/cron*`, `/etc/apt/`, `/etc/apk/`,
`/etc/yum.repos.d/`, `/etc/zypp/`, `/etc/dpkg/`, `/etc/sudoers*`, `/etc/ssh/`,
`/etc/init.d/`, `/etc/rc*`, `/etc/update-motd.d/`. systemd unit files and drop-ins (anything under a `systemd` directory or named
`*.service`, `*.timer`, `*.socket`, `*.path`, ...) are refused unless they match
a known file byte for byte (today only the Debian console autologin drop-in),
because `systemctl start` is on the exec allowlist and a pushed unit would run
anything as root. Before it writes, it checks
every component of the destination path inside the CT and refuses if any one
is a symlink.
