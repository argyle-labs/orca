# `orca release`

Manage release

## `orca release promote`

Promote one plain version from beta to stable by clearing the prerelease flag on its orca release and on the same version of each named plugin, through the registered release host. Nothing rebuilds: stable gets the assets beta already has. Every release must be published with assets before anything changes. `dryRun` returns the plan without changing anything.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--plugins` | `PLUGINS...` | no |  | Plugin names whose release of the same version is promoted alongside orca. |
| `--host` | `HOST` | no |  | Release host to use. Omit when exactly one is registered. |

## Example

```sh
orca release promote
```
