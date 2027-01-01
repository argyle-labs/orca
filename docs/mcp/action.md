# action

## `action.plan`

Plans a fix a view offered to the caller: runs that fix's verb as a dry run and answers the plan activities.patch runs. Only the person it was offered to can plan it, and the verb's own role and ownership checks apply.

REST: `POST /api/v1/action.plan` (`actionPlan`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `offerId` | `string (uuid)` | yes | The fix a view offered you, from its `opens.offer`. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `confirmIntent` | `ActionIntent` | yes | One of: `primary`, `secondary`, `destructive`. |
| `confirmation` | `PlanConfirmation` | yes |  |
| `expiresAt` | `integer (int64)` | yes |  |
| `groups` | `PlanGroup[]` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `refusals` | `RefusalView[]` | yes |  |
| `risk` | `Status` | yes |  |
| `summary` | `Segment[]` | yes |  |
| `title` | `Segment[]` | yes |  |
