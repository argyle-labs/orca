# DiagnosticsProvider

Audits a domain for problems and runs the repairs it offers; open findings become alerts.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `DiagnosticsProvider` | `diagnostics` | 1 | `alerts` |

## Ops

### `diagnose`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `provider` | `string or null` | no | Restrict to a single provider by registry name. `None` = all providers. |

#### Output (`DiagnosticFinding[]`)

Errors: `anyhow::Error`

### `repair`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `confirm` | `boolean` | no | Explicit confirmation to execute a repair that is not `automatic` (the suggest-then-confirm gate). Required only for a [`DelegatedRepair`] whose spec has `automatic == false`; ignored for automatic and in-place repairs. Without it, such a repair returns a plan-only outcome describing the pending action instead of executing. |
| `provider` | `string` | yes | Provider registry name that owns the repair. |
| `repair_id` | `string` | yes | The `RepairSpec.id` to run. |

#### Output (`RepairOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes | The `RepairSpec.id` that was run. |
| `message` | `string` | yes | Human-readable result (what was done, or why it couldn't be). |
| `ok` | `boolean` | yes | Whether the repair applied successfully. |
| `provider` | `string` | yes | Provider that ran it. |

Errors: `anyhow::Error`
