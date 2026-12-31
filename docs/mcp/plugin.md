# plugin

## `plugin.create`

Create a plugin artifact. `action=install` sideloads (`--file`) or catalog-installs (`--name`) a plugin, registering its tools live. `action=invoke` runs a loaded plugin verb by name — the static `remote_ok` core seam that makes any peer's dynamically-loaded plugin verbs reachable over the mesh: call it with `peer: <host>` and the universal peer-dispatch stanza relays it to the peer, which dispatches the named verb through its own loaded-plugin registry. Discover verb names with `plugin.detail`/`plugin.list`. `dryRun` returns an ExecutionPlan for `install` and forwards `dryRun` to the invoked verb.

REST: `POST /api/v1/plugin.create` (`pluginCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `PluginCreateAction` | yes | Which create action to run: `install` or `invoke`. One of: `install`, `invoke`. |
| `args` | `object` | no | `invoke`: argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{"node":"node-13"}'`). |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `file` | `string or null` | no | `install`: absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed. |
| `name` | `string or null` | no | `install`: the plugin's name — the catalog entry to fetch (alone), or the name a `file` sideload must declare in its handshake. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `prereleases` | `Prereleases` | no | `install` with `--name` and no `--version`: include pre-release tags. One of: `exclude`, `include`. |
| `replace` | `boolean` | no | `install` with `--file`: allow overwriting an already-installed plugin with the same name. |
| `tool` | `string or null` | no | `invoke`: fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`. |
| `unsigned` | `Unsigned` | no | `install` with `--name`: accept a release published without a `.minisig` signature. Development builds only. One of: `refuse`, `allow`. |
| `version` | `string or null` | no | `install` with `--name`: explicit plugin version/tag. Omit for newest. |

### Output (`PluginInstallOutput or PluginInvokeOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `installedPath` | `string` | no | Absolute path the plugin executable was copied to in the install dir. |
| `loadedLive` | `boolean` | no | True — sideload registers tools immediately, no restart needed. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `result` | `any` | no | The plugin verb's return value, verbatim. |
| `risk` | `any` | no |  |
| `signed` | `boolean` | no | Whether the installed release carried a verified signature. An unsigned one is not trusted for privileged ops. |
| `software` | `string` | no | The installed plugin's `target_software`. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | The verb that was invoked. |
| `tools` | `string[]` | no | Tools registered live by the install. |
| `version` | `string` | no | The installed plugin's semver. |

## `plugin.delete`

Remove a plugin: delete its executable from the install dir and unregister its tools from the live registry. Idempotent — reports what it actually removed.

REST: `POST /api/v1/plugin.delete` (`pluginDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `PluginDeleteAction` | no | Which delete action to run. Defaults to `uninstall`. One of: `uninstall`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | no | `target_software` name of the plugin to remove, e.g. `"jellyfin"`. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `droppedTables` | `string[]` | no | The plugin's own `plug__<id>__*` tables, now dropped. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `removedFromDisk` | `boolean` | no | True if a file was deleted from the install dir. |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revokedGrants` | `string[]` | no | Secret grants held by the plugin, now revoked. |
| `risk` | `any` | no |  |
| `software` | `string` | no | The plugin removed. |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `unloaded` | `boolean` | no | True if the plugin was unregistered from the live tool registry. |

## `plugin.detail`

Full detail for ONE plugin — the heavy shape (full tool list + compat ranges). The fan-out companion to the thin `plugin.list`.

REST: `POST /api/v1/plugin.detail` (`pluginDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | Plugin / target-software name to inspect. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `catalog` | `CatalogEntry or null` | no | Catalog metadata, when this name is a known first-party plugin. Sideloaded third-party plugins not in the catalog have `None`. |
| `installedVersion` | `string or null` | no | Loaded semver, when live in-process. |
| `loadError` | `PluginLoadError or null` | no | Why an installed plugin failed to load, when it was tried. |
| `name` | `string` | yes | Plugin / target-software name. |
| `orcaCompat` | `string or null` | no | orca-version compat range the loaded plugin declared. |
| `remedy` | `Remedy or null` | no | Cause and fixes for an installed plugin that is not loaded. |
| `sideloaded` | `boolean` | yes | True when this plugin is not in the catalog (a sideloaded third party). |
| `status` | `any` | yes |  |
| `targetCompat` | `string or null` | no | Target-software compat range, when loaded. |
| `tools` | `PluginToolRef[]` | yes | Tools this plugin contributes, when loaded. (Heavy — detail only.) |

## `plugin.file_fetch`

Fetch a single file's raw content from a plugin's repo at a ref — e.g. a `compose.yml` the install flow needs but that never ships as a release asset. Reads the repo's hosting API directly (GitHub or Gitea, whichever `release_source_api` resolves to), not a release.

REST: `POST /api/v1/plugin.file_fetch` (`pluginFileFetch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | no | Plugin name, resolved via the catalog (same lookup as every other `plugin.*` tool). |
| `path` | `string` | no | File path within the repo root. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `ref` | `string or null` | no | Explicit git ref/tag/branch. Omit for the repo's default branch. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `blobSha` | `string or null` | no | Git blob sha of the file's content at the resolved ref, when the host reports one. This is the file's blob sha, not a commit sha. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `content` | `string` | no | The file's content, decoded to UTF-8. |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refRequested` | `string or null` | no | The ref that was requested; absent when the repo's default branch was used. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `plugin.list`

List the first-party catalog joined with installed + loaded plugins — THIN + paginated. Each row carries a `tool_count`; call `plugin.detail <name>` for a plugin's full tool list and compat ranges.

REST: `POST /api/v1/plugin.list` (`pluginList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max plugins to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `plugins` | `PluginListRow[]` | yes | Thin rows for this page (catalog joined with installed + loaded state). |
| `total` | `integer or null` | no | Total plugins across all pages (catalog is small + fully known). |

## `plugin.overview`

Installed and available plugins, counted by state, with any that did not load as attention.

REST: `POST /api/v1/plugin.overview` (`pluginOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `AllowedAction[]` | yes |  |
| `attention` | `Attention[]` | yes |  |
| `blocks` | `Block[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `subtitle` | `array or null` | no |  |
| `tiles` | `Tile[]` | yes |  |
| `title` | `Segment[]` | yes |  |

## `plugin.serve_asset`

Serve a plugin release asset from GitHub on behalf of a peer that lacks the `github_token` secret. Fetches the asset for the requested `target` using the holder's own token, then returns the verified bytes base64-encoded.

REST: `POST /api/v1/plugin.serve_asset` (`pluginServeAsset`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | Plugin name (also its `target_software` and release-asset prefix). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `prerelease` | `boolean` | no | Include prerelease (`-rc`) tags when resolving the newest release. |
| `repo_url` | `string` | yes | Ignored: the holder resolves the repo from its own catalog by `name`. |
| `target` | `string` | yes | Rust target triple of the REQUESTER (e.g. `x86_64-unknown-linux-musl`). The holder may be a different arch, so the caller MUST specify the asset it needs. |
| `version` | `string or null` | no | Explicit version/tag (leading `v` optional). Omit for the newest release. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `asset_b64` | `string` | yes |  |
| `minisig` | `string or null` | no | The release's `<asset>.minisig`, unchecked by the holder; the caller verifies it before installing. Absent from older holders. |
| `sha256` | `string` | yes |  |
| `version` | `string` | yes |  |

## `plugin.update`

Update ONE installed plugin to the newest release (or a pinned `--version`). Installs by default; `dryRun` resolves installed→target and reports whether an update is available without touching disk. Peer-dispatchable: call with `peer: <host>` to update the plugin on that host. The install path is the same catalog-fetch `plugin.install` uses.

REST: `POST /api/v1/plugin.update` (`pluginUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `allSystems` | `boolean or null` | no | Update plugins on every system; each resolves its own versions. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `expectedDigests` | `AssetDigest[]` | no | The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded plugin must match one of them. |
| `id` | `string or null` | no | System to update plugins on. Omit for this system. |
| `name` | `string or null` | no | Catalog / target-software name of the plugin to update. Omit to update every installed plugin. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `prereleases` | `Prereleases` | no | Include pre-release (`-rc`) tags when resolving the newest version. Off by default (stable only), mirroring `plugin.install`. One of: `exclude`, `include`. |
| `unsigned` | `Unsigned` | no | Accept a release published without a `.minisig` signature. Development builds only. One of: `refuse`, `allow`. |
| `version` | `string or null` | no | Explicit version/tag to move to (e.g. `0.1.1-rc.2`). Omit for the newest release on the resolved channel (same semantics as `plugin.install`). |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `errors` | `string[]` | no | Systems whose plugins could not be listed, with the reason. |
| `executed` | `boolean` | yes | False for a dry run; true when the install actually ran. |
| `installedVersion` | `string or null` | no | Currently-installed semver, or `None` when not installed on this host. |
| `loadError` | `PluginLoadError or null` | no | Set when the plugin is installed on this host but failed to load: `installedVersion` is then absent because nothing is running, not because nothing is installed. |
| `name` | `string` | yes | The plugin's `target_software`. |
| `note` | `string` | yes | Human-readable summary of what happened / would happen. |
| `rows` | `FleetPluginResult[]` | no | One row per (system, plugin) when no `name` was given, or `id` / `allSystems` was. |
| `targetVersion` | `string` | yes | The version an update would move to (newest, or the pinned tag). Empty when the plugin has no catalog release source. |
| `updateAvailable` | `boolean` | yes | True when `target_version` is strictly newer than `installed_version` (or the plugin is not yet installed). Uses the same semver comparator as the daemon self-update. |

## `plugin.update.pin.clear`

Release a pin set by `plugin.update.pin.set`, fleet-wide or for one system, so unpinned updates and auto-update reach the plugin again.

REST: `POST /api/v1/plugin.update.pin.clear` (`pluginUpdatePinClear`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | System whose pin to clear. Omit to clear the fleet-wide pin. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `plugin` | `string` | no | Plugin whose pin to clear. |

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
| `pins` | `PluginPin[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `total` | `integer or null` | no | Total rows across all pages. |

## `plugin.update.pin.list`

List the active plugin version pins, fleet-wide and per system.

REST: `POST /api/v1/plugin.update.pin.list` (`pluginUpdatePinList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `id` | `string or null` | no | Only pins on this system, or fleet-wide. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `plugin` | `string or null` | no | Only this plugin's pins. |
| `search` | `string or null` | no | Only pins whose plugin, scope or version contains this text. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `pins` | `PluginPin[]` | yes |  |
| `total` | `integer or null` | no | Total rows across all pages. |

## `plugin.update.pin.set`

Hold a plugin at one version on one system, or on every system. A pinned plugin is skipped by unpinned `plugin.update` runs and by auto-update. The pin is replicated to every system.

REST: `POST /api/v1/plugin.update.pin.set` (`pluginUpdatePinSet`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | System to pin it on. Omit to pin it on every system. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `plugin` | `string` | no | Plugin to hold. |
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
| `pins` | `PluginPin[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `total` | `integer or null` | no | Total rows across all pages. |

## `plugin.view`

One plugin: version, state and tool count, with what to do when it did not load.

REST: `POST /api/v1/plugin.view` (`pluginView`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | The plugin's name, as plugin.overview lists it. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `AllowedAction[]` | yes |  |
| `attention` | `Attention[]` | yes |  |
| `blocks` | `Block[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `subtitle` | `array or null` | no |  |
| `tiles` | `Tile[]` | yes |  |
| `title` | `Segment[]` | yes |  |
