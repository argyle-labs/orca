# `orca schedule`

Manage schedule

## `orca schedule create`

Invoke a scheduled job immediately, out-of-band from the loop. Useful for testing schedule wiring without waiting for the next firing. `action=run` (the default and only action) runs the row's job now.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `run` | no | `run` | Which create action to run. Defaults to `run`. |
| `<NAME>` | `NAME` | yes |  | Schedule row name (the `name` in config_rows). Invokes the row's `job` immediately, out-of-band from the scheduler loop. |

## `orca schedule detail`

Show per-job last-run status from the scheduler_runs history. `view=status` (the default and only view) reports the run history.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--view` | `status` | no | `status` | Which facet to report. Defaults to `status`. |
| `<JOB>` | `JOB` | no |  | If provided, return only this job's status. |

## `orca schedule list`

List schedule rows with their next firing time.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--host` | `HOST` | no |  | Filter by host_owner. |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca schedule owner`

Manage owner

### `orca schedule owner list`

List this host's schedules that the scheduler refuses to run for want of a valid local owner. Re-save each one to take ownership; nothing is assigned.

## Example

```sh
orca schedule create <NAME>
```
