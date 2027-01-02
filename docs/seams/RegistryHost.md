# RegistryHost

Lists a container or artifact registry's repositories and tags, deletes tags and collects garbage.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `RegistryHost` | `registry` | 1 | — |

## Ops

### `delete_tag`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `registryUrl` | `string` | yes |  |
| `repository` | `string` | yes |  |
| `tag` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `gc`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Report what would be reclaimed without deleting. |
| `registryUrl` | `string` | yes |  |

#### Output (`GcReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | yes |  |
| `reclaimedBytes` | `integer (uint64)` | yes |  |
| `removedBlobs` | `integer (uint64)` | yes |  |

Errors: `anyhow::Error`

### `list_repositories`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `registryUrl` | `string` | yes | Origin of the registry, e.g. `https://registry.example`. |
| `search` | `string or null` | no | Matched server-side against repository names. |

#### Output (`Page_for_RegistryRepository`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `RegistryRepository[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `list_tags`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `registryUrl` | `string` | yes |  |
| `repository` | `string` | yes |  |

#### Output (`Page_for_RegistryTag`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `RegistryTag[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`
