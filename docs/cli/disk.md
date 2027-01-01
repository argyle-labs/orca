# `orca disk`

Manage disk

## `orca disk cleanup`

Plan freeing disk space on this system from rebuildable data only: Rust `target/` output under the dev roots idle for `idleDays` (skipping any whose cargo lock is held, whose checkout a build process works in, or whose checkout has uncommitted changes), CI slots beyond the cache budget oldest first, sccache trimmed oldest first to its budget, the Go build cache, npm's cache and unreferenced pnpm packages, and, only when `worktrees` is named, clean idle worktrees whose branch is merged into the remote default branch. The plan pins every item with its size and last use; `activities.patch` removes only those, re-checking each and skipping any that changed. Without pinned items the verb only plans. Never touches VM disks, user data or anything outside the configured roots, and refuses to run as root.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--class` | `rust-targets \| ci-cache \| sccache \| go-cache \| package-caches \| worktrees...` | no |  | Which classes to plan; repeatable. Empty means every class except `worktrees`, which is planned only when named. |
| `--item` | `ITEMS...` | no |  | The exact items a dry run pinned. The plan fills these in and `activities.patch` replays them; without items the verb only plans. |

## `orca disk guard`

Manage guard

### `orca disk guard config`

Manage config

#### `orca disk guard config upsert`

Replace the low-disk monitor and cleanup config at one scope: free-space thresholds, the dev roots searched for build output and worktrees, cache locations and budgets, and whether the safe cleanup classes may run on their own at critical level.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--scope` | `SCOPE` | no |  | `fleet`, `class:<name>` or `member:<id>`; the most specific scope's row applies whole. Defaults to this member. |
| `--warn-free-pct` | `WARN_FREE_PCT` | no |  | Warn when a volume has less than this percent free. Default 15. |
| `--warn-free-gb` | `WARN_FREE_GB` | no |  | Warn when a volume has less than this many GB free. Default 30. |
| `--crit-free-pct` | `CRIT_FREE_PCT` | no |  | Critical when a volume has less than this percent free. Default 5. |
| `--crit-free-gb` | `CRIT_FREE_GB` | no |  | Critical when a volume has less than this many GB free. Default 10. |
| `--dev-root` | `DEV_ROOTS...` | no |  | Directories searched for Rust `target/` dirs and git worktrees. Default `~/code`. Each must lie strictly inside the home directory. |
| `--idle-days` | `IDLE_DAYS` | no |  | A `target/` build untouched this many days is removable. Default 7. |
| `--ci-cache` | `CI_CACHE` | no |  | CI slot cache root. Default `~/Library/Caches/orca-ci` on macOS, `~/.cache/orca-ci` elsewhere. |
| `--ci-cache-root` | `CI_CACHE_ROOTS...` | no |  | Extra CI slot cache roots, absolute paths that may lie outside the home directory (e.g. a runner's dedicated cache volume). Used by the `ci-cache` class only; system directories are refused. |
| `--ci-cache-budget-gb` | `CI_CACHE_BUDGET_GB` | no |  | Size budget of the CI slot cache in GB; slots beyond it go oldest first. Default 40. |
| `--sccache-dir` | `SCCACHE_DIR` | no |  | sccache directory. Default sccache's own per-OS location. |
| `--sccache-budget-gb` | `SCCACHE_BUDGET_GB` | no |  | sccache is trimmed oldest first down to this many GB. Default 20. |
| `--auto-cleanup` | `true \| false` | no |  | Apply the safe cleanup classes on its own when a volume turns critical. Default false: the cleanup is offered and an operator approves it. |
| `--ci-cache-auto-prune` | `true \| false` | no |  | Prune the `ci-cache` class to its budget every hour, skipping locked slots, and notify what it freed. Default false. |
| `--container-log-max-mb` | `CONTAINER_LOG_MAX_MB` | no |  | A container log larger than this many MB is truncated in place. Default 200. |
| `--log-max-size-mb` | `LOG_MAX_SIZE_MB` | no |  | Engine and logrotate rotation size in MB. Default 50. |
| `--log-max-files` | `LOG_MAX_FILES` | no |  | Rotated log files kept. Default 3. |
| `--journal-max-mb` | `JOURNAL_MAX_MB` | no |  | journald SystemMaxUse and vacuum target in MB. Default 1024. |
| `--unrotated-min-mb` | `UNROTATED_MIN_MB` | no |  | A `/var/log` file no logrotate rule covers is reported above this many MB. Default 100. |
| `--app-log-max-mb` | `APP_LOG_MAX_MB` | no |  | A plugin-declared app log location larger than this many MB is reported. Default 1024. |
| `--act-cache-max-age-hours` | `ACT_CACHE_MAX_AGE_HOURS` | no |  | act_runner cache entries older than this many hours are pruned. Default 24. |
| `--fill-horizon-hours` | `FILL_HORIZON_HOURS` | no |  | Flag a volume whose growth rate fills it within this many hours. Default 24. |
| `--auto-log-repair` | `true \| false` | no |  | Apply the non-disruptive log repairs on their own (truncate, engine defaults, journald cap and vacuum, logrotate, act cache, idle runner restart). Default false: repairs are planned and an operator approves them. Engine restarts and container recreates always ask. |

## `orca disk logs`

Manage logs

### `orca disk logs repair`

Plan, then apply, repairs for runaway logs on this system: set the engine's log default (`logMaxSizeMb` x `logMaxFiles`) and restart the engine through its runtime adapter, truncate oversized container logs in place without stopping the container, recreate containers through their runtime adapter so they take the bounded options, cap and vacuum journald, add logrotate coverage for unrotated `/var/log` files, lower a verbose app's log level through its `app_logs` provider, prune act_runner cache entries by age, and restart a runner holding deleted files open only while no `GITEA-ACTIONS-TASK-*` container runs. Without pinned actions the verb only plans; `activities.patch` replays exactly the pinned actions, and host repairs are re-checked as root.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `ACTIONS...` | no |  | The exact repairs a dry run pinned. Without actions the verb audits and plans every repair the findings name; `activities.patch` replays them. |

## Example

```sh
orca disk cleanup
```
