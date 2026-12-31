# CI runner environment

`ci.runner.env.set` sets or removes keys in the `runner.envs` map of this
system's act_runner `config.yaml`, then restarts the runner so new jobs see
them. It lives in `system-storage` (`ci_runner_env.rs`); the forge is asked
about the runner through the `runner_host` seam.

```sh
orca ci runner env set --set KEY=VALUE --unset OTHER --endpoint <forge-endpoint> --dry-run
orca activities patch --id <planId> --state completed
```

`--set` and `--unset` repeat. `--dry-run` returns a plan: one change per key
(`set`, `changed` or `unset`) and the restart. Without it the verb applies.
Values never appear in the plan, its recorded inputs or the report; only the
key and the kind of change do. `activities.patch` replays the original call through
the tool registry, so `ci.runner.env.set`'s own `admin` role check runs again,
and only the user who made the plan may apply it.

## Allowed keys

Only these keys can be set or removed; anything else is refused:

- `CI_TARGET_CACHE_*`
- `SCCACHE_*`
- `CARGO_TERM_*`
- `CARGO_INCREMENTAL`, `RUST_BACKTRACE`, `RUST_LOG`

A key containing `TOKEN`, `SECRET`, `KEY`, `PASSWORD` or `CREDENTIAL` is
refused even when it matches the list. The verb and the privileged helper both
enforce this.

## Which runner

The runner is the one registered (a `.runner` file) under
`/etc/act_runner` or `<orca home>/ci-runner-macos`. A system with both is
refused.

## The edit

`config.yaml` is edited as text. Only the lines of the keys that change are
touched, so comments, blank lines and key order survive, and a trailing comment
on a changed line is kept. New keys go after the last existing entry; a missing
`envs:` is added at the end of `runner:`, and a missing `runner:` at the end of
the file. Values are written double-quoted. An inline `envs: {...}` with
entries is refused. The result is parsed back and must hold exactly the
intended `runner.envs`, and every line outside `runner.envs` must be
unchanged (so a config without `runner:` is refused), or nothing is written.

The file is replaced atomically with its existing mode. A config that is not a
regular file, or is group- or world-writable or setuid/setgid, is refused.
When it belongs to another user, orca sends only the key changes to the
privileged helper (`storage-apply`, op `runner_config_write`). The helper reads
`/etc/act_runner/config.yaml` itself, checks the allowlist and the mode, and
applies the same edit and checks.

## The restart

The service is the definition that references the runner's config directory:

| Service manager | Searched | Restart |
|---|---|---|
| OpenRC | `/etc/init.d` | `rc-service <service> restart` |
| systemd | `/etc/systemd/system`, `/usr/lib/systemd/system`, `/lib/systemd/system` | `systemctl restart <unit>` |
| launchd | `~/Library/LaunchAgents/*.plist` | `launchctl kickstart -k gui/<uid>/<label>` |

Only a name containing `runner` and not starting with `-` is restarted.
OpenRC and systemd restarts go through the privileged helper (op
`runner_restart`), which takes no arguments and finds the service for
`/etc/act_runner` itself. A launchd agent restarts as its user, and only the
label found for the runner's config directory.

The restart happens only when the forge reports the runner idle. orca sends the
forge plugin's `runner_status` the endpoint, the runner id and the address from
`.runner`; the plugin refuses when no route of the endpoint matches that
address. orca polls every 5 seconds for up to `--idle-timeout-secs` (default
600). A runner that stays active or offline is left alone, and a status that
cannot be read (including an address mismatch) stops the wait at once; either
way the report says `pending_restart` and the new values apply on the runner's
next restart. Without `--endpoint` the forge is not asked and the
restart is pending. `--forge` picks the forge plugin when several register
`runner_host`.

## Report

`config`, the `changes` (key and `set`/`changed`/`unset`), and `restart`: `state`
(`not_needed`, `restarted`, `pending_restart`, `failed`), the `service`, the
commands run, and why it is pending or failed.
