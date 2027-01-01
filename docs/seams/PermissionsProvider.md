# PermissionsProvider

Reads and sets a path's owner, group and mode.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `PermissionsProvider` | `permissions` | 1 | — |

## Ops

### `read`

#### Args

`string`

#### Output (`PermInfo or null`)

| Field | Type | Required | Description |
|---|---|---|---|
| `gid` | `integer (uint32)` | no | Owning group id. |
| `mode` | `integer (uint32)` | no | Permission bits (the low 12: rwx triples + setuid/setgid/sticky). |
| `uid` | `integer (uint32)` | no | Owning user id. |

Errors: —

### `reference_peers`

#### Args

`string`

#### Output (`array[]`)

Errors: —
