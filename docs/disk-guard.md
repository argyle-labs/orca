# Disk guard

Every member samples the free space of each local data volume every 10
minutes (`system.maintenance.disk`, first sample 5 seconds after start). On
macOS that is `/System/Volumes/Data` and volumes under `/Volumes/`; elsewhere
every non-removable mount. Requests answer from the last sample and do no disk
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

A volume below the warn floor raises a `disk.low` remedy on `system.health`,
titled `Disk low on <host>: <N> GB free`. Its cause names the volume, its free
space and the thresholds. Its actions, best first:

1. `disk.cleanup` for the safe classes (every class but `worktrees`), offered
   as a plan: it runs as a dry run, and only `plan.apply` deletes;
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

## `disk.cleanup`

`disk.cleanup` never deletes without a pinned plan:

1. `orca disk cleanup --dry-run` (or the "Free up space…" offer) surveys and
   returns a plan. Each item is pinned with its class, kind, path, size and
   last use, and for a worktree its repository, branch and head SHA. Without
   pinned items the verb only plans, with or without `--dry-run`.
2. `orca plan apply --plan-id <id>` replays exactly the pinned items. Each one
   is checked again first: it still exists and is still a directory; a build
   output is still eligible, unlocked and not used since the plan; a cache is
   still the configured cache directory; a worktree still passes every
   worktree test with the same head. An item that changed is skipped and
   reported, never replaced by a new pick. Calling the verb directly with
   `--item` runs the same checks.

`--class` picks classes (repeatable). No `--class` means every class except
`worktrees`, which is planned only when named.

| Class | What goes |
| --- | --- |
| `rust-targets` | Build output (`target/<profile>`) under the dev roots untouched for `idleDays`. A `target/` needs `CACHEDIR.TAG` or `.rustc_info.json`, and a symlinked `target/` is never followed. Skipped while its cargo lock is held, while a cargo, rustc, clippy-driver, rust-analyzer, cargo-nextest, xcodebuild or gradle process has its working directory or a path argument inside the checkout (matched on path components), and while the checkout (`git rev-parse --show-toplevel`, so nested crates count) has uncommitted changes. |
| `ci-cache` | CI slots under `<ciCache>/target/<scope>/<target>/s<k>` beyond `ciCacheBudgetGb`, least recently used first; a slot whose `.lock` is held stays. The slot base needs an `.orca-quota-ok` marker; `mint-cargo-slot` writes it. |
| `sccache` | sccache shards, oldest first, down to `sccacheBudgetGb`. |
| `go-cache` | `go clean -cache`. |
| `package-caches` | `npm cache clean --force` and `pnpm store prune`. The pnpm line shows the store's whole size; prune removes only unreferenced packages. |
| `worktrees` | `git worktree remove` on a worktree under the dev roots that is not locked, whose branch tip differs from the remote default branch (`origin/HEAD`, else `origin/main`/`origin/master`) and is an ancestor of it, with no changes, no ignored files outside `target/`, `node_modules/` and `.build/`, no build process in it, and no commit or file touched within `idleDays`. |

The path classes run through `storage.quota`'s eviction engine (locks,
tombstones, roots inside declared bases), restricted to the pinned items. Nothing
outside the dev roots and the configured cache directories is touched. Every
path must resolve strictly inside the home directory, so a symlinked dev root
counts only when it lands there, and anything under `.lima`, `.colima`,
`.docker`, `.orbstack` or `.vagrant.d` is never considered. The verb refuses to
run as root.

### Automatic cleanup

With `autoCleanup: true`, while any volume is critical the monitor surveys and
executes the safe classes, at most once an hour. Each run pushes a
notification naming what it removed and how much it freed. It is off by
default.

## Configuration

`orca disk guard config upsert` writes the `disk.guard` config row for this
member (or `--scope fleet` / `class:<name>`; the most specific row applies
whole). Every field is optional:

| Field | Default |
| --- | --- |
| `warnFreePct` / `warnFreeGb` | 15 / 30 |
| `critFreePct` / `critFreeGb` | 5 / 10 |
| `devRoots` (`--dev-root`, repeatable) | `~/code` |
| `idleDays` | 7 |
| `ciCache` | `~/Library/Caches/orca-ci` (macOS), `~/.cache/orca-ci` |
| `ciCacheBudgetGb` | 40 |
| `sccacheDir` | `~/Library/Caches/Mozilla.sccache` (macOS), `~/.cache/sccache` |
| `sccacheBudgetGb` | 20 |
| `autoCleanup` | false |

Each verb is the same on the CLI, REST (`/api/v1/disk.cleanup`,
`/api/v1/disk.guard.config.upsert`) and MCP.
