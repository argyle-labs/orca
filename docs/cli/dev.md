# `orca dev`

Dev mode. With no subcommand: start an in-process dev server that parks the stable daemon on the port and reclaims on exit. Subcommands manage an ISOLATED working-checkout overlay that runs alongside prod (own home + port), leaving the prod daemon untouched.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `-p, --port` | `PORT` | no |  | HTTP port for the in-process parking dev server (no-subcommand form). Unset ⇒ resolved per-instance via `db::ports::http_port()` (env > persisted DB port > const). |

## `orca dev disable`

Stop the isolated dev daemon. State is preserved unless `--purge`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--purge` | `flag` | no | `false` | Also remove the isolated dev home (fresh state on next enable) |

## `orca dev enable`

Bring up an isolated dev daemon built from your WORKING CHECKOUT (uncommitted changes included) on its own port + home. Prod keeps running untouched — no park, no shared state.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--path` | `DIR` | no |  | Working-checkout repo root. Default: git toplevel of the cwd. |

## `orca dev exec`

Run a command against the dev instance (`ORCA_HOME`/`ORCA_HTTP_PORT` set), e.g. `orca dev exec -- orca system list`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<CMD>` | `CMD...` | no |  |  |

## `orca dev status`

Show the isolated dev instance: running, home, port, pid, git rev/dirty

## `orca dev sync`

`git pull --ff-only` the cloned `$ORCA_HOME/dev/orca` repo

## Example

```sh
orca dev disable
```
