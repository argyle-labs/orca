# `orca web`

Manage web

## `orca web update`

The single web-route ownership tool. Mutates only when `--path` and `--owner` are both given: it makes that provider the active owner of that exact path and persists the choice; a bad selection is refused non-fatally (the incumbent keeps serving). Omit both args and it is a pure read, reporting every registered path, its active owner, and any contenders. Mirrors how a contested `/` is resolved: the user picks a different UI plugin here.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--path` | `PATH` | no |  | Exact route path to assign an owner for (e.g. `/`). Omit to read-only probe the route table. |
| `--owner` | `OWNER` | no |  | Provider name to make the active owner of `--path`. Requires `--path`. |

## Example

```sh
orca web update
```
