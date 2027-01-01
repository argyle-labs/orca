# SecurityScanner

Scans a unit for security findings; open findings become alerts.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `SecurityScanner` | `security` | 1 | `alerts` |

## Ops

### `scan`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `unitId` | `string (uuid)` | yes |  |

#### Output (`ScanReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `complete` | `boolean` | no |  |
| `coverage` | `array or null` | no |  |
| `findings` | `ScannedFinding[]` | yes |  |

Errors: `anyhow::Error`
