# `orca notify`

Manage notify

## `orca notify create`

`action=ingest` polls every registered external source and reconciles what they report into alerts; `action=send` fires an ephemeral event through the installed dispatcher (no persistent state). Alerts themselves are the `alerts` resource.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `ingest \| send` | no |  | Which create action to run: `ingest` or `send`. |
| `--source` | `SOURCE` | no |  | `send`: origin, e.g. `unraid@<host>` or `diagnostics:proxmox`. |
| `--severity` | `SEVERITY` | no |  | `send`: severity `info`\|`warn`\|`error`\|`critical`. Defaults to `info`. |
| `--title` | `TITLE` | no |  | `send`: notification title. |
| `--body` | `BODY` | no |  | `send`: optional body. |
| `--class` | `CLASS` | no |  | `send`: event class — `heartbeat`\|`drift`\|`rotation`\|`lifecycle`\|`alert`\| `approval`. Defaults to `alert`. |
| `--host` | `HOST` | no |  | `send`: host this event is about (not necessarily this host). |
| `--click` | `CLICK` | no |  | `send`: optional tap-through URL surfaced as the click target. |

## `orca notify overview`

What orca has raised, counted by severity, with active warnings and errors as attention.

## `orca notify update`

Run the diagnostics→alerts reconcile pass: every open diagnostics finding is raised as an alert and every alert whose finding cleared is dismissed.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

## Example

```sh
orca notify create
```
