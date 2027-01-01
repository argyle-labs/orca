# `orca dev`

Manage dev

## `orca dev get`

Read dev.

## `orca dev patch`

Set fields of dev; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--enabled` | `true \| false` | no |  | `true` brings the overlay up from `path`; `false` stops it. |
| `--path` | `PATH` | no |  | The working-checkout repo root; the git toplevel of the daemon's cwd when omitted. |
| `--purge` | `flag` | no | `false` | With `enabled: false`, also remove the dev home. |
| `--sync` | `flag` | no | `false` | `git pull --ff-only` the cloned dev repo. |

## Example

```sh
orca dev get
```
