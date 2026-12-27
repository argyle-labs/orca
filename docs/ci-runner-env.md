# CI runner environment

`ci.runner.env.set` sets or removes keys in the `runner.envs` map of this
system's act_runner `config.yaml`, then restarts the runner so new jobs see
them. It lives in `system-storage` (`ci_runner_env.rs`); the forge is asked
about the runner through the `runner_host` seam.

```sh
orca ci runner env set --set KEY=VALUE --unset OTHER --endpoint <forge-endpoint> --dry-run
orca plan apply --plan-id <id>
```

`--set` and `--unset` repeat. `--dry-run` returns a plan: one `set`/`unset`
change per key with its old and new value, and the restart. Without it the
verb applies.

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
intended `runner.envs`, or nothing is written.

The file is replaced atomically with its existing mode. When it belongs to
another user, orca writes it through the privileged helper (`storage-apply`,
op `runner_config_write`), which only writes `/etc/act_runner/config.yaml` and
only content that parses as a runner config.

## The restart

The service is the definition that references the runner's config directory:

| Service manager | Searched | Restart |
|---|---|---|
| OpenRC | `/etc/init.d` | `rc-service <service> restart` |
| systemd | `/etc/systemd/system`, `/usr/lib/systemd/system`, `/lib/systemd/system` | `systemctl restart <unit>` |
| launchd | `~/Library/LaunchAgents/*.plist` | `launchctl kickstart -k gui/<uid>/<label>` |

`--service` names it explicitly. OpenRC and systemd restarts go through the
privileged helper (op `runner_restart`, which refuses services without
`runner` in the name); a launchd agent restarts as its user.

The restart happens only when the forge reports the runner idle. orca polls the
forge plugin's `runner_status` every 5 seconds for up to `--idle-timeout-secs`
(default 600). A runner that stays active, offline, or whose status cannot be
read is left alone and the report says `pending_restart`; the new values apply
on its next restart. Without `--endpoint` the forge is not asked and the
restart is pending. `--forge` picks the forge plugin when several register
`runner_host`.

## Report

`config`, the `changes` (key, before, after), and `restart`: `state`
(`not_needed`, `restarted`, `pending_restart`, `failed`), the `service`, the
commands run, and why it is pending or failed.
