# `orca db`

Manage db

## `orca db detail`

Read-only DB detail. `view=summary` shows the current schema version and pending-migration count; `view=stats` returns per-table storage cost (bytes + row count) from the SQLite `dbstat` virtual table — use it to find which table drives db file growth.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--view` | `summary \| stats` | no | `summary` | Which facet to report. Defaults to `summary`. |

## `orca db update`

Drive DB maintenance. `action`: - `migrate`: apply all pending migrations. - `up`: apply the next pending migration (one step). - `down`: revert the most recently applied migration (one step). - `sweep`: delete rows older than `days` from `table` (FTS5 mirrors cascade; run `compact` afterwards to reclaim disk). - `compact`: reclaim disk space — full `VACUUM` (default) or `incremental`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `migrate \| up \| down \| sweep \| compact` | yes |  | Which maintenance action to run. |
| `--table` | `TABLE` | no |  | `sweep`: table to sweep (currently only `session_events`). |
| `--days` | `DAYS` | no | `14` | `sweep`: delete rows older than this many days. Default 14. |
| `--compaction` | `full \| incremental` | no | `full` | `compact`: a full VACUUM, or an incremental one that reclaims a fixed batch of pages. |

## Example

```sh
orca db detail
```
