# `orca disk-guard`

Manage disk-guard

## `orca disk-guard get`

Read disk-guard.

## `orca disk-guard upsert`

Create or replace disk-guard by its natural key; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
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

## Example

```sh
orca disk-guard get
```
