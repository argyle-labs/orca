# `orca sessions`

Manage sessions

## `orca sessions create`

Create sessions; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--username` | `USERNAME` | yes |  |  |
| `--password` | `PASSWORD` | yes |  | Write-only: it is never returned. |
| `--password-stdin` | `flag` | no |  | Read this value from stdin, keeping it out of argv; preferred. |

## `orca sessions delete`

Delete sessions; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

## Example

```sh
orca sessions create --username <USERNAME> --password <PASSWORD>
```
