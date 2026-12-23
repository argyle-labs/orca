# Dev mode

Dev mode is a state of a process, not an update channel. It is one typed value,
`DevMode::{On, Off}` (`utils::dev_mode`, re-exported as
`contract::config::DevMode`).

## Resolution

`orca` resolves it once at startup and installs it with
`db::startup::install_dev_mode`; `db::startup::load_config()` stores it in
`Config::dev_mode`. It is `On` only when:

- `ORCA_DEV` is truthy (`orca dev enable` and the dev overlay set it on the
  daemon they spawn), or
- the command is `orca serve --dev`.

Nothing else turns it on. A `-dev+` build version and a daemon state file that
records `mode: dev` are both ignored, so a production daemon restarted by
launchd or systemd during, or after, a dev session stays out of dev mode.

Code reads `ctx.config.dev_mode`; nothing re-reads the environment. Tests build `Config` with the mode they need (`Config::under(dir)` is
`Off`; `.with_dev_mode(DevMode::On)` turns it on).

What dev mode changes:

| Surface | Off | On |
|---|---|---|
| Dev-only tools (`code.search`, `code.files`, `web.search`) | not registered | registered, admin only |
| `system.update` with no `--version` | may pull a release | skipped; a local build is never replaced |
| `system.detail` summary `mode` | the daemon state (`daemon`/`parked`) | `dev` |
| Refusal messages from `config.*` and `storage.quota.config.upsert` | generic | name the noun, path and rule |
| `mesh/dev-sync` from a peer | `skipped` | pulls and rebuilds |

## The dev-only tool gate

`orca` installs the resolved mode into the tool registry
(`tool_registry::install_dev_mode`) before anything builds a surface. A tool
declared with `#[orca_tool(..., dev_only = true)]` is left out of the tool set,
the CLI tree and the OpenAPI document when the mode is `Off`, so the MCP, CLI and
REST surfaces agree and a call answers `unknown tool`.

## Developer tools

All three require the `admin` role.

### Search roots

Both file tools search only the configured roots. Config row `dev`/`search_roots`:

```json
{"roots": [
  {"name": "orca", "path": "~/code/argyle-labs/orca"},
  {"name": "notes", "path": "/srv/notes"},
  {"name": "nas-books", "mount": "<storage.mount id>", "network": true}
]}
```

- A root has exactly one of `path` (absolute after `~/` expansion) or `mount` (an
  orca-managed NFS/SMB placement id from `storage.mount.*`). Names are unique.
- Without the row there is one root, `orca`, at the source checkout the binary
  was built from.
- Roots are canonicalized before a walk. The walk never follows symlinks, never
  crosses into another filesystem, and never yields `..`, so nothing outside a
  root is reachable. A root inside `/proc`, `/sys` or `/dev` is unavailable, and
  those trees are skipped during a walk.
- Globs are relative to the root. An absolute glob or one with a `..` segment is
  refused.
- Hidden files are included; `.gitignore` still applies.
- Only regular files and directories are returned. A file is opened with
  `O_NONBLOCK | O_NOFOLLOW` and re-checked as a regular file on the open handle.
  Kind detection and content search read that handle, so a FIFO, socket, device
  or a file swapped for a symlink after the walk is skipped rather than hanging or
  escaping the root.
- Every root has a wall-clock budget (`timeoutSecs`, 1-600, default 30). When it
  runs out, the root is reported `timed_out` and the other roots still complete.
- At most 4 scans per tool run at once. A call beyond that fails with a `busy`
  error instead of queueing behind timed-out workers.

**Network (mount) roots** are opt-in:

- One is searched when its row sets `network: true` or the call passes
  `network=true`. Otherwise it is reported `skipped`.
- orca resolves the mount with `storage.mount.detail`. A disabled mount, or one
  whose health is not `ok`/`write_denied`, is reported `unavailable`.
- The search runs on the member that mounts it: locally if that is this host,
  otherwise as the same tool call on that member over mesh peer dispatch. The
  files never travel.
- The member doing the search uses the same `timeoutSecs`. The caller waits that
  long plus a grace period and a margin, so the member's answer arrives.

Both tools answer `{results, truncated, roots}`. `roots[]` holds
`{root, status, detail?}`, where `status` is one of `searched`, `truncated`,
`timed_out`, `skipped` or `unavailable`.

### Filters and kinds

Both tools take these filters:

- `minSize` / `maxSize` in bytes;
- `modifiedAfter` / `modifiedBefore` as RFC 3339 instants (bounds are inclusive);
- `kind`, a list of `FileKind`s.

`code.files` also takes `entryType` (`file`, `dir` or `any`). Size and kind
filters never match a directory.

`FileKind` is judged from the first 8 KiB of content (magic bytes and container
probes such as the EPUB mimetype or the MP4 `ftyp` brand):

> `ebook`, `comic`, `audiobook`, `music`, `video`, `image`, `subtitle`,
> `document`, `archive`, `backup`, `config`, `code`, `executable`, `database`,
> `text`, `empty`, `other`

UTF-8, UTF-16 (with a BOM) and Latin-1 content counts as text. A zero-byte file is
`empty`, never a mismatch.

The extension only refines a kind the content supports; for example a zip named
`.cbz` is a `comic`. When the extension claims a kind the content contradicts,
the result is the content's kind, with `kindMismatch: {byExtension, byContent}`.

### `code.search`

In-process content search with the ripgrep engine (`grep-searcher`,
`grep-regex`, `ignore`). It honors `.gitignore` (in and out of a git checkout)
and skips binary files and files over `maxFileSize`. The searcher's line buffer
is capped (8 MiB), so a file with an overlong line is skipped rather than
buffered.

| Arg | Type | Default |
|---|---|---|
| `pattern` | string, required | |
| `mode` | `literal` \| `regex` | `literal` |
| `case` | `smart` \| `sensitive` \| `insensitive` | `smart` |
| `include` / `exclude` | gitignore-syntax globs | none |
| filters | see above | none |
| `context` | 0-10 lines | 0 |
| `maxResults` | 1-2000 | 200 |
| `root` | root names | every root |
| `maxFileSize` | 1 to 268435456 bytes | 16777216 |
| `network`, `timeoutSecs` | see above | off, 30 |

Each match carries `root`, `path` (root-relative), `line`, `column` (1-based
byte), `preview`, `before`/`after` context lines, `kind` and `kindMismatch`.
`truncated` is true when the cap stopped the search.

### `code.files`

A finder over the same roots. It takes:

- `glob` (gitignore syntax: `*.rs` matches at any depth, `projects/**/lib.rs` is
  anchored; omit it to match everything);
- `exclude`, `entryType`, the filters, `maxResults` (1-2000, default 500),
  `root`, `network` and `timeoutSecs`.

Each entry carries `root`, `path`, `entryType`, `size`, `modified`, and for files
`kind` and `kindMismatch`.

### `web.search`

Searches through a web-search backend: `query`, `maxResults` (1-50, default 10),
`category` (`general`, `it`, `science`, `news`, `videos`), `timeRange` (`day`,
`week`, `month`, `year`). Returns `title`, `url`, `snippet`, `engine` per result
and `rejected`, the number of backend results dropped because their URL was not
an `http(s)` URL with a host and no userinfo. Titles are clipped to 300
characters and snippets to 2000.

The backend is self-hosted SearXNG, called at
`GET <baseUrl>/search?format=json&q=…` through `utils::http`. Its address is the
config row `web_search`/`searxng`:

```json
{"baseUrl": "http://searxng.lan:8080"}
```

The SearXNG plugin writes this row when it deploys the instance. Without it the
tool fails with `no web search backend configured`. SearXNG must have `json` in
`search.formats`; otherwise it answers 403 and the tool says so.
