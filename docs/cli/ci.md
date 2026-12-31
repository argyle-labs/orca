# `orca ci`

Manage ci

## `orca ci runner`

Manage runner

### `orca ci runner env`

Manage env

#### `orca ci runner env set`

Set or remove allowlisted keys (`CI_TARGET_CACHE_*`, `SCCACHE_*`, `CARGO_TERM_*`, `CARGO_INCREMENTAL`, `RUST_BACKTRACE`, `RUST_LOG`; never a key naming a token, secret, key, password or credential) in this system's act_runner `runner.envs`, then restart the runner so jobs see them. The config is edited as text, so comments and ordering survive, and written atomically with its existing mode; a root-owned config is edited by orca's privileged helper, which takes only the key changes and refuses any edit outside `runner.envs` or a group/world-writable or setuid file. Values are never reported. The restart happens only once the forge plugin, asked through the endpoint whose address matches the runner's registration, reports the runner idle, waiting up to `idleTimeoutSecs`; a busy, offline or unknown runner is left with the restart pending. The service is the OpenRC service, systemd unit or launchd agent whose definition references the runner's config directory. `dryRun` returns the plan and changes nothing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--set` | `SET...` | no |  | `KEY=VALUE` to set in `runner.envs`; repeatable. |
| `--unset` | `UNSET...` | no |  | Key to remove from `runner.envs`; repeatable. |
| `--endpoint` | `ENDPOINT` | no |  | Forge endpoint the runner is registered with, as the forge plugin names it (`orca gitea list`). Its address must match the runner's registration. Without it the forge cannot be asked whether the runner is idle, so the restart is left pending. |
| `--forge` | `FORGE` | no |  | Forge plugin to ask, when more than one reports runner status. |
| `--idle-timeout-secs` | `IDLE_TIMEOUT_SECS` | no |  | How long to wait for the forge to report the runner idle before leaving the restart pending. Default 600. |

## Example

```sh
orca ci runner env set
```
