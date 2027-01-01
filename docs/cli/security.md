# `orca security`

Manage security

## `orca security scan`

Run registered security scanners against one unit and record their findings on this system. Requires the daemon.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--unit-id` | `UNIT_ID` | yes |  |  |
| `--scanner` | `SCANNER` | no |  |  |

## Example

```sh
orca security scan --unit-id <UNIT_ID>
```
