# `orca agent_hook`

Manage agent_hook

## `orca agent_hook approve`

Approve a plugin hook so it is handed to agent hosts. Must name a currently registered `(origin, hash)` pair.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--origin` | `ORIGIN` | yes |  | Registering plugin (the hook's `origin`). |
| `--hash` | `HASH` | yes |  | Hook hash as shown by `agent_hook list`. |

## `orca agent_hook list`

List every plugin-contributed hook with its hash and approval state. Unapproved hooks are never handed to an agent host.

## Example

```sh
orca agent_hook approve --origin <ORIGIN> --hash <HASH>
```
