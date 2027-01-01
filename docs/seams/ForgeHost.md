# ForgeHost

Reads and edits a forge's repositories, settings, change requests, issues, releases, CI runs, job logs and runners.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ForgeHost` | `forge` | 1 | — |

## Ops

### `job_log`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `jobId` | `integer (int64)` | yes | Id the forge gave the job. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `repoUrl` | `string` | yes | Web URL of the repository. |

#### Output (`Page_for_JobLogLine`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `JobLogLine[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `list_changes`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `state` | `StateFilter` | no | One of: `open`, `closed`, `all`. |

#### Output (`Page_for_ChangeSummary`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ChangeSummary[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `list_issues`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `search` | `string or null` | no | Matched server-side against issue titles and bodies. |
| `state` | `StateFilter` | no | One of: `open`, `closed`, `all`. |

#### Output (`Page_for_ForgeIssue`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ForgeIssue[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `list_releases`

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

### `list_repos`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `owner` | `string or null` | no | Only repositories this user or organization owns. |
| `search` | `string or null` | no | Matched server-side against repository names. |

#### Output (`Page_for_ForgeRepo`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ForgeRepo[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `list_runners`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |

#### Output (`Page_for_ForgeRunner`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `ForgeRunner[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `list_runs`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `branch` | `string or null` | no | Only runs for this branch. |
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail. |
| `limit` | `integer or null` | no | Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset. |
| `repoUrl` | `string` | yes | Web URL of the repository. |

#### Output (`Page_for_CiRun`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `CiRun[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

Errors: `anyhow::Error`

### `open_issue`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `body` | `string` | no |  |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `title` | `string` | yes |  |

#### Output (`ForgeIssue`)

| Field | Type | Required | Description |
|---|---|---|---|
| `labels` | `string[]` | no |  |
| `number` | `integer (uint64)` | yes |  |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `state` | `IssueState` | yes | One of: `open`, `closed`. |
| `title` | `string` | yes |  |
| `url` | `string` | yes | Web page of the issue. |

Errors: `anyhow::Error`

### `set_issue_state`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `number` | `integer (uint64)` | yes |  |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `state` | `IssueState` | yes | One of: `open`, `closed`. |

#### Output (`ForgeIssue`)

| Field | Type | Required | Description |
|---|---|---|---|
| `labels` | `string[]` | no |  |
| `number` | `integer (uint64)` | yes |  |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `state` | `IssueState` | yes | One of: `open`, `closed`. |
| `title` | `string` | yes |  |
| `url` | `string` | yes | Web page of the issue. |

Errors: `anyhow::Error`

### `set_settings`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `defaultMergeStyle` | `MergeStyle` | yes | One of `merge_styles`. One of: `merge`, `rebase`, `squash`, `fast_forward`. |
| `mergeStyles` | `MergeStyle[]` | yes | Merge styles the forge offers on change requests. One of: `merge`, `rebase`, `squash`, `fast_forward`. |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `signing` | `CommitSigning` | yes |  |

#### Output (`ForgeSettings`)

| Field | Type | Required | Description |
|---|---|---|---|
| `defaultMergeStyle` | `MergeStyle` | yes | One of `merge_styles`. One of: `merge`, `rebase`, `squash`, `fast_forward`. |
| `mergeStyles` | `MergeStyle[]` | yes | Merge styles the forge offers on change requests. One of: `merge`, `rebase`, `squash`, `fast_forward`. |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `signing` | `CommitSigning` | yes |  |

Errors: `anyhow::Error`

### `settings`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `repoUrl` | `string` | yes | Web URL of the repository. |

#### Output (`ForgeSettings`)

| Field | Type | Required | Description |
|---|---|---|---|
| `defaultMergeStyle` | `MergeStyle` | yes | One of `merge_styles`. One of: `merge`, `rebase`, `squash`, `fast_forward`. |
| `mergeStyles` | `MergeStyle[]` | yes | Merge styles the forge offers on change requests. One of: `merge`, `rebase`, `squash`, `fast_forward`. |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `signing` | `CommitSigning` | yes |  |

Errors: `anyhow::Error`
