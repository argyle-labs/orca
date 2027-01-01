# `orca host`

Manage host

## `orca host inventory`

Every container, image, volume, network and build cache record on this host's engines: state (including never started), age, unique and shared size, owner, what uses it, and why a provider protects it.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--provider` | `PROVIDER` | no |  | Ask only this provider. Omit to ask every provider on this host. |

## `orca host usage`

Filesystem capacity and per-kind engine totals (count, active, size, reclaimable) for this host's engines.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--provider` | `PROVIDER` | no |  | Ask only this provider. Omit to ask every provider on this host. |

## Example

```sh
orca host inventory
```
