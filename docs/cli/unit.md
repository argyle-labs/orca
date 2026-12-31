# `orca unit`

Manage unit

## `orca unit identity`

Manage identity

### `orca unit identity detail`

Detail for a single unit.identity endpoint.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--name` | `NAME` | yes |  |  |

### `orca unit identity list`

List registered unit.identity endpoints.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max endpoints to return this page (clamped to [1, 200]; default 50) |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## Example

```sh
orca unit identity detail --name <NAME>
```
