# DiagnosticsProvider

Audits a domain for problems; open findings become alerts carrying their remediation.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `DiagnosticsProvider` | `diagnostics` | 1 | `alerts` |

## Ops

### `diagnose`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `provider` | `string or null` | no | Restrict to a single provider by registry name. `None` = all providers. |

#### Output (`Finding[]`)

Errors: `anyhow::Error`
