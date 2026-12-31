# `orca namespace`

Manage namespace

## `orca namespace create`

Create a new namespace owned by the current user.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NAME>` | `NAME` | yes |  |  |
| `<DESCRIPTION>` | `DESCRIPTION` | no |  |  |

## `orca namespace delete`

Delete a namespace (owner only).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<SPEC>` | `SPEC` | yes |  | Namespace id or name. |

## `orca namespace detail`

Show details of a namespace (defaults to the active one).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<SPEC>` | `SPEC` | no |  | Namespace id or name. Omit to show the active namespace. |

## `orca namespace list`

List all namespaces the current user can access (owned + shared).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca namespace use`

Set the active namespace for the current user.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<SPEC>` | `SPEC` | yes |  | Namespace id or name. |

## Example

```sh
orca namespace create <NAME>
```
