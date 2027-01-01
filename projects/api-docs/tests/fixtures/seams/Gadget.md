# Gadget

Turns gadgets on and off.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `Gadget` | `gadget` | 2 | `devices` |

## Ops

### `power`

Switch one gadget.

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |
| `on` | `boolean` | yes |  |

#### Output (`boolean`)

Errors: `anyhow::Error`

### `reset`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`
