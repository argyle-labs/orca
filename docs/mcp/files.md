# files

## `files.delete`

Combine any of: delete a file (`path`), unregister a root (`unregister_root`), remove a global ignore pattern (`remove_ignore_pattern`).

REST: `POST /api/v1/files.delete` (`filesDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `path` | `string or null` | no | Delete a file at `path` (absolute or `~/`-prefixed). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `removeIgnorePattern` | `string or null` | no | Remove a global ignore pattern. |
| `unregisterRoot` | `string or null` | no | Unregister a root by name. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `applied` | `string[]` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `files.list`

List filesystem resources. No args → registered roots + global ignore patterns. With `path` (and optional `root`) → directory contents at that path.

REST: `POST /api/v1/files.list` (`filesList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `path` | `string` | no | Path within root, or absolute / `~/`-prefixed when no root. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `root` | `string or null` | no | Named root alias (e.g. "orca", "docs"). Omit to address path absolutely. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `entries` | `FsEntry[]` | no | Populated when listing a directory (path supplied). |
| `ignorePatterns` | `string[]` | no | Populated alongside `roots` — global ignore patterns. |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page of `entries`, or absent on the last page. |
| `roots` | `FsRootEntry[]` | no | Populated when listing registered roots (no path/root supplied). |
| `total` | `integer or null` | no | Total entries across all pages. |

## `files.read`

Read a text file. `format="llm"` strips decorative markdown; binary/multi-format reads are deferred to v2.

REST: `POST /api/v1/files.read` (`filesRead`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `format` | `string or null` | no | `"llm"` strips decorative markdown to reduce tokens. `"raw"` returns bytes as base64 (binary support is v2). Default: plain text. |
| `path` | `string` | yes | Path within root, or absolute path. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `root` | `string or null` | no | Named root alias. Omit to read by absolute path. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `content` | `string` | yes |  |
| `path` | `string` | yes |  |
| `root` | `string or null` | no |  |

## `files.search`

Case-insensitive line search across one or all registered roots. Returns hits only — LLM summarisation surface dropped 2026-05-29; callers can format hits themselves.

REST: `POST /api/v1/files.search` (`filesSearch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `query` | `string` | yes | Case-insensitive search term. |
| `root` | `string or null` | no | Limit to one root (e.g. "orca"\|"docs"). Default: search every registered root. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `hits` | `FsSearchHit[]` | yes |  |
| `query` | `string` | yes |  |

## `files.stat`

Metadata for a single path — kind (file/dir), byte size, existence flag.

REST: `POST /api/v1/files.stat` (`filesStat`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `path` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `root` | `string or null` | no |  |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `exists` | `boolean` | yes |  |
| `name` | `string` | yes |  |
| `path` | `string` | yes |  |
| `size` | `integer (uint64)` | yes |  |
| `type` | `FsNodeKind` | yes | One of: `file`, `dir`. |

## `files.tree`

Recursive directory tree. Compacted by default; pass `raw=true` for the unmodified filesystem layout.

REST: `POST /api/v1/files.tree` (`filesTree`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `path` | `string` | no | Subpath within root, or absolute path. Empty means the root itself. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `raw` | `boolean or null` | no | Pass `true` to skip compaction and return the raw layout. |
| `root` | `string or null` | no | Named root alias. When omitted, `path` must be absolute or `~/`-prefixed. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nodes` | `FsTreeNode[]` | yes |  |

## `files.update`

Combine any of: write a file (`path` + `content`), register/update a root (`register_root_*`), add a global ignore pattern (`add_ignore_pattern`).

REST: `POST /api/v1/files.update` (`filesUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `addIgnorePattern` | `string or null` | no | Add a global ignore pattern. |
| `allowUnparseable` | `boolean` | no | Write the file even if the content does not parse as the format its extension declares. The escape hatch for repairing an already-broken file through an intermediate state; the forced write is logged at WARN and said so in the result. |
| `content` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `path` | `string or null` | no | Write a file: provide `path` (absolute or `~/`-prefixed) + `content`. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `registerRootDescription` | `string or null` | no |  |
| `registerRootName` | `string or null` | no | Register/update a root: provide `register_root_name` + `register_root_path` (+ optional `register_root_description`). |
| `registerRootPath` | `string or null` | no |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `applied` | `string[]` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
