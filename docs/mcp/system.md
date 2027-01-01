# system

## `system.build`

Build a distributable package (deb/rpm/apk/PKGBUILD/pkg/homebrew) from the current orca binary. Format auto-detected from host OS when not provided. Postinst scripts delegate to `system install --service-user orca` (which absorbed the old `system.bootstrap` + supervisor-install responsibilities).

REST: `POST /api/v1/system.build` (`systemBuild`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `arch` | `string or null` | no | CPU architecture override for cross-compiled binaries (x86_64 or aarch64). |
| `binary` | `string or null` | no | Binary to package (default: running executable). |
| `codesignIdentity` | `string or null` | no | macOS Developer ID Application identity for codesign (binary signing). |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `format` | `PackageFormat or null` | no | Package format: deb / rpm / apk / pkgbuild / pkg / homebrew. Auto-detected when omitted. One of: `deb`, `rpm`, `apk`, `pkgbuild`, `pkg`, `homebrew`, `plg`. |
| `maintainer` | `string` | no | Maintainer string embedded in deb/rpm package metadata. |
| `outDir` | `string` | no | Write the finished package into this directory. |
| `pkgSignIdentity` | `string or null` | no | macOS Developer ID Installer identity for productsign (.pkg signing). |
| `plgBinaryUrl` | `string or null` | no | `.plg` only — URL where the binary payload will live. Defaults to the github-releases convention for the current arch. |
| `plgUrl` | `string or null` | no | `.plg` only — URL where the published `.plg` file itself will live (Unraid uses this to check for plugin updates). Defaults to the github-releases convention for this version. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `arch` | `string` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `format` | `PackageFormat` | no | One of: `deb`, `rpm`, `apk`, `pkgbuild`, `pkg`, `homebrew`, `plg`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `outDir` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `version` | `string` | no |  |

## `system.detail`

Snapshot of orca's installation and state. `view=summary` (default) reports the lean install/state/config snapshot: binary, vault dir, PKI init, each agent host's setup, plus runtime/daemon state and lean topology facts. `view=capabilities` / `view=retention` surface the host capability registry and retention policy. Lean, peer-dispatchable host liveness now lives on its own verb `system.health`. The fat host snapshot (hardware/process/ interfaces/history) and SVG chart projections live on `system.info.detail`; the paginated logs stay on `workloads.logs.list` and metrics on `system.history`.

REST: `POST /api/v1/system.detail` (`systemDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Report on ONE system, by its id (the stable `machineId` UUID). Omit to report on this system. The system is the RESOURCE, never a host selector: this names the thing being asked about and orca resolves it to a route internally, the same way `system.health --id` does. A caller never says *where* to run (#647). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `view` | `SystemDetailView` | no | Which facet to report. Defaults to `summary`. One of: `summary`, `capabilities`, `retention`. |

### Output (`SystemStatusReport or CapabilityListOutput or RetentionListOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `age_ms` | `integer or null` | no | Milliseconds since this report was collected. |
| `agent_hosts` | `AgentHostStatus[]` | no |  |
| `alerts` | `integer (uint32)` | no | Active user-audience notifications on this system. |
| `binary` | `BinaryStatus` | no |  |
| `capabilities` | `CapabilityRow[]` | no |  |
| `channel` | `string or null` | no | Release channel marker (`stable` \| `beta`). `None` when no channel marker has been written. (Legacy `rc`/`prerelease` markers read as `beta`; a legacy `dev` marker reads as `stable`.) |
| `channels` | `HostChannel[]` | no | Every addressing channel for this host (LAN, Tailscale, manual overrides, etc.). Was `system.host.detail.channels`. |
| `daemon` | `any` | no |  |
| `diagnostic` | `DoctorEntry[]` | no | Doctor entries (ok/warn/error) covering vault, agents, logs dir, memory root, and auth config. Was a standalone `system.diagnostic` tool; folded in here per the flat-namespace consolidation. |
| `disk` | `DiskPressure or null` | no | Fullest local volume with its tone under this system's own `disk.guard` free-space thresholds. |
| `display_name` | `string` | no | Operator-visible host name (from the `display_name` addressing channel, falling back to OS `hostname`). |
| `frontend` | `string` | no | "embedded" when this binary was built with the `ui` feature on, "disabled" otherwise. |
| `is_local` | `boolean` | no | True when the system answering is the one the caller is connected to; false when the report was fetched from another system over the mesh. |
| `machine_id` | `string` | no | Stable machine identifier persisted to `~/.orca/machine_id`. |
| `mode` | `string or null` | no | Daemon operating mode: "daemon" \| "parked" \| "dev". `None` when the state file is absent (binary not running as the registered daemon). |
| `pinned_to` | `string or null` | no | Active version pin if any (`orca system update pin set`). |
| `pki` | `PkiStatus` | no |  |
| `rows` | `RetentionView[]` | no | A single row with `peerId=None` representing the (single-host) global retention policy. The list shape is kept for wire compatibility; there are no per-peer rows anymore — host_status is local-only. |
| `stale` | `boolean` | no | True when this report was served from cache past its freshness window; a refresh is already running. |
| `storage` | `any` | no |  |
| `target` | `string` | no | Build target triple of this binary (e.g. `aarch64-apple-darwin`). |
| `topology` | `any` | no |  |
| `vault` | `VaultStatus` | no |  |
| `version` | `string` | no | Orca version from `utils::build_info::version()`. |

## `system.disk_usage`

Report the largest entries under a path, sorted by size.

REST: `POST /api/v1/system.disk_usage` (`systemDiskUsage`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `limit` | `integer or null` | no |  |
| `maxSecs` | `integer or null` | no |  |
| `path` | `string or null` | no | Defaults to the home directory. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `entries` | `DiskUsageEntry[]` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `filesystemAvailableBytes` | `integer or null` | no |  |
| `filesystemTotalBytes` | `integer or null` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `path` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `truncated` | `boolean` | no | Set when the time budget cut the scan short; affected sizes are a lower bound. |

## `system.health`

Host liveness/reachability probe. Reports whether the orca daemon is up on this host plus its identity (machine_id), display name, version, and daemon runtime snapshot — the reframed, first-class replacement for the retired user-facing ping verb. Cheap: local daemon state only for one system. `orca system health` reports on EVERY system in the mesh; `--id <id>` reports on one. The caller names the system it is asking ABOUT — it never selects a host to run on, and orca resolves the id to a route internally (#647).

REST: `POST /api/v1/system.health` (`systemHealth`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Report on ONE system, by its id (the stable `machineId` UUID). Omit to report on EVERY system in the mesh. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`MeshHealthReport or HealthReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `checkedAtMs` | `integer (int64)` | no | Unix epoch milliseconds this probe was taken. |
| `daemon` | `any` | no |  |
| `disk` | `DiskHealth or null` | no | Headroom of the filesystem hosting `~/.orca`. `None` when the probe fails or no mount matches — a disk probe error never fails the health call, and older decoders ignore the field. |
| `displayName` | `string` | no | Operator-visible host name (display_name channel, falling back to OS hostname). |
| `healthy` | `boolean` | no | True when the orca daemon is running on this host. |
| `latency` | `DaemonLatency or null` | no | Request latency, database lock wait, and plugin restarts measured by this daemon. `None` from systems that do not measure it. |
| `machineId` | `string` | no | Stable machine identifier persisted to `~/.orca/machine_id`. |
| `remedies` | `Remedy[]` | no | What on this system needs attention, and the fixes. |
| `systems` | `MeshHealthRow[]` | no |  |
| `version` | `string` | no | Orca version from `utils::build_info::version()`. |

## `system.history`

Read a cursor-paginated window of the host's `system` metric history.

REST: `POST /api/v1/system.history` (`systemHistory`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `integer or null` | no | Opaque cursor from a previous page's `nextCursor` (a `ts_ms` upper bound). Omit for the newest window; pass back to page older. |
| `limit` | `integer or null` | no | Max samples to return (clamped to [1, 5000]; default 200). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `since` | `integer or null` | no | Lower bound: only samples at/after this unix-seconds time. Omit for the beginning of retained history. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `integer or null` | no | Cursor for the next (older) page, or `None` when the window is exhausted. Pass back as `cursor`. |
| `points` | `SystemHistoryPoint[]` | yes | Samples, newest-first. |

## `system.install`

Create/install orca on this host (`action=install`). Always wires the user-level install (binary, PKI, and every registered agent host). When `service_user` is set, also bootstraps a system service user with SSH access — replaces the former separate `system.bootstrap` tool. `local_only`: an install is a host-local action, never peer-dispatchable.

REST: `POST /api/v1/system.install` (`systemInstall`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SystemCreateAction` | no | Which create action to run. Defaults to `install`. One of: `install`. |
| `adminPubkey` | `string or null` | no | SSH pubkey to append to the service user's `authorized_keys`. Ignored when `service_user` is unset. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `homeDir` | `string or null` | no | Home directory for the service user (default: `/var/lib/orca`). Ignored when `service_user` is unset. |
| `port` | `integer or null` | no | HTTP port the daemon supervisor should bind. Defaults to the workspace-wide `APP_REST_HTTP_PORT`. |
| `serviceUser` | `string or null` | no | Service user name. When set, also runs the service-user bootstrap (`useradd`, group membership, linger, optional SSH key). Linux-only; no-op on macOS. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `done` | `string[]` | no |  |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `errors` | `string[]` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `skipped` | `string[]` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.join`

Establish mesh membership. `action` selects the pairing path: - `join` — dial the inviter DIRECTLY over the bootstrap channel (no mDNS required) and accept in one call (needs `addr` + `token`, optional `port`). - `offer` — push a membership offer to a joiner discovered via mDNS (needs `addr`, optional `port`); returns a pairing code to show the operator. - `accept` — complete an out-of-band offer by its 6-char code (needs `code`).

REST: `POST /api/v1/system.join` (`systemJoin`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `MeshCreateAction` | no | `join` (default), `offer`, or `accept`. One of: `join`, `offer`, `accept`. |
| `addr` | `string or null` | no | (join/offer) Address to dial: host or `host:port`. |
| `code` | `string or null` | no | (accept) 6-char pairing code printed on the inviter's CLI. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | (join/offer) Candidate id from `system.list --snapshot`. With `addr`, the two must name the same candidate. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `port` | `integer or null` | no | (join/offer) Override the mesh port. Defaults to `APP_PLUGIN_PORT`. |
| `token` | `string or null` | no | (join) Single-use join token issued by `system.mesh.update --action join_token` on the inviter. |

### Output (`MeshAcceptOutput or MeshOfferOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `code` | `string` | no | Pairing code minted for this offer; show to the operator so they can run `system.join --action accept` on the joiner side. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAt` | `integer (int64)` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `inviterAddr` | `string` | no |  |
| `inviterHostname` | `string` | no |  |
| `inviterPeerId` | `string` | no |  |
| `inviterPort` | `integer (uint16)` | no |  |
| `joinerAddr` | `string` | no |  |
| `joinerHostname` | `string` | no |  |
| `joinerPort` | `integer (uint16)` | no |  |
| `joinerPubkeyFp` | `string` | no |  |
| `meshId` | `string` | no |  |
| `offerId` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `secure` | `boolean` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.list`

Unified systems roster: joined members + in-flight handshakes + mDNS-discovered candidates, each row tagged by `state`. A "peer" is just another system, so this is `system.list` — the canonical roster of systems (local + remote), replacing the old `system.list`.

REST: `POST /api/v1/system.list` (`systemList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `instances` | `boolean` | no | Return the fully-shaped `MeshInstance` roster for the systems UI instead of the thin paged roster. Wins over `snapshot` when both are set. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `snapshot` | `boolean` | no | Return the pre-classified `snapshot` rollup (members + candidates + stale + inbound offers + clusters) instead of the thin paged roster. |

### Output (`MeshSnapshotOutput or MeshInstancesOutput or MeshListOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `candidates` | `MeshCandidate[]` | no | mDNS-discovered, unclaimed, not a self-echo, not already paired. |
| `cluster_membership` | `map<string, string>` | no | `peer_id` → cluster name for every joined peer matched to a cluster via IP-first then hostname. Only matches included. |
| `clusters` | `ClusterEntry[]` | no | Plugin-neutral cluster roster (proxmox today; others later). |
| `inbound_offers` | `MeshInboundOffer[]` | no | Handshaking offers whose `expires_at` is still in the future. |
| `members` | `MeshMember[]` | no | Same shape as `system.list.members` — the UI reuses the existing type. |
| `mesh` | `MeshIdentity or null` | no | The answering member's mesh identity; members without a valid mesh id adopt it when the mesh_fp matches theirs. |
| `next_cursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `snapshot_at` | `integer or null` | no | Unix seconds when the answering member last read this roster from its store; rows are served from memory between refreshes. |
| `stale` | `MeshStaleRow[]` | no | Departed joined peers + discovered orphans + stale self-identities. |
| `total` | `integer or null` | no | Total rows across all pages. |

## `system.profile`

Toggle heap profiling for a plugin. Takes effect on the plugin's next spawn.

REST: `POST /api/v1/system.profile` (`systemProfile`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `off` | `boolean` | no | Turn profiling OFF for the plugin instead of on. The plugin runs stock again after its next respawn. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `plugin` | `string` | no | Plugin to profile (its `target_software`, e.g. `docker`). |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `enabled` | `boolean` | no | Whether instrumentation is now enabled for the plugin. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `plugin` | `string` | no | The plugin the flag was set for. |
| `profDir` | `string or null` | no | Directory heap-profile dumps land in once the plugin respawns with profiling active. `None` if no state dir could be resolved. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `recipe` | `string` | no | Human-readable next step + the `jeprof` collect/diff recipe. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `respawned` | `boolean` | no | Whether this call respawned the plugin. Currently always `false` — the operator restarts the plugin to activate (toggle+restart contract). |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.refusal_detail`

Read or set whether refusals on this host include their reason. Off by default and only possible in a development build; the reason always goes to the audit log.

REST: `POST /api/v1/system.refusal_detail` (`systemRefusalDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `enabled` | `boolean or null` | no | Turn refusal detail on (`true`) or off (`false`). Omit to read the current setting. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `enabled` | `boolean` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.remediation.get`

Report this host's self-heal remediation policy. Defaults to `notify` when the operator has not set one.

REST: `POST /api/v1/system.remediation.get` (`systemRemediationGet`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `policy` | `RemediationPolicy` | yes | Whether orca's self-healing controllers may act automatically on this host. Variants order from most to least autonomous. `Default` is `Notify` (via `#[default]`, so the derived impl satisfies the workspace `derivable_impls` lint rather than a hand-written `impl Default`). One of: `auto_fix`, `auto_fix_notify`, `notify`, `disabled`. |

## `system.remediation.set`

Set this host's self-heal remediation policy. Governs whether orca's self-healing controllers act automatically, propose the action for approval, or stay silent.

REST: `POST /api/v1/system.remediation.set` (`systemRemediationSet`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `policy` | `RemediationPolicy` | yes | New remediation policy for this host. One of: `auto_fix`, `auto_fix_notify`, `notify`, `disabled`. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `policy` | `RemediationPolicy` | no | Whether orca's self-healing controllers may act automatically on this host. Variants order from most to least autonomous. `Default` is `Notify` (via `#[default]`, so the derived impl satisfies the workspace `derivable_impls` lint rather than a hand-written `impl Default`). One of: `auto_fix`, `auto_fix_notify`, `notify`, `disabled`. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.serve_release`

Serve a release asset from GitHub on behalf of a peer that lacks the `github_token` secret. Resolves the token locally, downloads the asset for the requested `target`, verifies sha256 against the release checksum blob, and returns the bytes base64-encoded.

REST: `POST /api/v1/system.serve_release` (`systemServeRelease`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `channel` | `string or null` | no | Channel the requester wants the latest of (`stable` \| `rc`). Required when `version` is omitted; ignored when `version` is present. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `target` | `string` | yes | Rust target triple of the requester (e.g. `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`). The holder may be on a different arch, so the caller MUST specify the asset they need. |
| `version` | `string or null` | no | Release tag to fetch, with or without `v` prefix (e.g. `0.0.6-rc.15` or `v0.0.6-rc.15`). Optional — when omitted the holder resolves the channel's latest tag using its own GitHub token. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `asset_b64` | `string` | yes |  |
| `sha256` | `string` | yes |  |
| `version` | `string` | yes |  |

## `system.service.restart`

Restart a service this host's init system manages.

REST: `POST /api/v1/system.service.restart` (`systemServiceRestart`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | yes | Service name as the init system spells it (e.g. `act_runner`). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `error` | `string or null` | no | Why not, when `restarted` is false. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `init` | `string` | no | Service manager that ran the restart. |
| `inputs` | `any` | no |  |
| `name` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `restarted` | `boolean` | no |  |
| `risk` | `any` | no |  |
| `steps` | `string[]` | no | The commands actually run, in order — so the answer says what it did. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.topology`

READ-ONLY. The canonical fleet topology: the deduped cluster → systems → guests tree. Every system (orca peer) is a node; each non-peer entity it runs (VM/LXC/container/stack) is attributed ONCE to the system it runs on (`runs_on`), deduped across every system that reported it — so a Proxmox cluster's guests, which every cluster member reports, appear once under their owning node instead of duplicated under each reporter. This replaces the retired naive `mesh.topology`, which projected each reporter's claims verbatim (double-counting cluster guests). A system is reached locally or over its route; "where" is resolved internally, never selected by the caller. The tree includes every node's routes and endpoint host IPs; provider labels whose name or value looks secret are returned as `<redacted>`. Plugins may call it through `tool.call` on behalf of the invoking user.

REST: `POST /api/v1/system.topology` (`systemTopology`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `causes` | `Remedy[]` | no | Why the tree may be partial: each service-identity provider that has not answered, with its way out. |
| `clusters` | `InventoryCluster[]` | yes |  |

## `system.uninstall`

Delete orca state on this host. `action=remove` (default) uninstalls: removes binary, what each agent host set up, AND the daemon supervisor unit (launchd / systemd / openrc / unraid) — absorbed the former `system.daemon.uninstall`. `action=kill` reaps stale orca runtime processes (was `system.kill`). `local_only`: both act on host-local processes/state and are never peer-dispatchable.

REST: `POST /api/v1/system.uninstall` (`systemUninstall`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SystemDeleteAction` | no | Which delete action to run. Defaults to `remove` (full uninstall). One of: `remove`, `kill`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |

### Output (`InstallReport or SystemKillOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `done` | `string[]` | no |  |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `errors` | `string[]` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `killedPatterns` | `string[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `skipped` | `string[]` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.update`

The single system-update tool. Covers orca binary updates, host identity (hostname/fqdn/addressing), and OS package upgrades. Fires by default — omit every arg to apply the channel-latest update; pass `dryRun`/`--dry-run` for a read-only preview instead.

REST: `POST /api/v1/system.update` (`systemUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SystemUpdateAction or null` | no | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry (was `system.capability_{enable,disable,recheck}`); `set_retention` writes retention knobs (was `system.retention_set`). One of: `enable_cap`, `disable_cap`, `recheck_cap`, `set_retention`. |
| `channel` | `string or null` | no | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `daemon` | `string or null` | no | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). Was the `system.daemon.{stop,park,reclaim}` family. |
| `days` | `number or null` | no | Age cap in days. Pass to set, omit to leave unchanged. |
| `dev_source` | `string or null` | no | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `dry_run_leg` | `boolean` | no | Set by a controller that previews its legs with `dryRun`. A direct call (`self_only` unset) applies unless `dryRun`; a `self_only` leg applies only when this (or `version`) is set and `dryRun` is not, so a bare `self_only` probe never applies. |
| `expected_digests` | `AssetDigest[]` | no | The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded binary must match one of them, on the direct and the delegated fetch alike, and `version` is required. |
| `fleet_options` | `FleetOption[]` | no | Fleet scope only: roll modifiers. Repeat the flag to combine them. One of: `prerelease`, `break_lock`, `daemons_only`. |
| `fqdn` | `string or null` | no | Set the host's FQDN setting (no DNS write — UI/peer-display only). |
| `host_actions` | `HostAction[]` | no | THIS-system maintenance actions to run. Repeat the flag to combine them. One of: `os_packages`, `refresh_host`, `clear_dev_source`. |
| `hostname` | `string or null` | no | Change this host's OS hostname. Also updates `host.display_name` setting. |
| `id` | `string or null` | no | The system to update. Omit to update them ALL — every joined system's daemon, then every installed plugin on every one. Pass a system id to update exactly that one; orca resolves it and routes there itself, so this names the RESOURCE and is never a host selector (#647). Host-only args (hostname/fqdn/addressing/daemon/action/channel/ dev-source/release-source/…) configure THIS system and are rejected on a fleet-wide update rather than silently ignored. |
| `lan_v4` | `string or null` | no | Manual LAN IPv4 override. |
| `lan_v6` | `string or null` | no | Manual LAN IPv6 override. |
| `local_login` | `boolean or null` | no | Toggle local (loopback) operator login on THIS host. `true` (default when unset) accepts `orca sessions create`/MCP/REST login over loopback; `false` refuses it so only browser/remote signin remains. Per-instance security control — disabling it on a host with no browser signin path can lock you out, so re-enable requires an existing session. |
| `maxMb` | `number or null` | no | Size cap in megabytes. Pass to set, omit to leave unchanged. |
| `maxRows` | `integer or null` | no | Row count cap. Pass to set, omit to leave unchanged. |
| `name` | `string or null` | no | Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`). |
| `peer` | `string or null` | no | Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`. |
| `plugin_signatures` | `string or null` | no | Set the fleet plugin signature policy: `enforce` refuses a plugin release published without a `.minisig`; `warn` (the default) installs it with a warning, untrusted for privileged ops. A signature that does not verify is refused under both. |
| `reason` | `string or null` | no | Operator-visible reason for `disable_cap`. |
| `release_source` | `string or null` | no | Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `system.update` to roll. |
| `schedulerRunsPerJob` | `integer or null` | no | Instance-global: rows kept per job in `scheduler_runs`. Only valid on the global view (omit `peer`); must be positive. Omit to leave unchanged. |
| `scope` | `string or null` | no | Transitional: `--scope` is gone. It was a caller-chosen mode standing in for addressing — omit `--id` for every system, pass one for a single system (#647). Rejected rather than ignored, because these args carry no `deny_unknown_fields`: a stale client sending `{"scope":"host"}` would otherwise be silently promoted from "just me" to "the whole fleet". |
| `self_only` | `boolean` | no | Act on THIS system only: never fan out, never forward. Internal — it is how the fan-out drives each of its legs, how the mesh liveness probe asks one system about itself, and the terminal spelling an id-addressed call is forwarded as. Because the hop carries it, a forwarded update cannot bounce onward, so no resolution loop is possible. |
| `sessionEventsDays` | `integer or null` | no | Instance-global: `session_events` retention window in days. Only valid on the global view (omit `peer`). Omit to leave unchanged. |
| `tailscale_v4` | `string or null` | no | Manual Tailscale IPv4 override. |
| `tailscale_v6` | `string or null` | no | Manual Tailscale IPv6 override. |
| `unset` | `boolean` | no | When true, REMOVE any override and fall back to the global / built-in default. Mutually exclusive with the value args. |
| `version` | `string or null` | no | Apply a specific version (semver, leading `v` optional) as a one-shot — it does not pin, and never blocks a later update to latest. Omit to update to the channel latest. A daemon never updates itself; updates come from an operator, or from the rollout controller under the meerkat policy. |
| `versions_page` | `integer or null` | no | Zero-based page of the version list to return in `available_versions`. The list is channel-scoped and ordered most-recent-first; page 0 is the newest `versions_per_page` releases. `versions_total` reports the full count so callers can drive a pager. Omit → page 0. |
| `versions_per_page` | `integer or null` | no | Page size for the version list (default 20, capped at 100 — the GitHub listing window). Omit → 20. |
| `view` | `UpdateView or null` | no | `channels` returns only the set of selectable channels (in `channels`) plus the host's current channel/version — skips the GitHub version listing entirely. Cheap, cacheable, no network. Ignored if a mutating arg is also present. One of: `channels`. |

### Output (`any or SystemUpdateOutput or CapabilityRow or RetentionSetOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `addressing_set` | `string[]` | no |  |
| `applied` | `string or null` | no |  |
| `available_versions` | `VersionEntry[]` | no | One page of the channel-scoped version list, ordered most-recent-first. The page is selected by `versions_page`/`versions_per_page`; the entries no longer carry `is_current` (compare `tag` to `current_version`). |
| `channel` | `string` | no |  |
| `channels` | `string[]` | no | Every selectable update channel (stable, beta). Lets callers render a channel picker without hard-coding the set. |
| `current_version` | `string` | no |  |
| `detail` | `string or null` | no | Version string when Available (e.g. docker server version). |
| `dryRun` | `boolean` | no | True when nothing was applied (a `dryRun`/`--dry-run` preview). |
| `effective` | `RetentionView` | no |  |
| `errors` | `string[]` | no | Fan-out-level errors (peer enumeration, etc.), distinct from per-host ones. |
| `fetch_blocked` | `boolean or null` | no | True when this host structurally cannot obtain a release asset: it holds no local `github_token` and has no paired member to delegate the fetch to (#652). Reported on a DRY RUN preview so an operator sees "this host cannot update" before committing to a real run, instead of discovering it per-host mid-fan-out. `None` from a peer too old to compute it — absence is "unknown", never "not blocked". |
| `fetch_blocked_reason` | `string or null` | no | Why [`Self::fetch_blocked`] is true, naming the same two remedies the runtime delegate failure names. `None` when not blocked or unknown. |
| `fqdn` | `string or null` | no |  |
| `hostname` | `string or null` | no |  |
| `lastProbed` | `integer (int64)` | no | Unix epoch seconds when the row was last written. Advances on probe, disable, and enable. |
| `latest` | `string or null` | no |  |
| `notes` | `string[]` | no | Human-readable progress/summary notes. |
| `os_package_result` | `string or null` | no |  |
| `pending_restart` | `PendingRestart or null` | no | Present when a binary swap landed but the daemon has not yet been observed running the new version. Cleared on daemon startup once `current_version` matches `target`. Lets remote callers distinguish "apply succeeded and restarted" from "apply succeeded but supervisor never restarted us" — the latter previously returned identical success. |
| `pinned_to` | `string or null` | no |  |
| `plugins` | `FleetPluginResult[]` | no | Per-host, per-plugin update plan/results. |
| `provider` | `string` | no |  |
| `reason` | `string or null` | no | Failure reason (Absent) or operator-supplied note (Disabled). `None` when Available. |
| `runRecord` | `string or null` | no | Absolute path of the run record this fan-out writes after every host. Surfaced as a field, not only as a note, because it is the ONLY way a caller recovers the outcome of an applying roll: the last act of the roll restarts the local daemon and severs the caller's connection (#625). `None` when no orca home was resolvable. |
| `state` | `string` | no | `available` \| `absent` \| `disabled`. |
| `systems` | `FleetSystemResult[]` | no | Per-host daemon update plan/results, in apply order (local last). |
| `update_available` | `boolean or null` | no | True when `latest` is strictly newer than `current_version` under semver. Always false for a dev build (`-dev+g<sha>`, `-dev+local`). Computed server-side so REST/MCP/CLI callers and the web UI all agree without re-implementing the comparator. `None` when either side is missing or unparseable. |
| `versions_page` | `integer (uint)` | no | Zero-based page index echoed back (defaults resolved server-side). |
| `versions_per_page` | `integer (uint)` | no | Page size echoed back (defaults resolved server-side). |
| `versions_total` | `integer (uint)` | no | Total number of releases visible on this channel (the full list length, not the returned page) — drives a pager alongside `available_versions`. |

## `system.update.pin.clear`

Release a pin set by `system.update.pin.set`, fleet-wide or for one system, so unpinned rolls and auto-update reach it again.

REST: `POST /api/v1/system.update.pin.clear` (`systemUpdatePinClear`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | System whose pin to clear. Omit to clear the fleet-wide pin. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `pins` | `UpdatePin[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `total` | `integer or null` | no | Total rows across all pages. |

## `system.update.pin.list`

List the active version pins: the fleet-wide pin, if any, and every per-system pin.

REST: `POST /api/v1/system.update.pin.list` (`systemUpdatePinList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `search` | `string or null` | no | Only pins whose scope or version contains this text. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `pins` | `UpdatePin[]` | yes |  |
| `total` | `integer or null` | no | Total rows across all pages. |

## `system.update.pin.set`

Hold a system, or the whole fleet, at one version. A pinned system is skipped by auto-update and by unpinned rolls, and `system.update --id` refuses it until the pin is cleared or `--version` is passed. The pin is replicated to every system.

REST: `POST /api/v1/system.update.pin.set` (`systemUpdatePinSet`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | System to pin. Omit to pin every system, replicated fleet-wide. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `version` | `string` | no | Version to hold at (semver, leading `v` optional). |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `pins` | `UpdatePin[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `total` | `integer or null` | no | Total rows across all pages. |

## `system.update.status`

Report the outcome of the most recent fleet roll on this host.

REST: `POST /api/v1/system.update.status` (`systemUpdateStatus`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `note` | `string or null` | no | Why there is nothing to report, when there is nothing. |
| `recordAgeSecs` | `integer or null` | no | Seconds since the record was last written. A roll updates it after every host, so a small age means one is probably still running and a large one means this is the last completed roll. Stated as an age rather than "running: true/false" because a controller killed mid-roll leaves a record that nothing will ever finish, and claiming it is live would be a guess. |
| `run` | `FleetUpdateOutput or null` | no | The roll itself, exactly as the run record has it. |
| `runRecord` | `string or null` | no | Absolute path of the record this came from. |
