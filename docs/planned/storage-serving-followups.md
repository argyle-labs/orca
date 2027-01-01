# Storage serving-side follow-ups

Status: **BACKLOG**. Work items under roadmap §1.5 (storage server side) and §1.2
(host update lifecycle). None is implemented.

## Items

### 1. unRAID SMB user is not reboot-durable  ·  owned by `argyle-labs/unraid`

On boot, unRAID creates the unix `orca` user after smbd starts, so samba's
passdb→unix mapping is corrupt (`username orca with uid 999 is not in unix passwd
database`) and every new tree-connect for `orca` is denied until samba restarts.

Fix: the unraid plugin's user/SMB provisioning must (a) create the unix user
before samba starts (or restart samba after the user exists), (b) restart samba
after (re)provisioning the SMB user, and (c) self-heal the "not in unix passwd
database" state, and (d) converge `orca`'s membership of the `users` group (gid 100).

### 2. Daemon cannot mount on non-unRAID hosts  ·  §1.5

On the Alpine hosts the `orca` user may not run the privileged applier (`orca admin
storage-apply` via `sudo -n`), so converge fails with `mount: you must be root` and
the daemon never mounts.

Fix: install the `sudo -n` allowance for `admin storage-apply` on non-unRAID
hosts as part of install, and make converged mounts reboot-durable.

### 3. Convergence leaves the mount down when sources probe unhealthy  ·  §1.5

When every ordered source is down, `mount_converge` leaves the mount unmounted.
Confirm it recovers on its own once a source is healthy again. Separately, an apply
can render nothing (`changed: []`) for an enabled placement with a correct host id
and an enabled share + routes; find whether that gap is independent of source health (`projects/system-storage/src/mount_converge.rs`).

### 4. unRAID `plugin install` does not restart the daemon  ·  §1.2

`plugin install <url> forced` stages the new binary but leaves the running daemon
on the old one until `/etc/rc.d/rc.orca restart`. The unRAID update path should
restart the daemon as part of the install.

### 5. Inviter-side `orca mesh offer` / `orca mesh accept` join-confirm bug  ·  mesh

The inviter-initiated pairing (`orca mesh offer <addr>` / `orca mesh accept <code>`) fails
with "no matching pending outbound offer"; the joiner-initiated `orca mesh join
<inviter-addr>` works. Fix the inviter-side offer persistence so both directions
work.

## References

- Client-side mount surface: `projects/system/src/{mount_converge,mount_exec}.rs`,
  `storage_tools.rs`.
- Roadmap §1.5 (storage server side) and §1.2 (host update lifecycle) in
  [`README.md`](README.md).
