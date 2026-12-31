# `orca identity`

Manage identity

## `orca identity privilege`

Manage privilege

### `orca identity privilege repair`

Rewrite only `/etc/sudoers.d/orca` (and its Unraid flash copy and boot block) for the service user. `dryRun` returns the current and rendered bodies and their line diff without writing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--service-user` | `SERVICE_USER` | no |  |  |

## Example

```sh
orca identity privilege repair
```
