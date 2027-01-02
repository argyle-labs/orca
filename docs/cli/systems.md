# `orca systems`

Manage systems

## `orca systems accept`

Manage accept

### `orca systems accept create`

Record one of the accept of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--code` | `CODE` | yes |  | The 6-character pairing code printed on the inviter. |

## `orca systems arm`

Manage arm

### `orca systems arm create`

Record one of the arm of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--iface` | `IFACE` | no |  | Only this interface; every wired interface when omitted. |

## `orca systems bulk-patch`

Plan a PATCH of every systems a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--health` | `HEALTH` | no |  |  |
| `--state` | `STATE` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca systems cancel_offer`

Manage cancel_offer

### `orca systems cancel_offer create`

Record one of the cancel_offer of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--addr` | `ADDR` | no |  | The joiner's address; the id picks one when several share it. |

## `orca systems create`

Create systems; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--addr` | `ADDR` | yes |  | The inviter to dial: host or `host:port`. |
| `--token` | `TOKEN` | yes |  | A single-use token from the inviter's `systems/{id}/join_token`. |
| `--port` | `PORT` | no |  |  |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca systems cron`

Manage cron

### `orca systems cron create`

Record one of the cron of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--user` | `USER` | yes |  | Login name whose crontab to edit. |
| `--action` | `enable \| disable \| add \| remove` | no |  | Edit to make: `enable`, `disable`, `add` or `remove`. |
| `--line` | `LINE` | no |  | `enable`/`disable`/`remove`: select the job on this 1-based line. |
| `--command` | `COMMAND` | no |  | `enable`/`disable`/`remove`: select the job whose command is exactly this. `add`: the command to run. |
| `--schedule` | `SCHEDULE` | no |  | `add`: five time fields or an `@keyword`. |
| `--marker` | `MARKER` | no |  | `disable`: comment line written above the disabled job. |
| `--expected-current` | `EXPECTED_CURRENT` | no |  | hash from `systems/{id}/crontab` or a `dryRun` edit; the edit is refused if the live crontab no longer matches it. |

## `orca systems crontab`

Manage crontab

### `orca systems crontab create`

Record one of the crontab of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--user` | `USER` | yes |  | Login name whose crontab to read. |

## `orca systems delete`

Delete systems; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--wipe` | `membership \| secrets \| all` | no |  | `secrets` also wipes the secrets; `all` also wipes every plugin and credential table. |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca systems discovered`

Manage discovered

### `orca systems discovered list`

List the discovered of one of systems by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca systems forget`

Manage forget

### `orca systems forget create`

Record one of the forget of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems forget_asleep`

Manage forget_asleep

### `orca systems forget_asleep create`

Record one of the forget_asleep of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems get`

Read systems.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca systems grant`

Manage grant

### `orca systems grant create`

Record one of the grant of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems init`

Manage init

### `orca systems init create`

Record one of the init of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems join_token`

Manage join_token

### `orca systems join_token create`

Record one of the join_token of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems list`

List systems: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--health` | `HEALTH` | no |  |  |
| `--state` | `STATE` | no |  |  |
| `--sort` | `label` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |
| `--mesh` | `MESH` | no |  | Only rows whose home is this mesh. |

## `orca systems migrate-runtime`

Manage migrate-runtime

### `orca systems migrate-runtime create`

Record one of the migrate-runtime of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--runtime` | `RUNTIME` | yes |  |  |

## `orca systems offers`

Manage offers

### `orca systems offers list`

List the offers of one of systems by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca systems patch`

Set fields of systems; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--tier` | `secure \| insecure` | no |  | `secure` promotes the system with a mesh-CA-signed grant; `insecure` demotes it. Runs on a secure member. |
| `--remediation` | `auto_fix \| auto_fix_notify \| notify \| disabled` | no |  | Whether this system's repairs ask first (`notify`, the default) or run on their own (`auto_fix`, `auto_fix_notify`). |
| `--power` | `POWER` | no |  | This system's power policy: idle sleep and wake-on-LAN. It layers over the mesh-wide policy. |
| `--mdns` | `true \| false` | no |  | Whether this system advertises a mesh id and fingerprint over mDNS. Off unless set; applies on restart. |
| `--mesh-routes` | `MESH_ROUTES...` | no |  | The ids of the routes the mesh port binds, from `transport.dialable_routes`, e.g. `tailscale_v4:100.64.0.9`. |
| `--leaf-lifetime-hours` | `LEAF_LIFETIME_HOURS` | no |  | Mesh-wide lifetime of node certificates in hours, 1 to 48 (default 12). Signed by a CA holder and replicated, so it runs on a secure member. |
| `--max-offline-days` | `MAX_OFFLINE_DAYS` | no |  | Mesh-wide days a system may stay offline and still re-enrol on its own, 1 to 365 (default 90). Runs on a secure member. |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca systems pin`

Manage pin

### `orca systems pin create`

Record one of the pin of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--version` | `VERSION` | no |  | The version to hold the system at; omit to clear the pin. |

## `orca systems power`

Manage power

### `orca systems power list`

List the power of one of systems by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca systems recover`

Manage recover

### `orca systems recover create`

Record one of the recover of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems rejoin`

Manage rejoin

### `orca systems rejoin create`

Record one of the rejoin of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--addr` | `ADDR` | yes |  | The CA holder that issued `token`. |
| `--token` | `TOKEN` | yes |  |  |

## `orca systems release`

Manage release

### `orca systems release create`

Record one of the release of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--version` | `VERSION` | no |  | Release tag to fetch, with or without `v` prefix (e.g. `0.0.6-rc.15` or `v0.0.6-rc.15`). Optional — when omitted the holder resolves the channel's latest tag using its own GitHub token. |
| `--target` | `TARGET` | yes |  | Rust target triple of the requester (e.g. `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`). The holder may be on a different arch, so the caller MUST specify the asset they need. |
| `--channel` | `CHANNEL` | no |  | Channel the requester wants the latest of (`stable` \| `rc`). Required when `version` is omitted; ignored when `version` is present. |

## `orca systems repair`

Manage repair

### `orca systems repair create`

Record one of the repair of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  | Why the repair runs; kept in the audit log. |
| `--kind` | `privilege \| disk-cleanup \| log-repair` | no | `privilege` |  |
| `--service-user` | `SERVICE_USER` | no |  | `privilege`: the service user; defaults to the one the sudoers drop-in names. |
| `--class` | `rust-targets \| ci-cache \| sccache \| go-cache \| package-caches \| worktrees...` | no |  | Which classes to plan; repeatable. Empty means every class except `worktrees`, which is planned only when named. |
| `--item` | `ITEMS...` | no |  | The exact items a dry run pinned. The plan fills these in and `activities.patch` replays them; without items the verb only plans. |
| `--action` | `ACTIONS...` | no |  | The exact repairs a dry run pinned. Without actions the verb audits and plans every repair the findings name; `activities.patch` replays them. |

## `orca systems repin`

Manage repin

### `orca systems repin create`

Record one of the repin of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--subject` | `SUBJECT` | yes |  |  |
| `--identity-fp` | `IDENTITY_FP` | yes |  |  |

## `orca systems require_bound`

Manage require_bound

### `orca systems require_bound create`

Record one of the require_bound of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems restart`

Manage restart

### `orca systems restart create`

Record one of the restart of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--service` | `SERVICE` | yes |  | The service as the init system spells it, e.g. `act_runner`. |

## `orca systems revoke`

Manage revoke

### `orca systems revoke create`

Record one of the revoke of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--subject` | `SUBJECT` | yes |  |  |

## `orca systems roll`

Manage roll

### `orca systems roll create`

Record one of the roll of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--fleet-option` | `prerelease \| break-lock \| daemons-only...` | no |  | Fleet scope only: roll modifiers. Repeat the flag to combine them. |
| `--channel` | `CHANNEL` | no |  | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `--version` | `VERSION` | no |  | Apply a specific version (semver, leading `v` optional) as a one-shot — it does not pin, and never blocks a later update to latest. Omit to update to the channel latest. A daemon never updates itself; updates come from an operator, or from the rollout controller under the meerkat policy. |
| `--dev-source` | `DEV_SOURCE` | no |  | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
| `--release-source` | `RELEASE_SOURCE` | no |  | Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `systems.update.create` to roll. |
| `--plugin-signatures` | `PLUGIN_SIGNATURES` | no |  | Set the fleet plugin signature policy: `enforce` refuses a plugin release published without a `.minisig`; `warn` (the default) installs it with a warning, untrusted for privileged ops. A signature that does not verify is refused under both. |
| `--versions-page` | `VERSIONS_PAGE` | no |  | Zero-based page of the version list to return in `available_versions`. The list is channel-scoped and ordered most-recent-first; page 0 is the newest `versions_per_page` releases. `versions_total` reports the full count so callers can drive a pager. Omit → page 0. |
| `--versions-per-page` | `VERSIONS_PER_PAGE` | no |  | Page size for the version list (default 20, capped at 100 — the GitHub listing window). Omit → 20. |
| `--view` | `channels` | no |  | `channels` returns only the set of selectable channels (in `channels`) plus the host's current channel/version — skips the GitHub version listing entirely. Cheap, cacheable, no network. Ignored if a mutating arg is also present. |
| `--hostname` | `HOSTNAME` | no |  | Change this host's OS hostname. Also updates `host.display_name` setting. |
| `--fqdn` | `FQDN` | no |  | Set the host's FQDN setting (no DNS write — UI/peer-display only). |
| `--local-login` | `true \| false` | no |  | Toggle local (loopback) operator login on THIS host. `true` (default when unset) accepts `orca sessions create`/MCP/REST login over loopback; `false` refuses it so only browser/remote signin remains. Per-instance security control — disabling it on a host with no browser signin path can lock you out, so re-enable requires an existing session. |
| `--lan-v4` | `LAN_V4` | no |  | Manual LAN IPv4 override. |
| `--lan-v6` | `LAN_V6` | no |  | Manual LAN IPv6 override. |
| `--tailscale-v4` | `TAILSCALE_V4` | no |  | Manual Tailscale IPv4 override. |
| `--tailscale-v6` | `TAILSCALE_V6` | no |  | Manual Tailscale IPv6 override. |
| `--host-action` | `os-packages \| refresh-host \| clear-dev-source...` | no |  | THIS-system maintenance actions to run. Repeat the flag to combine them. |
| `--daemon` | `DAEMON` | no |  | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). |
| `--component` | `orca \| web` | no |  | What to update; the orca binary and host when omitted. |
| `--web-path` | `WEB_PATH` | no |  | `component=web`: the exact route path to give an owner, e.g. `/`. |
| `--web-owner` | `WEB_OWNER` | no |  | `component=web`: the provider to serve `webPath`. |
| `--action` | `enable-cap \| disable-cap \| recheck-cap \| set-retention` | no |  | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry; `set_retention` writes retention knobs. |
| `--name` | `NAME` | no |  | Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`). |
| `--reason` | `REASON` | no |  | Operator-visible reason for `disable_cap`. |
| `--retention-peer` | `PEER` | no |  | Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`. |
| `--days` | `DAYS` | no |  | Age cap in days. Pass to set, omit to leave unchanged. |
| `--max-mb` | `MAX_MB` | no |  | Size cap in megabytes. Pass to set, omit to leave unchanged. |
| `--max-rows` | `MAX_ROWS` | no |  | Row count cap. Pass to set, omit to leave unchanged. |
| `--scheduler-runs-per-job` | `SCHEDULER_RUNS_PER_JOB` | no |  | Instance-global: rows kept per job in `scheduler_runs`. Only valid on the global view (omit `peer`); must be positive. Omit to leave unchanged. |
| `--session-events-days` | `SESSION_EVENTS_DAYS` | no |  | Instance-global: `session_events` retention window in days. Only valid on the global view (omit `peer`). Omit to leave unchanged. |
| `--unset` | `flag` | no | `false` | When true, REMOVE any override and fall back to the global / built-in default. Mutually exclusive with the value args. |

## `orca systems roster`

Manage roster

### `orca systems roster list`

List the roster of one of systems by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca systems rotate_ca`

Manage rotate_ca

### `orca systems rotate_ca create`

Record one of the rotate_ca of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  | Why the CA is rotated; kept in the audit log. |
| `--overlap-days` | `OVERLAP_DAYS` | no |  | Days the old CA stays trusted, 1 to 90 (default 30). |

## `orca systems rotate_identity`

Manage rotate_identity

### `orca systems rotate_identity create`

Record one of the rotate_identity of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  | Why the identity key is rotated; kept in the audit log. |

## `orca systems run_schedule`

Manage run_schedule

### `orca systems run_schedule create`

Record one of the run_schedule of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--name` | `NAME` | yes |  | The schedule's name, from `systems/{id}/schedules`. |

## `orca systems schedules`

Manage schedules

### `orca systems schedules list`

List the schedules of one of systems by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca systems sleep`

Manage sleep

### `orca systems sleep create`

Record one of the sleep of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--force` | `flag` | no | `false` | Sleep even when no member could wake this system. |

## `orca systems status`

Manage status

### `orca systems status list`

List the status of one of systems by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca systems unpin`

Manage unpin

### `orca systems unpin create`

Record one of the unpin of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems update`

Manage update

### `orca systems update create`

Record one of the update of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--fleet-option` | `prerelease \| break-lock \| daemons-only...` | no |  | Fleet scope only: roll modifiers. Repeat the flag to combine them. |
| `--channel` | `CHANNEL` | no |  | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `--version` | `VERSION` | no |  | Apply a specific version (semver, leading `v` optional) as a one-shot — it does not pin, and never blocks a later update to latest. Omit to update to the channel latest. A daemon never updates itself; updates come from an operator, or from the rollout controller under the meerkat policy. |
| `--dev-source` | `DEV_SOURCE` | no |  | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
| `--release-source` | `RELEASE_SOURCE` | no |  | Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `systems.update.create` to roll. |
| `--plugin-signatures` | `PLUGIN_SIGNATURES` | no |  | Set the fleet plugin signature policy: `enforce` refuses a plugin release published without a `.minisig`; `warn` (the default) installs it with a warning, untrusted for privileged ops. A signature that does not verify is refused under both. |
| `--versions-page` | `VERSIONS_PAGE` | no |  | Zero-based page of the version list to return in `available_versions`. The list is channel-scoped and ordered most-recent-first; page 0 is the newest `versions_per_page` releases. `versions_total` reports the full count so callers can drive a pager. Omit → page 0. |
| `--versions-per-page` | `VERSIONS_PER_PAGE` | no |  | Page size for the version list (default 20, capped at 100 — the GitHub listing window). Omit → 20. |
| `--view` | `channels` | no |  | `channels` returns only the set of selectable channels (in `channels`) plus the host's current channel/version — skips the GitHub version listing entirely. Cheap, cacheable, no network. Ignored if a mutating arg is also present. |
| `--hostname` | `HOSTNAME` | no |  | Change this host's OS hostname. Also updates `host.display_name` setting. |
| `--fqdn` | `FQDN` | no |  | Set the host's FQDN setting (no DNS write — UI/peer-display only). |
| `--local-login` | `true \| false` | no |  | Toggle local (loopback) operator login on THIS host. `true` (default when unset) accepts `orca sessions create`/MCP/REST login over loopback; `false` refuses it so only browser/remote signin remains. Per-instance security control — disabling it on a host with no browser signin path can lock you out, so re-enable requires an existing session. |
| `--lan-v4` | `LAN_V4` | no |  | Manual LAN IPv4 override. |
| `--lan-v6` | `LAN_V6` | no |  | Manual LAN IPv6 override. |
| `--tailscale-v4` | `TAILSCALE_V4` | no |  | Manual Tailscale IPv4 override. |
| `--tailscale-v6` | `TAILSCALE_V6` | no |  | Manual Tailscale IPv6 override. |
| `--host-action` | `os-packages \| refresh-host \| clear-dev-source...` | no |  | THIS-system maintenance actions to run. Repeat the flag to combine them. |
| `--daemon` | `DAEMON` | no |  | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). |
| `--component` | `orca \| web` | no |  | What to update; the orca binary and host when omitted. |
| `--web-path` | `WEB_PATH` | no |  | `component=web`: the exact route path to give an owner, e.g. `/`. |
| `--web-owner` | `WEB_OWNER` | no |  | `component=web`: the provider to serve `webPath`. |
| `--action` | `enable-cap \| disable-cap \| recheck-cap \| set-retention` | no |  | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry; `set_retention` writes retention knobs. |
| `--name` | `NAME` | no |  | Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`). |
| `--reason` | `REASON` | no |  | Operator-visible reason for `disable_cap`. |
| `--retention-peer` | `PEER` | no |  | Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`. |
| `--days` | `DAYS` | no |  | Age cap in days. Pass to set, omit to leave unchanged. |
| `--max-mb` | `MAX_MB` | no |  | Size cap in megabytes. Pass to set, omit to leave unchanged. |
| `--max-rows` | `MAX_ROWS` | no |  | Row count cap. Pass to set, omit to leave unchanged. |
| `--scheduler-runs-per-job` | `SCHEDULER_RUNS_PER_JOB` | no |  | Instance-global: rows kept per job in `scheduler_runs`. Only valid on the global view (omit `peer`); must be positive. Omit to leave unchanged. |
| `--session-events-days` | `SESSION_EVENTS_DAYS` | no |  | Instance-global: `session_events` retention window in days. Only valid on the global view (omit `peer`). Omit to leave unchanged. |
| `--unset` | `flag` | no | `false` | When true, REMOVE any override and fall back to the global / built-in default. Mutually exclusive with the value args. |

## `orca systems wake`

Manage wake

### `orca systems wake create`

Record one of the wake of systems by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca systems watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--health` | `HEALTH` | no |  |  |
| `--state` | `STATE` | no |  |  |
| `--sort` | `label` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca systems accept create --id <ID> --code <CODE>
```
