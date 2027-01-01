# `orca db`

Schema migrations generated from the declared tables

## `orca db migrate`

Diff the declared tables against schema.lock, write the up and down migration, and update the lock. Run from the repo root.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--name` | `NAME` | no |  | The migration's snake_case name |
| `--check` | `flag` | no | `false` | Write nothing; fail when the declarations and schema.lock disagree |

## Example

```sh
orca db migrate
```
