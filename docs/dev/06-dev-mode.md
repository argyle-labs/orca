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
| Tools declared `dev_only` | not registered | registered |
| `system.update` with no `--version` | may pull a release | skipped; a local build is never replaced |
| `system.detail` summary `mode` | the daemon state (`daemon`/`parked`) | `dev` |
| Refusal messages from `config.*` and `storage.quota.config.upsert` | generic | name the noun, path and rule |
| `mesh/dev-sync` from a peer | `skipped` | pulls and rebuilds |

## The dev-only tool gate

`orca` installs the resolved mode into the tool registry
(`tool_registry::install_dev_mode`) before anything builds a surface. A tool
declared with `#[orca::tool(..., dev_only = true)]` is left out of the tool set,
the CLI tree and the OpenAPI document when the mode is `Off`, so the MCP, CLI and
REST surfaces agree and a call answers `unknown tool`.
