# `orca system`

Manage system

## `orca system build`

Build a distributable package (deb/rpm/apk/PKGBUILD/pkg/homebrew) from the current orca binary. Format auto-detected from host OS when not provided. Postinst scripts delegate to `system install --service-user orca` (which absorbed the old `system.bootstrap` + supervisor-install responsibilities).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--format` | `deb \| rpm \| apk \| pkgbuild \| pkg \| homebrew \| plg` | no |  | Package format: deb / rpm / apk / pkgbuild / pkg / homebrew. Auto-detected when omitted. |
| `--out-dir` | `OUT_DIR` | no | `.` | Write the finished package into this directory. |
| `--binary` | `BINARY` | no |  | Binary to package (default: running executable). |
| `--arch` | `ARCH` | no |  | CPU architecture override for cross-compiled binaries (x86_64 or aarch64). |
| `--maintainer` | `MAINTAINER` | no | `Orca <noreply@orca.local>` | Maintainer string embedded in deb/rpm package metadata. |
| `--codesign-identity` | `CODESIGN_IDENTITY` | no |  | macOS Developer ID Application identity for codesign (binary signing). |
| `--pkg-sign-identity` | `PKG_SIGN_IDENTITY` | no |  | macOS Developer ID Installer identity for productsign (.pkg signing). |
| `--plg-url` | `PLG_URL` | no |  | `.plg` only — URL where the published `.plg` file itself will live (Unraid uses this to check for plugin updates). Defaults to the github-releases convention for this version. |
| `--plg-binary-url` | `PLG_BINARY_URL` | no |  | `.plg` only — URL where the binary payload will live. Defaults to the github-releases convention for the current arch. |

## `orca system certs`

Manage certs

### `orca system certs list`

Mesh cert inventory + trust/secrets status for the host this runs on. Pure filesystem read of the PKI dir, plus the DB-backed `secure` flag layered on top.

## `orca system cron`

Manage cron

### `orca system cron diff`

Preview a crontab edit: the before/after text and diff, plus the `expectedCurrent` hash to hand to `system.cron.update`. Changes nothing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--user` | `USER` | yes |  | Login name whose crontab to edit. |
| `--action` | `enable \| disable \| add \| remove` | no |  | Edit to make: `enable`, `disable`, `add` or `remove`. |
| `--line` | `LINE` | no |  | `enable`/`disable`/`remove`: select the job on this 1-based line. |
| `--command` | `COMMAND` | no |  | `enable`/`disable`/`remove`: select the job whose command is exactly this. `add`: the command to run. |
| `--schedule` | `SCHEDULE` | no |  | `add`: five time fields or an `@keyword`. |
| `--marker` | `MARKER` | no |  | `disable`: comment line written above the disabled job. |
| `--expected-current` | `EXPECTED_CURRENT` | no |  | `update`: hash from `system.cron.list`/`diff`; the edit is refused if the live crontab no longer matches it. |

### `orca system cron list`

Read a user's crontab on this host.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--user` | `USER` | yes |  | Login name whose crontab to read. |

### `orca system cron update`

Edit a user's crontab: enable, disable, add or remove a job. Requires `expectedCurrent` (from `system.cron.list`/`diff`) and refuses if the crontab changed since. Installs via `crontab -`, reads it back, and reinstalls the previous crontab if the read-back differs. Users other than the daemon's own must be listed in `/etc/orca/cron-users`; root never is.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--user` | `USER` | yes |  | Login name whose crontab to edit. |
| `--action` | `enable \| disable \| add \| remove` | no |  | Edit to make: `enable`, `disable`, `add` or `remove`. |
| `--line` | `LINE` | no |  | `enable`/`disable`/`remove`: select the job on this 1-based line. |
| `--command` | `COMMAND` | no |  | `enable`/`disable`/`remove`: select the job whose command is exactly this. `add`: the command to run. |
| `--schedule` | `SCHEDULE` | no |  | `add`: five time fields or an `@keyword`. |
| `--marker` | `MARKER` | no |  | `disable`: comment line written above the disabled job. |
| `--expected-current` | `EXPECTED_CURRENT` | no |  | `update`: hash from `system.cron.list`/`diff`; the edit is refused if the live crontab no longer matches it. |

## `orca system detail`

Snapshot of orca's installation and state. `view=summary` (default) reports the lean install/state/config snapshot: binary, vault dir, PKI init, each agent host's setup, plus runtime/daemon state and lean topology facts. `view=capabilities` / `view=retention` surface the host capability registry and retention policy. Lean, peer-dispatchable host liveness now lives on its own verb `system.health`. The fat host snapshot (hardware/process/ interfaces/history) and SVG chart projections live on `system.info.detail`; the paginated logs stay on `workloads.logs.list` and metrics on `system.history`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--view` | `summary \| capabilities \| retention` | no | `summary` | Which facet to report. Defaults to `summary`. |
| `--id` | `ID` | no |  | Report on ONE system, by its id (the stable `machineId` UUID). Omit to report on this system. |

## `orca system disk_usage`

Report the largest entries under a path, sorted by size.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--path` | `PATH` | no |  | Defaults to the home directory. |
| `--limit` | `LIMIT` | no |  |  |
| `--max-secs` | `MAX_SECS` | no |  |  |

## `orca system health`

Host liveness/reachability probe. Reports whether the orca daemon is up on this host plus its identity (machine_id), display name, version, and daemon runtime snapshot — the reframed, first-class replacement for the retired user-facing ping verb. Cheap: local daemon state only for one system. `orca system health` reports on EVERY system in the mesh; `--id <id>` reports on one. The caller names the system it is asking ABOUT — it never selects a host to run on, and orca resolves the id to a route internally (#647).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | no |  | Report on ONE system, by its id (the stable `machineId` UUID). Omit to report on EVERY system in the mesh. |

## `orca system history`

Read a cursor-paginated window of the host's `system` metric history.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max samples to return (clamped to [1, 5000]; default 200). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor` (a `ts_ms` upper bound). Omit for the newest window; pass back to page older. |
| `--since` | `SINCE` | no |  | Lower bound: only samples at/after this unix-seconds time. Omit for the beginning of retained history. |

## `orca system info`

Manage info

### `orca system info claims`

Manage claims

#### `orca system info claims list`

Cursor-paginated list of the topology claims this host reports — the one list on the fat host snapshot that grows with hosted VMs/containers. Mirrors `system.list` / `containers.list`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page. Clamped to `[1, 200]`; defaults to 50. |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

### `orca system info detail`

Fat host snapshot for one host: OS, hardware, per-process CPU, network interfaces, GPUs, filesystem capacity, and the metrics history ring. Pass `chartWidth`+`chartHeight` to additionally get SVG-projected metric charts. On-demand and peer-dispatchable — never embedded in the mesh roster.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--chart-width` | `CHART_WIDTH` | no |  | SVG-space width to project the chart series against. Supply with `chartHeight` to have the response fill its `charts` section. |
| `--chart-height` | `CHART_HEIGHT` | no |  | SVG-space height to project the chart series against. Requires `chartWidth`. |
| `--chart-points` | `CHART_POINTS` | no |  | Tail length of history to project into the chart series. Defaults to ≈1h of samples. Only consulted when charts are requested. |

## `orca system install`

Create/install orca on this host (`action=install`). Always wires the user-level install (binary, PKI, and every registered agent host). When `service_user` is set, also bootstraps a system service user with SSH access — replaces the former separate `system.bootstrap` tool. `local_only`: an install is a host-local action, never peer-dispatchable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `install` | no | `install` | Which create action to run. Defaults to `install`. |
| `--service-user` | `SERVICE_USER` | no |  | Service user name. When set, also runs the service-user bootstrap (`useradd`, group membership, linger, optional SSH key). Linux-only; no-op on macOS. |
| `--home-dir` | `HOME_DIR` | no |  | Home directory for the service user (default: `/var/lib/orca`). Ignored when `service_user` is unset. |
| `--admin-pubkey` | `ADMIN_PUBKEY` | no |  | SSH pubkey to append to the service user's `authorized_keys`. Ignored when `service_user` is unset. |
| `--port` | `PORT` | no |  | HTTP port the daemon supervisor should bind. Defaults to the workspace-wide `APP_REST_HTTP_PORT`. |

## `orca system join`

Establish mesh membership. `action` selects the pairing path: - `join` — dial the inviter DIRECTLY over the bootstrap channel (no mDNS required) and accept in one call (needs `addr` + `token`, optional `port`). - `offer` — push a membership offer to a joiner discovered via mDNS (needs `addr`, optional `port`); returns a pairing code to show the operator. - `accept` — complete an out-of-band offer by its 6-char code (needs `code`).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `join \| offer \| accept` | no | `join` | `join` (default), `offer`, or `accept`. |
| `--addr` | `ADDR` | no |  | (join/offer) Address to dial: host or `host:port`. |
| `--port` | `PORT` | no |  | (join/offer) Override the mesh port. Defaults to `APP_PLUGIN_PORT`. |
| `--code` | `CODE` | no |  | (accept) 6-char pairing code printed on the inviter's CLI. |
| `--token` | `TOKEN` | no |  | (join) Single-use join token issued by `system.mesh.update --action join_token` on the inviter. |
| `--id` | `ID` | no |  | (join/offer) Candidate id from `system.list --snapshot`. With `addr`, the two must name the same candidate. |

## `orca system list`

Unified systems roster: joined members + in-flight handshakes + mDNS-discovered candidates, each row tagged by `state`. A "peer" is just another system, so this is `system.list` — the canonical roster of systems (local + remote), replacing the old `system.list`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `--snapshot` | `flag` | no |  | Return the pre-classified `snapshot` rollup (members + candidates + stale + inbound offers + clusters) instead of the thin paged roster. |
| `--instances` | `flag` | no |  | Return the fully-shaped `MeshInstance` roster for the systems UI instead of the thin paged roster. Wins over `snapshot` when both are set. |

## `orca system mesh`

Manage mesh

### `orca system mesh delete`

Remove mesh membership. `action` selects the target: - `kick` — evict a paired peer: best-effort notify, then drop its `mesh_peers` rows (needs `id`). Default. - `leave` — voluntary self exit: notify every paired peer, then drop all `mesh_peers` rows on this host. LOCAL-ONLY: rejected for remote callers by the mesh listener. - `forget` — hard-delete a stale/orphan `peer_id` here AND fan a one-way forget notice to every live member (needs `id`).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `kick \| leave \| forget` | no | `kick` | `kick` (default), `leave`, or `forget`. |
| `--id` | `ID` | no |  | (kick/forget) System to remove. Accepts an id of any UUID version so rows from before UUIDv7 can still be removed. |
| `--stored-id` | `STORED_ID` | no |  | (forget) A stored id spelled exactly as its row holds it — uppercase, braced, or URN — for a row whose id is not canonical. Use instead of `id`. |

### `orca system mesh neighbour`

Manage neighbour

#### `orca system mesh neighbour list`

orca instances this host sees over mDNS that are not in its mesh: unjoined instances (offer an invite) and members of foreign meshes (shown only, never joined). Foreign meshes are keyed by mesh_id + mesh_fp, never by name.

### `orca system mesh tier`

Manage tier

#### `orca system mesh tier update`

Change the member tier on this host. `action` selects the operation: - `promote` — promote member `id` to secure with a mesh-CA-signed grant; run on a secure member that holds the mesh CA key. Default. - `demote` — demote this member to insecure; with `id`, revoke member `id` in the secure registry so it is excluded from CA rotations.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `promote \| demote` | no | `promote` | `promote` (default) or `demote`. |
| `--id` | `ID` | no |  | (promote, demote) Target system. Omit to demote this member. |

### `orca system mesh update`

Mutate mesh membership state on this host (or a `--peer` target). `action` selects the operation: - `settings` — read this member's tier, or accept a promotion grant (`secure=true` + `grant`). Default. - `sync` — force a one-shot replication tick (optional `peer` source filter). - `recover` — clear a stale `departed_at` flag on THIS host (needs `peer_id`). LOCAL-ONLY: rejected for remote callers by the mesh listener. - `cancel_offer` — clear stuck outbound pairing offer(s) for `addr` or `id`. - `unpin` — drop this host's identity pin for `peer_id`, so it is accepted again with a cert that carries no identity name. - `join_token` — issue a single-use, short-lived join token.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `settings \| sync \| recover \| cancel-offer \| unpin \| join-token \| rejoin \| require-bound` | no | `settings` | `settings` (default), `sync`, `recover`, `cancel_offer`, `unpin`, `join_token`, `rejoin`, or `require_bound`. |
| `--secure` | `true \| false` | no |  | (settings) `true` accepts a mesh-CA-signed `grant` and makes this member secure (see `system.mesh.tier.update --action promote`); `None` reads the current tier. Demote with `system.mesh.tier.update --action demote`. |
| `--id` | `ID` | no |  | (recover/unpin/cancel_offer) Target system. |
| `--peer` | `PEER` | no |  | (sync) Optional source-peer filter (hostname / peer_id / addr). |
| `--addr` | `ADDR` | no |  | (cancel_offer) Joiner address whose outbound offer(s) to clear; use `id` when several joiners share it. (rejoin) Address of the CA holder that issued `token`. |
| `--token` | `TOKEN` | no |  | (rejoin) Join token from `action=join_token` on a CA holder. |

## `orca system power`

Manage power

### `orca system power arm`

Arm wake-on-LAN for magic packets only on this system's wired interfaces, so no other traffic can wake it, and persist the mode through NetworkManager when it manages the link or a systemd `.link` file when it does not.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--iface` | `IFACE` | no |  | Only this interface. Default: every wired interface. |

### `orca system power config`

Manage config

#### `orca system power config upsert`

Replace the power policy at one scope. Setting `sleepAfterIdleSecs` is the opt-in to automatic sleep: once the person at the machine and orca's own work have both been idle that long, the system tells the mesh it is going and suspends. `wakeFor` lets other members wake it for the named work and is announced with every sleep.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--scope` | `SCOPE` | no |  | `fleet`, `class:<name>` or `member:<id>`; the most specific scope wins. Defaults to this member. |
| `--sleep-after-idle-secs` | `SLEEP_AFTER_IDLE_SECS` | no |  | Suspend this system once its user and orca have both been idle this long. Absent inherits the broader scope; 0 never sleeps. Default: never. |
| `--wake-for` | `WAKE_FOR...` | no |  | Work another member may wake this system for while it sleeps, e.g. `model`. Absent inherits the broader scope; empty wakes for nothing. Default: nothing. |
| `--wake-wait-secs` | `WAKE_WAIT_SECS` | no |  | How long this member waits for a system it woke to say it is awake. Default: 90. |
| `--model-ports` | `MODEL_PORTS...` | no |  | Ports this system serves models on. Other members send model requests only to these. Absent inherits the broader scope. Default: none. |

### `orca system power forget_asleep`

Stop treating a system as asleep on this member, so it is contacted again. For a member that went away without announcing it woke.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  | The system to stop treating as asleep. |

### `orca system power inspect`

Why this host (or a peer via `--peer`) will or will not sleep: kernel sleep modes, ACPI and per-device wake sources, wired NIC Wake-on, logind inhibitors and idle settings, and recent suspend/resume events.

### `orca system power sleep`

Tell every member this system is going to sleep, then suspend it. Members send it nothing until it wakes.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--force` | `flag` | no |  | Sleep even when no member could wake this system. |

### `orca system power status`

This system's wake-on-LAN modes and the members it sees asleep.

### `orca system power wake`

Wake a sleeping system with a magic packet broadcast on this member's LAN, to the MACs that system recorded as armed when it last went to sleep. Run it on a member on the same LAN; `--peer` picks one.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  | The system to wake. |

## `orca system profile`

Toggle heap profiling for a plugin. Takes effect on the plugin's next spawn.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<PLUGIN>` | `PLUGIN` | yes |  | Plugin to profile (its `target_software`, e.g. `docker`). |
| `--off` | `flag` | no |  | Turn profiling OFF for the plugin instead of on. The plugin runs stock again after its next respawn. |

## `orca system refusal_detail`

Read or set whether refusals on this host include their reason. Off by default and only possible in a development build; the reason always goes to the audit log.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--enabled` | `true \| false` | no |  | Turn refusal detail on (`true`) or off (`false`). Omit to read the current setting. |

## `orca system remediation.get`

Report this host's self-heal remediation policy. Defaults to `notify` when the operator has not set one.

## `orca system remediation.set`

Set this host's self-heal remediation policy. Governs whether orca's self-healing controllers act automatically, propose the action for approval, or stay silent.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--policy` | `auto_fix \| auto_fix_notify \| notify \| disabled` | yes |  | New remediation policy for this host. |

## `orca system serve_release`

Serve a release asset from GitHub on behalf of a peer that lacks the `github_token` secret. Resolves the token locally, downloads the asset for the requested `target`, verifies sha256 against the release checksum blob, and returns the bytes base64-encoded.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--target` | `TARGET` | yes |  | Rust target triple of the requester (e.g. `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`). The holder may be on a different arch, so the caller MUST specify the asset they need. |
| `--channel` | `CHANNEL` | no |  | Channel the requester wants the latest of (`stable` \| `rc`). Required when `version` is omitted; ignored when `version` is present. |

## `orca system service.restart`

Restart a service this host's init system manages.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | Service name as the init system spells it (e.g. `act_runner`). |

## `orca system telemetry`

Manage telemetry

### `orca system telemetry list`

Per-host snapshot timeseries, newest-first. Latest snapshot is already on `system.list` (each member row enriches its `system` field from the same `host_status` table), so this verb is the timeseries tail behind it.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | no |  | Read ONE system's telemetry, by its id (the stable `machineId` UUID). Omit for this system. |
| `--since-unix` | `SINCE_UNIX` | no |  | Return only rows with `snapshot_at_unix > since_unix`. Omit for the full retained history (capped in storage). |
| `--limit` | `LIMIT` | no |  | Maximum rows to return. Defaults to 256 — a day at 1/min with room to spare; pass lower for sparkline-style queries. |

## `orca system topology`

READ-ONLY. The canonical fleet topology: the deduped cluster → systems → guests tree. Every system (orca peer) is a node; each non-peer entity it runs (VM/LXC/container/stack) is attributed ONCE to the system it runs on (`runs_on`), deduped across every system that reported it — so a Proxmox cluster's guests, which every cluster member reports, appear once under their owning node instead of duplicated under each reporter. This replaces the retired naive `mesh.topology`, which projected each reporter's claims verbatim (double-counting cluster guests). A system is reached locally or over its route; "where" is resolved internally, never selected by the caller. The tree includes every node's routes and endpoint host IPs; provider labels whose name or value looks secret are returned as `<redacted>`. Plugins may call it through `tool.call` on behalf of the invoking user.

## `orca system uninstall`

Delete orca state on this host. `action=remove` (default) uninstalls: removes binary, what each agent host set up, AND the daemon supervisor unit (launchd / systemd / openrc / unraid) — absorbed the former `system.daemon.uninstall`. `action=kill` reaps stale orca runtime processes (was `system.kill`). `local_only`: both act on host-local processes/state and are never peer-dispatchable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `remove \| kill` | no | `remove` | Which delete action to run. Defaults to `remove` (full uninstall). |

## `orca system update`

The single system-update tool. Covers orca binary updates, host identity (hostname/fqdn/addressing), and OS package upgrades. Fires by default — omit every arg to apply the channel-latest update; pass `dryRun`/`--dry-run` for a read-only preview instead.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no |  | The system to update. Omit to update them ALL — every joined system's daemon, then every installed plugin on every one. Pass a system id to update exactly that one; orca resolves it and routes there itself, so this names the RESOURCE and is never a host selector (#647). |
| `--fleet-option` | `prerelease \| break-lock \| daemons-only...` | no |  | Fleet scope only: roll modifiers. Repeat the flag to combine them. |
| `--channel` | `CHANNEL` | no |  | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `--dev-source` | `DEV_SOURCE` | no |  | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
| `--release-source` | `RELEASE_SOURCE` | no |  | Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `system.update` to roll. |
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
| `--daemon` | `DAEMON` | no |  | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). Was the `system.daemon.{stop,park,reclaim}` family. |
| `--action` | `enable-cap \| disable-cap \| recheck-cap \| set-retention` | no |  | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry (was `system.capability_{enable,disable,recheck}`); `set_retention` writes retention knobs (was `system.retention_set`). |
| `--name` | `NAME` | no |  | Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`). |
| `--reason` | `REASON` | no |  | Operator-visible reason for `disable_cap`. |
| `--retention-peer` | `PEER` | no |  | Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`. |
| `--days` | `DAYS` | no |  | Age cap in days. Pass to set, omit to leave unchanged. |
| `--max-mb` | `MAX_MB` | no |  | Size cap in megabytes. Pass to set, omit to leave unchanged. |
| `--max-rows` | `MAX_ROWS` | no |  | Row count cap. Pass to set, omit to leave unchanged. |
| `--scheduler-runs-per-job` | `SCHEDULER_RUNS_PER_JOB` | no |  | Instance-global: rows kept per job in `scheduler_runs`. Only valid on the global view (omit `peer`); must be positive. Omit to leave unchanged. |
| `--session-events-days` | `SESSION_EVENTS_DAYS` | no |  | Instance-global: `session_events` retention window in days. Only valid on the global view (omit `peer`). Omit to leave unchanged. |
| `--unset` | `flag` | no | `false` | When true, REMOVE any override and fall back to the global / built-in default. Mutually exclusive with the value args. |

## `orca system update.pin.clear`

Release a pin set by `system.update.pin.set`, fleet-wide or for one system, so unpinned rolls and auto-update reach it again.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no |  | System whose pin to clear. Omit to clear the fleet-wide pin. |

## `orca system update.pin.list`

List the active version pins: the fleet-wide pin, if any, and every per-system pin.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--search` | `SEARCH` | no |  | Only pins whose scope or version contains this text. |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca system update.pin.set`

Hold a system, or the whole fleet, at one version. A pinned system is skipped by auto-update and by unpinned rolls, and `system.update --id` refuses it until the pin is cleared or `--version` is passed. The pin is replicated to every system.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no |  | System to pin. Omit to pin every system, replicated fleet-wide. |

## `orca system update.status`

Report the outcome of the most recent fleet roll on this host.

## Example

```sh
orca system build
```
