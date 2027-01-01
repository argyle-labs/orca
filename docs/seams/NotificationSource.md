# NotificationSource

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `NotificationSource` | `notification_source` | 1 | — |

## Ops

### `dismiss_at_source`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `sourceRef` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `poll`

#### Args

None.

#### Output (`Ingested[]`)

Errors: `anyhow::Error`
