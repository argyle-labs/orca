# `orca agent`

Manage agent

## `orca agent detail`

Return the full system prompt for a named orca agent.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<NAME>` | `NAME` | yes |  |  |

## `orca agent list`

List all available orca agents with their names and descriptions.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## Example

```sh
orca agent detail <NAME>
```
