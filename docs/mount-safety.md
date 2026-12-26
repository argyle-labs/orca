# Mount safety

How orca mounts and unmounts network storage on a host without running
untrusted commands as root and without piling up stuck processes.

## Who builds the command

The daemon sends the root helper (`orca admin storage-apply`) a `MountReq`
that holds only data: source, target, fstype, an option string, and an
optional sealed secret file. The request has no command line in it. Any
unknown field, including a `plan`, makes the request fail to parse.

The root helper builds the command itself. It calls
`storage::install_reference_drivers()` when it starts and resolves
`MountPlan::resolve(&req.spec(), platform, &drivers)` against that compiled
set: `CifsDriver` (cifs, smb3, smbfs, smb), `NfsDriver` (nfs, nfs4), and
`RcloneS3Driver` (s3). Plugin-supplied drivers never run in the root helper
because the helper never loads plugins. The daemon installs the same set when
it starts. Core calls the registry and does not branch on protocol names.

Each driver controls everything it produces: the program, the argv, the
names of the mount and unmount helpers it may kill, and how it reads an
unmount error that means "not mounted". To unmount, the helper looks up the
fstype of the target's mount table entry and asks that driver. If no driver
claims the fstype, it falls back to the kernel `umount`.

## Options

Every driver checks options against its own allowlist. An option that is not
on the list is refused. So is a value that contains `,` or `=`, or a value
that fails the key's check (number, octal mode, duration, token, or a fixed
set of choices).

- Kernel drivers (cifs, nfs) always add `nosuid,nodev`. They drop any
  `credentials=`, `password=`, or `username=` the caller sends. Only the
  driver adds `credentials=<path>`, and only for a path that
  `is_valid_secret_file_path` accepts.
- `rclone` gets only listed flags (`read-only`, `vfs-cache-mode`, `uid`,
  `gid`, `umask`, cache timings, and so on). `config`, `rc*`, `daemon`, and
  `log-file` are refused. The sealed `--config <path>` always comes last,
  just before the source and target.

## Programs and environment

Every program has an absolute path: `/usr/bin/mount`, `/usr/bin/umount`,
`/usr/bin/rclone` on Linux; `/sbin/mount_smbfs`, `/sbin/mount_nfs`,
`/sbin/umount`, `/usr/sbin/diskutil`, `/usr/local/bin/rclone` on macOS.
Before it spawns a program, the helper checks that the binary belongs to
root and is not group- or world-writable. Helpers run with a cleared
environment and `PATH=/usr/sbin:/usr/bin:/sbin:/bin`.

## Targets

A target must be an absolute, canonical path: no `..`, no `.`, no repeated
or trailing `/`. It must sit strictly below a mount root (`/mnt`, `/media`,
or `/Volumes`). The helper checks each path component below the root with
`lstat` and refuses a symlink. It checks the target itself only when nothing
is mounted there, because a stat on a hung mount blocks. These checks run
after the attempt guard, so a wedged target is never inspected.

## Attempt tracking

Each spawned helper is recorded in `/run/orca/mount-attempts.json`
(`/var/run/orca` on macOS) with its process group, start time, the boot id,
and the helper names it may be killed under. The boot id comes from
`/proc/sys/kernel/random/boot_id` on Linux and from the `kern.bootsessionuuid`
sysctl on macOS. If the boot id is empty or unreadable, mount convergence
pauses. If the helper cannot read a new child's start time, it kills the
child and fails the attempt.

An entry whose boot id or start time does not match its live process is "not
ours". Orca never kills it, but it still counts as in flight until its
deadline, and as wedged after it, until its process group is empty.

A failed ledger write kills the child and waits for it, so it leaves no
untracked process and no zombie.

## FUSE daemons

`rclone` runs as a supervised daemon. When a mount request finds a daemon
already recorded for the target, the helper:

- leaves the daemon alone and reports success if the target is in the mount
  table and passes `probe_health`;
- restarts the daemon otherwise, with a per-target backoff of 30 s that
  doubles on each restart, up to 15 min, and resets after an hour without a
  restart.

A daemon with a process in uninterruptible sleep (`D`) counts as wedged and
toward the stuck-attempt ceiling. After a successful unmount, the helper
sends `SIGTERM` to the daemon's process group, waits the kill grace, then
sends `SIGKILL`. It does this only for groups it owns.

## Health probes

`probe_health` stats a mountpoint on a helper thread and stops waiting after
its timeout. Each target has at most one probe outstanding at a time. A
second probe of a target whose earlier probe has not returned reports
`Stale` at once and starts no new thread. That caps the threads a hung
server can strand at one per target.

## Mount table

On Linux, core reads `/proc/self/mountinfo` and merges each row's mount and
superblock options. Other platforms get the table from a plugin through the
`mount_table` seam. On macOS that plugin is walrus.

- Trait: `storage::mount_table::MountTableProvider`
  (`plugin_toolkit::storage::MountTableProvider`), with
  `fn name(&self) -> &str` and
  `fn mount_table(&self) -> Result<Vec<MountEntry>, String>`.
- Entry: `storage::MountEntry { source, mountpoint, fstype, options }`.
- Registration: `Plugin::mount_table(provider)` in `plugin-toolkit`. It
  advertises a `mount_table` backend whose one op is `mount_table`.

Until a provider answers, `storage::mount_table()` returns an `Unsupported`
error. Mount convergence then pauses on that host and raises
`storage.mount.table_unreadable`, whose remedy is to install or update the
host plugin. The root helper never loads plugins, so on such a host it
refuses to mount rather than guess what is mounted.
