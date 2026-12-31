# diagnostics

## `diagnostics.diagnose`

Run every diagnostics provider and return typed findings (health + how to repair).

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `provider` | `string or null` | no | Restrict to a single provider by registry name. `None` = all providers. |

## `diagnostics.repair`

Run one repair by {provider, repair_id} (taken from a finding's repair spec).

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `confirm` | `boolean` | no | Explicit confirmation to execute a repair that is not `automatic` (the suggest-then-confirm gate). Required only for a [`DelegatedRepair`] whose spec has `automatic == false`; ignored for automatic and in-place repairs. Without it, such a repair returns a plan-only outcome describing the pending action instead of executing. |
| `provider` | `string` | yes | Provider registry name that owns the repair. |
| `repair_id` | `string` | yes | The `RepairSpec.id` to run. |
