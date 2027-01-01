# `orca plugins`

Manage plugins

## `orca plugins bulk-patch`

Plan a PATCH of every plugins a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--status` | `loaded \| not-installed \| installed-not-loaded \| manifest` | no |  |  |
| `--sideloaded` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca plugins create`

Create plugins; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--source` | `catalog \| manifest` | yes |  |  |
| `--from` | `FROM` | yes |  | `catalog`: the entry name. `manifest`: the manifest's path, or its TOML text. |

## `orca plugins data`

Manage data

### `orca plugins data create`

Record one of the data of plugins by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--key` | `KEY` | yes |  |  |
| `--value` | `VALUE` | no |  | The JSON to store; omit it to remove the entry. |

### `orca plugins data list`

List the data of one of plugins by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca plugins delete`

Delete plugins; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca plugins get`

Read plugins.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca plugins list`

List plugins: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--status` | `loaded \| not-installed \| installed-not-loaded \| manifest` | no |  |  |
| `--sideloaded` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--sort` | `name` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca plugins patch`

Set fields of plugins; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--enabled` | `true \| false` | no |  | Offer or withhold the plugin's tools. |
| `--pin` | `PIN` | no |  | Hold fleet updates at this version; an empty value releases the hold. |
| `--version` | `VERSION` | no |  | Update the plugin on this system to this version now. |

## `orca plugins updates`

Manage updates

### `orca plugins updates create`

Record one of the updates of plugins by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--system` | `SYSTEM` | no |  | System to update the plugin on. Omit for this system. |
| `--all-systems` | `true \| false` | no |  | Update plugins on every system; each resolves its own versions. |
| `--version` | `VERSION` | no |  | Explicit version/tag to move to (e.g. `0.1.1-rc.2`). Omit for the newest release on the resolved channel (same semantics as an install). |
| `--prereleases` | `exclude \| include` | no | `exclude` | Include pre-release (`-rc`) tags when resolving the newest version. Off by default (stable only). |
| `--unsigned` | `refuse \| allow` | no | `refuse` | Accept a release published without a `.minisig` signature. Development builds only. |

## `orca plugins watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--status` | `loaded \| not-installed \| installed-not-loaded \| manifest` | no |  |  |
| `--sideloaded` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--sort` | `name` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca plugins bulk-patch
```
