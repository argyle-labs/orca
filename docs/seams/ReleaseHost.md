# ReleaseHost

Reads a repository's releases, lists those awaiting promotion, and promotes one from draft to prerelease to stable.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ReleaseHost` | `release_host` | 1 | — |

## Ops

### `list_pending`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `repoUrl` | `string` | yes | Web URL of the repository. |

#### Output (`Page_for_ReleaseState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ReleaseState[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `promote`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `approvalId` | `string or null` | no | Id of the approved approval request that authorises publishing. Required to reach `stable`. |
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |
| `to` | `ReleaseStage` | yes | One of: `draft`, `prerelease`, `stable`. |

#### Output (`ReleaseState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `assets` | `integer (uint32)` | yes | Number of assets attached to the release. |
| `draft` | `boolean` | yes |  |
| `prerelease` | `boolean` | yes |  |
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |

Errors: `anyhow::Error`

### `release`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |

#### Output (`ReleaseState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `assets` | `integer (uint32)` | yes | Number of assets attached to the release. |
| `draft` | `boolean` | yes |  |
| `prerelease` | `boolean` | yes |  |
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |

Errors: `anyhow::Error`
