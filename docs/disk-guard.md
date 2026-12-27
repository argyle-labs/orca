# Disk guard

Every member samples the free space of each local data volume every 10
minutes (`system.maintenance.disk`, first sample 5 seconds after start). On
macOS that is `/System/Volumes/Data` and volumes under `/Volumes/`; elsewhere
every non-removable mount. Requests answer from the last sample and do no disk
I/O.

## Thresholds

A volume is `warn` when it has less than 15% **or** 30 GB free, and `critical`
below 5% or 10 GB. The worse of the two tests wins.

## The `disk.low` problem

A volume below the warn floor raises a `disk.low` remedy on `system.health`,
titled `Disk low on <host>: <N> GB free`. Its cause names the volume, its free
space and the thresholds. Its actions, best first:

1. `disk.cleanup` (automatic, through a dry run and `plan.apply`);
2. `system.disk_usage` on the volume;
3. manual steps.

The remedy clears on the first sample above the warn floor.

On each level change the monitor raises or updates the actionable notification
`disk.low:<mount>` (`fix.action = disk.cleanup`), and pushes one event to the
notification backends when the level rises or recovers. A drop from critical
to warn updates the row without a push. Recovery dismisses the row.

The fullest volume, with `availGb`, travels to every member in
`system.detail`'s `disk`. `home.view` "Needs you", `quick.view` "Needs
attention" and the storage overview each show low-disk members with a "Free up
space…" plan offer for that member.

## `disk.cleanup`

`orca disk cleanup --dry-run` lists every removal and what it frees.
`plan.apply` with the returned `planId` runs exactly that plan. Each class can
be picked with `--class` (repeatable); no `--class` means all of them.

| Class | What goes |
| --- | --- |
| `rust-targets` | Build output (`target/<profile>`) under the dev roots untouched for `idleDays`. A `target/` needs `CACHEDIR.TAG` or `.rustc_info.json`. Skipped while its cargo lock is held, while a cargo, rustc, clippy-driver or rust-analyzer process names the checkout, and while the checkout has uncommitted changes. |
| `ci-cache` | CI slots under `<ciCache>/target/<scope>/<target>/s<k>` beyond `ciCacheBudgetGb`, least recently used first; a slot whose `.lock` is held stays. The slot base needs an `.orca-quota-ok` marker; `mint-cargo-slot` writes it. |
| `sccache` | sccache shards, oldest first, down to `sccacheBudgetGb`. |
| `go-cache` | `go clean -cache`. |
| `package-caches` | `npm cache clean --force` and `pnpm store prune`. The pnpm line shows the store's whole size; prune removes only unreferenced packages. |
| `worktrees` | `git worktree remove` on worktrees under the dev roots that are clean, not locked, and whose branch is an ancestor of `origin/HEAD` (or `main`/`master`). |

The path classes run through `storage.quota`'s eviction engine (locks,
tombstones, roots inside declared bases). Nothing outside the dev roots and the
configured cache directories is touched; every path must lie strictly inside
the home directory, and anything under `.lima`, `.colima`, `.docker`,
`.orbstack` or `.vagrant.d` is never considered. The verb refuses to run as
root.

### Automatic cleanup

With `autoCleanup: true`, a volume turning critical runs every class except
`worktrees` without asking. It is off by default.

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
