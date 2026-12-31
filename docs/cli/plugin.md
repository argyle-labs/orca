# `orca plugin`

Manage plugin

## `orca plugin create`

Create a plugin artifact. `action=install` sideloads (`--file`) or catalog-installs (`--name`) a plugin, registering its tools live. `action=invoke` runs a loaded plugin verb by name — the static `remote_ok` core seam that makes any peer's dynamically-loaded plugin verbs reachable over the mesh: call it with `peer: <host>` and the universal peer-dispatch stanza relays it to the peer, which dispatches the named verb through its own loaded-plugin registry. Discover verb names with `plugin.detail`/`plugin.list`. `dryRun` returns an ExecutionPlan for `install` and forwards `dryRun` to the invoked verb.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `install \| invoke` | yes |  | Which create action to run: `install` or `invoke`. |
| `--file` | `FILE` | no |  | `install`: absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed. |
| `--name` | `NAME` | no |  | `install`: the plugin's name — the catalog entry to fetch (alone), or the name a `file` sideload must declare in its handshake. |
| `--prereleases` | `exclude \| include` | no | `exclude` | `install` with `--name` and no `--version`: include pre-release tags. |
| `--replace` | `flag` | no | `false` | `install` with `--file`: allow overwriting an already-installed plugin with the same name. |
| `--unsigned` | `refuse \| allow` | no | `refuse` | `install` with `--name`: accept a release published without a `.minisig` signature. Development builds only. |
| `--tool` | `TOOL` | no |  | `invoke`: fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`. |
| `--args` | `ARGS` | no | `{}` | `invoke`: argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{"node":"node-13"}'`). |

## `orca plugin data`

Manage data

### `orca plugin data create`

Install a plugin from a manifest. Errors if the resolved id already exists — use `plugin.data.update` to modify an already-installed plugin.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--manifest` | `MANIFEST` | yes |  | Manifest URL or local file describing the plugin to install. |
| `--instance-id` | `INSTANCE_ID` | no |  | Optional instance id override (defaults to the manifest's id). |

### `orca plugin data delete`

Delete the whole plugin, or just a single credential or data entry. Errors if `id` is not registered.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  |  |
| `--cred-key` | `CRED_KEY` | no |  | Remove a stored credential by key (leaves the plugin in place). |
| `--data-key` | `DATA_KEY` | no |  | Remove a stored data entry by key (leaves the plugin in place). |

### `orca plugin data detail`

Show one installed plugin, optionally with the value stored at `data_key`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<ID>` | `ID` | yes |  |  |
| `--data-key` | `DATA_KEY` | no |  | Fetch the value of a specific data key. |

### `orca plugin data list`

List plugins with their tier, enabled state, credentials, and data keys.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--tier` | `TIER` | no |  | Filter by tier (omit for all). |

### `orca plugin data update`

Modify an existing plugin: toggle enabled, set/sync credentials, set data. Errors if `id` is not a registered plugin — use `plugin.data.create` to install.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  | Plugin id to modify. |
| `--enabled` | `true \| false` | no |  | Enable / disable the plugin. |
| `--cred-key` | `CRED_KEY` | no |  | Store a credential value. `cred_key` + `cred_value`. |
| `--cred-value` | `CRED_VALUE` | no |  |  |
| `--cred-sync` | `flag` | no |  | Sync stored credentials to the plugin's runtime environment. |

## `orca plugin delete`

Remove a plugin: delete its executable from the install dir and unregister its tools from the live registry. Idempotent — reports what it actually removed.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `uninstall` | no | `uninstall` | Which delete action to run. Defaults to `uninstall`. |
| `--name` | `NAME` | yes |  | `target_software` name of the plugin to remove, e.g. `"jellyfin"`. |

## `orca plugin detail`

Full detail for ONE plugin — the heavy shape (full tool list + compat ranges). The fan-out companion to the thin `plugin.list`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<NAME>` | `NAME` | yes |  | Plugin / target-software name to inspect. |

## `orca plugin file_fetch`

Fetch a single file's raw content from a plugin's repo at a ref — e.g. a `compose.yml` the install flow needs but that never ships as a release asset. Reads the repo's hosting API directly (GitHub or Gitea, whichever `release_source_api` resolves to), not a release.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | Plugin name, resolved via the catalog (same lookup as every other `plugin.*` tool). |
| `--path` | `PATH` | no | `compose.yml` | File path within the repo root. |
| `--ref` | `REF` | no |  | Explicit git ref/tag/branch. Omit for the repo's default branch. |

## `orca plugin list`

List the first-party catalog joined with installed + loaded plugins — THIN + paginated. Each row carries a `tool_count`; call `plugin.detail <name>` for a plugin's full tool list and compat ranges.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max plugins to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca plugin overview`

Installed and available plugins, counted by state, with any that did not load as attention.

## `orca plugin serve_asset`

Serve a plugin release asset from GitHub on behalf of a peer that lacks the `github_token` secret. Fetches the asset for the requested `target` using the holder's own token, then returns the verified bytes base64-encoded.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--name` | `NAME` | yes |  | Plugin name (also its `target_software` and release-asset prefix). |
| `--repo-url` | `REPO_URL` | yes |  | Ignored: the holder resolves the repo from its own catalog by `name`. |
| `--target` | `TARGET` | yes |  | Rust target triple of the REQUESTER (e.g. `x86_64-unknown-linux-musl`). The holder may be a different arch, so the caller MUST specify the asset it needs. |
| `--prerelease` | `flag` | no |  | Include prerelease (`-rc`) tags when resolving the newest release. |

## `orca plugin update`

Update ONE installed plugin to the newest release (or a pinned `--version`). Installs by default; `dryRun` resolves installed→target and reports whether an update is available without touching disk. Peer-dispatchable: call with `peer: <host>` to update the plugin on that host. The install path is the same catalog-fetch `plugin.install` uses.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NAME>` | `NAME` | no |  | Catalog / target-software name of the plugin to update. Omit to update every installed plugin. |
| `--id` | `ID` | no |  | System to update plugins on. Omit for this system. |
| `--all-systems` | `true \| false` | no |  | Update plugins on every system; each resolves its own versions. |
| `--prereleases` | `exclude \| include` | no | `exclude` | Include pre-release (`-rc`) tags when resolving the newest version. Off by default (stable only), mirroring `plugin.install`. |
| `--unsigned` | `refuse \| allow` | no | `refuse` | Accept a release published without a `.minisig` signature. Development builds only. |

## `orca plugin update.pin.clear`

Release a pin set by `plugin.update.pin.set`, fleet-wide or for one system, so unpinned updates and auto-update reach the plugin again.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<PLUGIN>` | `PLUGIN` | yes |  | Plugin whose pin to clear. |
| `--id` | `ID` | no |  | System whose pin to clear. Omit to clear the fleet-wide pin. |

## `orca plugin update.pin.list`

List the active plugin version pins, fleet-wide and per system.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<PLUGIN>` | `PLUGIN` | no |  | Only this plugin's pins. |
| `--id` | `ID` | no |  | Only pins on this system, or fleet-wide. |
| `--search` | `SEARCH` | no |  | Only pins whose plugin, scope or version contains this text. |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca plugin update.pin.set`

Hold a plugin at one version on one system, or on every system. A pinned plugin is skipped by unpinned `plugin.update` runs and by auto-update. The pin is replicated to every system.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<PLUGIN>` | `PLUGIN` | yes |  | Plugin to hold. |
| `--id` | `ID` | no |  | System to pin it on. Omit to pin it on every system. |

## `orca plugin view`

One plugin: version, state and tool count, with what to do when it did not load.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--name` | `NAME` | yes |  | The plugin's name, as plugin.overview lists it. |

## Example

```sh
orca plugin create --action <ACTION>
```
