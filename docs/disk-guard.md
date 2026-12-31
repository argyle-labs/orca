# Disk guard

Every member samples the free space of each local data volume every 10
minutes (`system.maintenance.disk`, first sample 5 seconds after start). On
macOS that is `/System/Volumes/Data` and volumes under `/Volumes/`; elsewhere
every non-removable mount that is writable. Read-only roots and image
filesystems (composefs, squashfs, erofs, iso9660) are skipped, so an
image-based host such as Bazzite is measured on its writable backing
filesystems (`/sysroot`, `/var`). Requests answer from the last sample and do no disk
I/O.

## Thresholds

A volume is `warn` when it has less than 15% **or** 30 GB free, and `critical`
below 5% or 10 GB. The worse of the two tests wins.

Free space is `statvfs` `f_bavail × f_frsize`: what a write can use now. On
APFS, `NSURLVolumeAvailableCapacityForImportantUsageKey` (what sysinfo and
Finder report) adds purgeable space the system frees only on demand. On mint
it read 287 GB while `statvfs` read 54 GB, and builds fail on the smaller
number, so orca uses `statvfs`. Guest volumes use the same thresholds from
`df -P`.

## The `disk.low` problem

A volume below the warn floor raises a `disk.low` remedy on `system.detail`,
titled `Disk low on <host>: <N> GB free`. Its cause names the volume, its free
space and the thresholds. Its actions, best first:

1. `disk.cleanup` for the safe classes (every class but `worktrees`), offered
   as a plan: it runs as a dry run, and only `activities.patch` deletes;
2. `system.disk_usage` on the volume;
3. manual steps.

The remedy clears on the first sample above the warn floor.

The last level per volume is kept in memory as well as in the database, so a
failed write never repeats a push. On each level change the monitor raises or
updates the actionable notification
`disk.low:<mount>` (`fix.action = disk.cleanup`), and pushes one event to the
notification backends when the level rises or recovers. A drop from critical
to warn updates the row without a push. Recovery dismisses the row.

The fullest volume, with `availGb`, travels to every member in
`system.detail`'s `disk`. `home.view` "Needs you", `quick.view` "Needs
attention" and the storage overview each show low-disk members with a "Free up
space…" plan offer for that member.

## Growth prediction

Each sample also tracks how fast a volume loses free space (an average over
the recent samples). A volume that would fill within `fillHorizonHours` raises
the `disk.filling` remedy and the notification `disk.filling:<mount>`, before
it reaches the warn floor. Its actions are `disk.logs.repair` and
`system.disk_usage`.

## Runaway logs

On Linux, `system.maintenance.logs` surveys runaway logs every 10 minutes, and the `disk-logs` audit raises each finding as an alert.
The survey runs as root through `orca admin storage-apply` and changes nothing.
Each finding is a `disk.logs.<kind>` remedy on `system.detail` with its cause
and the repairs that fix it, and the actionable notification
`disk.logs.<kind>:<subject>` (`fix.action = disk.logs.repair`). A new finding
pushes one event; a finding that clears dismisses its notification.

| Kind | Found when | Repairs |
| --- | --- | --- |
| `engine-log-defaults-missing` | a runtime adapter's `engine_log_policy` reports no bounded default | set the engine log policy; restart the engine, both through the adapter |
| `container-log-large` | a log file the adapter names in `container_log_files` is over `containerLogMaxMb` | truncate in place; recreate through the adapter when it is unbounded |
| `container-log-unbounded` | the adapter reports the container was created without a size bound | recreate through the adapter |
| `journal-uncapped` | journald sets no `SystemMaxUse` | cap the journal (`/etc/systemd/journald.conf.d/orca.conf`); vacuum when over `journalMaxMb` |
| `journal-large` | the journal is over its cap | vacuum |
| `log-unrotated` | a `/var/log` file over `unrotatedMinMb` that no logrotate rule covers | add it to `/etc/logrotate.d/orca-managed` (size, rotate, compress, copytruncate) |
| `app-log-large` / `app-log-verbose` | an app log location a plugin declares is over `appLogMaxMb`, or the app runs at debug or trace | lower its level through the plugin |
| `deleted-open-files` | a process holds over 1 GB of deleted files open: space `df` counts and `du` does not | restart the CI runner unit, only while no `GITEA-ACTIONS-TASK-*` container runs |
| `act-cache-stale` | act_runner cache files older than `actCacheMaxAgeHours` (the index `*.db` stays) | prune by age |

### `disk.logs.repair`

A dry run audits and returns a plan that pins every repair. Completing the
plan with `activities.patch` replays exactly those, in order:
engine defaults and the journal cap, the engine restart, then truncation,
vacuum, logrotate, cache pruning and app levels, then container recreates,
and the idle runner restart last. Root re-checks each one: a truncate must
name a `.log` file whose path contains the container id the adapter reported, logrotate paths
must be plain files under `/var/log`, a cache must be an act_runner cache, a
runner restart is skipped while a job runs. Truncation sets the log's length
to zero while the container keeps writing.

Core never reads or writes engine config. The engine log default, the list of
container log files and recreate are container runtime seam ops
(`engine_log_policy`, `set_engine_log_policy`, `container_log_files`,
`recreate`; capabilities `engine_log_policy` and `container_recreate`). The
docker plugin implements them for Docker and Podman; an adapter without them
is skipped.

With `autoLogRepair: true`, the monitor applies the non-disruptive repairs on
its own and pushes what it did. Engine restarts and container recreates always
wait for approval.

### The `app_logs` seam

A plugin declares its app's log locations, current level and quiet level by
registering an `app_logs` provider (`Plugin::app_logs`). Core sizes the
locations and, when the app runs verbose, plans `set_level` back through the
provider.

## The orca daemon on a full disk

The systemd units set `Restart=always`, `RestartSec=5` and
`StartLimitIntervalSec=0`, so systemd never stops retrying: a daemon that
exits on a full disk starts again once space is free.

## `disk.cleanup`

`disk.cleanup` never deletes without a pinned plan:

1. A dry run (or the "Free up space…" offer) surveys and returns a plan. Each item is pinned with its class, kind, path, size and
   last use, and for a worktree its repository, branch and head SHA. Without
   pinned items the verb only plans.
2. Completing the plan with `activities.patch` replays exactly the pinned items. Each one
   is checked again first: it still exists and is still a directory; a build
   output is still eligible, unlocked and not used since the plan; a cache is
   still the configured cache directory; a worktree still passes every
   worktree test with the same head. An item that changed is skipped and
   reported, never replaced by a new pick.

No class named means every class except `worktrees`, which is planned only
when named.

| Class | What goes |
| --- | --- |
| `rust-targets` | Build output (`target/<profile>`) under the dev roots untouched for `idleDays`. A `target/` needs `CACHEDIR.TAG` or `.rustc_info.json`, and a symlinked `target/` is never followed. Skipped while its cargo lock is held, while a cargo, rustc, clippy-driver, rust-analyzer, cargo-nextest, xcodebuild or gradle process has its working directory or a path argument inside the checkout (matched on path components), and while the checkout (`git rev-parse --show-toplevel`, so nested crates count) has uncommitted changes. |
| `ci-cache` | CI slots under `<root>/target/<scope>/<target>/s<k>` beyond `ciCacheBudgetGb`, least recently used first across every root; a slot whose `.lock` is held stays. The roots are `ciCache` plus each `ciCacheRoots` entry. The slot base needs an `.orca-quota-ok` marker; `mint-cargo-slot` and `cargo-target-cache` write it. |
| `sccache` | sccache shards, oldest first, down to `sccacheBudgetGb`. |
| `go-cache` | `go clean -cache`. |
| `package-caches` | `npm cache clean --force` and `pnpm store prune`. The pnpm line shows the store's whole size; prune removes only unreferenced packages. |
| `worktrees` | `git worktree remove` on a worktree under the dev roots that is not locked, whose branch tip differs from the remote default branch (`origin/HEAD`, else `origin/main`/`origin/master`) and is an ancestor of it, with no changes, no ignored files outside `target/`, `node_modules/` and `.build/`, no build process in it, and no commit or file touched within `idleDays`. |

The path classes run through `storage.quota`'s eviction engine (locks,
tombstones, roots inside declared bases), restricted to the pinned items. Nothing
outside the dev roots and the configured cache directories is touched. Every
path must resolve strictly inside the home directory, so a symlinked dev root
counts only when it lands there. The one exception is `ciCacheRoots`: named
absolute roots the `ci-cache` class alone may prune outside the home directory,
such as a runner's dedicated cache volume. Each is refused when it is, contains
or lies under a system directory (`/`, `/etc`, `/usr`, `/var`, `/boot`, ...).
Jobs create those slots setgid and group-writable for orca's group
(`cargo-target-cache` `cache-gid`), so orca prunes them as its own user. Anything under `.lima`, `.colima`,
`.docker`, `.orbstack` or `.vagrant.d` is never considered. The verb refuses to
run as root.

### Automatic cleanup

With `autoCleanup: true`, while any volume is critical the monitor surveys and
executes the safe classes, at most once an hour. Each run pushes a
notification naming what it removed and how much it freed. It is off by
default.

With `ciCacheAutoPrune: true`, `system.maintenance.ci_cache_prune` prunes the
`ci-cache` class alone to `ciCacheBudgetGb` every hour (first run 2 minutes
after start), whatever the free space. Locked slots stay, nothing outside the
CI slot roots is touched, and a run that removed anything pushes a notification
naming the slots and the space freed. It is independent of `autoCleanup` and
off by default.

## Configuration

The `disk.guard` config row is scoped to a member, `fleet` or `class:<name>`;
the most specific row applies whole. Every field is optional:

| Field | Default |
| --- | --- |
| `warnFreePct` / `warnFreeGb` | 15 / 30 |
| `critFreePct` / `critFreeGb` | 5 / 10 |
| `devRoots` | `~/code` |
| `idleDays` | 7 |
| `ciCache` | `~/Library/Caches/orca-ci` (macOS), `~/.cache/orca-ci` |
| `ciCacheRoots` | none |
| `ciCacheBudgetGb` | 40 |
| `ciCacheAutoPrune` | false |
| `sccacheDir` | `~/Library/Caches/Mozilla.sccache` (macOS), `~/.cache/sccache` |
| `sccacheBudgetGb` | 20 |
| `autoCleanup` | false |
| `containerLogMaxMb` | 200 |
| `logMaxSizeMb` / `logMaxFiles` | 50 / 3 |
| `journalMaxMb` | 1024 |
| `unrotatedMinMb` | 100 |
| `appLogMaxMb` | 1024 |
| `actCacheMaxAgeHours` | 24 |
| `fillHorizonHours` | 24 |
| `autoLogRepair` | false |

## API

The v1 API has no disk guard operations yet. Each is a gap:

| Operation | Gap |
| --- | --- |
| cleanup | [disk.cleanup](dev/api-cutover-gaps/storage.md#diskcleanup) |
| log repair | [disk.logs.repair](dev/api-cutover-gaps/storage.md#disklogsrepair) |
| config | [disk.guard.config.upsert](dev/api-cutover-gaps/storage.md#diskguardconfigupsert) |
| disk usage | [system.disk_usage](dev/api-cutover-gaps/storage.md#systemdisk_usage) |
