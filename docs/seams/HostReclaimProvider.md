# HostReclaimProvider

Inventories the disk a provider can reclaim on this host and frees it down to a budget.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `HostReclaimProvider` | `host_reclaim` | 1 | — |

## Ops

### `inventory`

#### Args

None.

#### Output (`HostInventory`)

| Field | Type | Required | Description |
|---|---|---|---|
| `provider` | `string` | yes |  |
| `resources` | `ReclaimResource[]` | yes |  |
| `warnings` | `string[]` | no | Partial failures that did not stop the inventory. |

Errors: `anyhow::Error`

### `prune_build_cache`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `keepBytes` | `integer (uint64)` | yes |  |

#### Output (`BuildCachePruneResult`)

| Field | Type | Required | Description |
|---|---|---|---|
| `afterBytes` | `integer (uint64)` | yes |  |
| `beforeBytes` | `integer (uint64)` | yes |  |
| `bytesFreed` | `integer (uint64)` | yes |  |
| `heldBytes` | `integer (uint64)` | yes | Cache bytes a prune cannot free because images or running builds still hold them. |
| `message` | `string or null` | no |  |

Errors: `anyhow::Error`

### `remove`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `resources` | `ResourceRef[]` | yes |  |

#### Output (`RemovalResult[]`)

Errors: `anyhow::Error`

### `usage`

#### Args

None.

#### Output (`HostUsage`)

| Field | Type | Required | Description |
|---|---|---|---|
| `engine` | `EngineUsage[]` | yes |  |
| `filesystems` | `HostFilesystem[]` | yes |  |
| `provider` | `string` | yes |  |

Errors: `anyhow::Error`
