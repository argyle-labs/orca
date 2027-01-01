# unit

## `unit.identity.detail`

Detail for a single unit.identity endpoint.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

## `unit.identity.list`

List registered unit.identity endpoints.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max endpoints to return this page (clamped to [1, 200]; default 50). |
