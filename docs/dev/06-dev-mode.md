# Dev mode

Dev mode is a state of a process, not an update channel. It is one typed value,
`DevMode::{On, Off}` (`utils::dev_mode`, re-exported as
`contract::config::DevMode`).

## Resolution

`db::startup::dev_mode()` resolves it once per process and
`db::startup::load_config()` stores it in `Config::dev_mode`. It is `On` when any
of these holds at startup:

- `ORCA_DEV` is set to a truthy value (`orca dev enable` and the dev overlay set
  it on the daemon they spawn);
- the build version contains `-dev` (every build without a pinned
  `ORCA_RELEASE_VERSION`, including `cargo run` and `scripts/dev.sh`);
- the daemon state file records `mode: dev`.

Code reads `ctx.config.dev_mode`; nothing re-reads the environment or the state
file. Tests build `Config` with the mode they need (`Config::under(dir)` is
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

### `code.search`

In-process search over the code roots with the ripgrep engine
(`grep-searcher`, `grep-regex`, `ignore`). Honors `.gitignore` (in and out of a
git checkout), skips hidden and binary files.

| Arg | Type | Default |
|---|---|---|
| `pattern` | string, required | |
| `mode` | `literal` \| `regex` | `literal` |
| `case` | `smart` \| `sensitive` \| `insensitive` | `smart` |
| `include` / `exclude` | gitignore-syntax globs | none |
| `context` | 0-10 lines | 0 |
| `maxResults` | 1-2000 | 200 |
| `root` | root names | every root |

Each match carries `root`, `path` (root-relative), `line`, `column` (1-based
byte), `preview`, and `before`/`after` context lines. `truncated` is true when
the cap stopped the search.

### `code.files`

Glob finder over the same roots: `glob` (gitignore syntax: `*.rs` matches at any
depth, `projects/**/lib.rs` is anchored), `exclude`, `maxResults` (1-2000,
default 500), `root`. Returns `root`, `path`, `size` per file and `truncated`.

### Code roots

Config row `dev`/`code_roots`:

```json
{"roots": [{"name": "orca", "path": "~/code/argyle-labs/orca"}]}
```

Paths must be absolute after `~/` expansion; names must be unique. Without the
row there is one root, `orca`, at the source checkout the binary was built from.

### `web.search`

Searches through a web-search backend: `query`, `maxResults` (1-50, default 10),
`category` (`general`, `it`, `science`, `news`, `videos`), `timeRange` (`day`,
`week`, `month`, `year`). Returns `title`, `url`, `snippet`, `engine` per result
and `rejected`, the number of backend results dropped because their URL was not
an `http(s)` URL with a host.

The backend is self-hosted SearXNG, called at
`GET <baseUrl>/search?format=json&q=…` through `utils::http`. Its address is the
config row `web_search`/`searxng`:

```json
{"baseUrl": "http://searxng.lan:8080"}
```

The SearXNG plugin writes this row when it deploys the instance. Without it the
tool fails with `no web search backend configured`. SearXNG must have `json` in
`search.formats`; otherwise it answers 403 and the tool says so.
