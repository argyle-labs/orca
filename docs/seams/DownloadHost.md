# DownloadHost

Reads and edits a download client's queue, categories and paths.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `DownloadHost` | `download` | 1 | — |

## Ops

### `add_download`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `category` | `string or null` | no |  |
| `paused` | `boolean` | no |  |
| `savePath` | `string or null` | no | Overrides the category's save path. |
| `source` | `string` | yes | A magnet, torrent or NZB URL the client fetches itself. |

#### Output (`Download`)

| Field | Type | Required | Description |
|---|---|---|---|
| `category` | `string or null` | no |  |
| `downloadId` | `string` | yes | Id the client gave the download, e.g. an info hash or queue slot. |
| `error` | `string or null` | no |  |
| `name` | `string` | yes |  |
| `remainingBytes` | `integer (uint64)` | yes |  |
| `savePath` | `string or null` | no |  |
| `sizeBytes` | `integer (uint64)` | yes |  |
| `state` | `DownloadState` | yes |  |

Errors: `anyhow::Error`

### `delete_category`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `list_categories`

#### Args

None.

#### Output (`DownloadCategory[]`)

Errors: `anyhow::Error`

### `list_queue`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `category` | `string or null` | no |  |
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `search` | `string or null` | no | Matched server-side against download names. |

#### Output (`Page_for_Download`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Download[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `paths`

#### Args

None.

#### Output (`DownloadPaths`)

| Field | Type | Required | Description |
|---|---|---|---|
| `complete` | `string` | yes |  |
| `incomplete` | `string or null` | no |  |

Errors: `anyhow::Error`

### `remove_download`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `deleteData` | `boolean` | no | Also delete the downloaded files. |
| `downloadId` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `set_category`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |
| `savePath` | `string or null` | no |  |

#### Output (`DownloadCategory`)

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |
| `savePath` | `string or null` | no |  |

Errors: `anyhow::Error`

### `set_paths`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `complete` | `string` | yes |  |
| `incomplete` | `string or null` | no |  |

#### Output (`DownloadPaths`)

| Field | Type | Required | Description |
|---|---|---|---|
| `complete` | `string` | yes |  |
| `incomplete` | `string or null` | no |  |

Errors: `anyhow::Error`
