# `orca files`

Manage files

## `orca files delete`

Combine any of: delete a file (`path`), unregister a root (`unregister_root`), remove a global ignore pattern (`remove_ignore_pattern`).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--path` | `PATH` | no |  | Delete a file at `path` (absolute or `~/`-prefixed). |
| `--unregister-root` | `UNREGISTER_ROOT` | no |  | Unregister a root by name. |
| `--remove-ignore-pattern` | `REMOVE_IGNORE_PATTERN` | no |  | Remove a global ignore pattern. |

## `orca files list`

List filesystem resources. No args → registered roots + global ignore patterns. With `path` (and optional `root`) → directory contents at that path.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--root` | `ROOT` | no |  | Named root alias (e.g. "orca", "docs"). Omit to address path absolutely. |
| `<PATH>` | `PATH` | yes |  | Path within root, or absolute / `~/`-prefixed when no root. |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca files read`

Read a text file. `format="llm"` strips decorative markdown; binary/multi-format reads are deferred to v2.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--root` | `ROOT` | no |  | Named root alias. Omit to read by absolute path. |
| `<PATH>` | `PATH` | yes |  | Path within root, or absolute path. |
| `--format` | `FORMAT` | no |  | `"llm"` strips decorative markdown to reduce tokens. `"raw"` returns bytes as base64 (binary support is v2). Default: plain text. |

## `orca files search`

Case-insensitive line search across one or all registered roots. Returns hits only — LLM summarisation surface dropped 2026-05-29; callers can format hits themselves.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<QUERY>` | `QUERY` | yes |  | Case-insensitive search term. |
| `<ROOT>` | `ROOT` | no |  | Limit to one root (e.g. "orca"\|"docs"). Default: search every registered root. |

## `orca files stat`

Metadata for a single path — kind (file/dir), byte size, existence flag.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--root` | `ROOT` | no |  |  |
| `<PATH>` | `PATH` | yes |  |  |

## `orca files tree`

Recursive directory tree. Compacted by default; pass `raw=true` for the unmodified filesystem layout.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--root` | `ROOT` | no |  | Named root alias. When omitted, `path` must be absolute or `~/`-prefixed. |
| `<PATH>` | `PATH` | yes |  | Subpath within root, or absolute path. Empty means the root itself. |
| `<RAW>` | `true \| false` | no |  | Pass `true` to skip compaction and return the raw layout |

## `orca files update`

Combine any of: write a file (`path` + `content`), register/update a root (`register_root_*`), add a global ignore pattern (`add_ignore_pattern`).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--path` | `PATH` | no |  | Write a file: provide `path` (absolute or `~/`-prefixed) + `content`. |
| `--content` | `CONTENT` | no |  |  |
| `--register-root-name` | `REGISTER_ROOT_NAME` | no |  | Register/update a root: provide `register_root_name` + `register_root_path` (+ optional `register_root_description`). |
| `--register-root-path` | `REGISTER_ROOT_PATH` | no |  |  |
| `--register-root-description` | `REGISTER_ROOT_DESCRIPTION` | no |  |  |
| `--add-ignore-pattern` | `ADD_IGNORE_PATTERN` | no |  | Add a global ignore pattern. |
| `--allow-unparseable` | `flag` | no |  | Write the file even if the content does not parse as the format its extension declares. The escape hatch for repairing an already-broken file through an intermediate state; the forced write is logged at WARN and said so in the result. |

## Example

```sh
orca files delete
```
