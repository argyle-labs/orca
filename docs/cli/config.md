# `orca config`

Manage config

## `orca config delete`

Delete a config row owned by the local host.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NOUN>` | `NOUN` | yes |  |  |
| `<NAME>` | `NAME` | yes |  |  |
| `--host` | `HOST` | no |  | Owning system id. Defaults to this host. |

## `orca config detail`

Fetch a single config row by noun+name.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<NOUN>` | `NOUN` | yes |  | Row noun (service, schedule, backup_job, …). |
| `<NAME>` | `NAME` | yes |  | Row name (e.g. "plex", "host.backup"). |

## `orca config lint`

Load a fleet config tree and report every structural problem at once: unclaimed files, TOML syntax, unknown keys, closed-set values, malformed routes and secret refs, and plain strings that look like secrets. Each problem names its file, line and column. Reads only the tree; changes nothing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--json` | `flag` | no |  | Print the report as JSON. |
| `<PATH>` | `PATH` | yes |  | Root of the fleet config tree to lint. |

## `orca config list`

List config rows. Optionally filter by noun and/or host_owner.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--noun` | `NOUN` | no |  | Filter by noun (service, schedule, backup_job, nfs_watch, …). |
| `--host` | `HOST` | no |  | Filter by owning system id. |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca config source`

Manage source

### `orca config source apply`

Validate, plan and apply the checkout's head on this system. Every problem is reported at once and nothing applies while any remain. A change whose introducing commit lacks the authority it needs is held. An approver with that authority lifts the hold by calling this with `commit` set to the held commit; the approval covers exactly the commits that introduced the held changes. `dryRun` plans without applying.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--commit` | `COMMIT` | no |  | The commit that was reviewed. Required unless `dryRun`; refused unless the checkout is at exactly this commit. |

### `orca config source diff`

Plan the checkout's head without applying it: every object it creates, updates, adopts or deletes on this system, the authority each needs, the commit that introduced it and whether that commit carries the authority, and every problem in the commit at once. Also validates every fleet-wide document under `config/_fleet/`. Read-only.

### `orca config source event`

Manage event

#### `orca config source event list`

The config repo pipeline's audit trail, newest first: webhook deliveries, pulls, plans, rejections, holds, applies and failures, each with its commit and actor.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Most events to return, newest first. Default 100, max 1000. |

### `orca config source object`

Manage object

#### `orca config source object list`

Every live object on this system that the config repo declares, with the file that declares it and the commit that applied it.

### `orca config source propose`

Propose a change to a fleet document under `config/_fleet/` for review: validate the new document against its typed schema, commit it on a new `orca/propose/<id>` branch from `base` as orca's own unsigned, non-admin identity, push the branch, and open a change request on the config repo's forge through the registered change host. Nothing changes until a person with `admin` authority merges it with a signed commit and the config pipeline applies it. `dryRun` validates and plans without writing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--document` | `DOCUMENT` | yes |  | File name under `config/_fleet/`, e.g. `rollout.toml`. |
| `--text` | `TEXT` | yes |  | The whole new document. It must pass the document's typed validation. |
| `--base` | `BASE` | yes |  | The commit the edit was made against; the proposal branch starts there, so a newer change to the document shows as a conflict on the forge. |
| `--title` | `TITLE` | yes |  | Title of the change request. |
| `--setting` | `SETTING` | no |  | The setting this change proposes, when a setting asked for it. |
| `--value` | `VALUE` | no |  | The value the setting would take once the change is merged and applied. |

### `orca config source pull`

Fast-forward the checkout to the configured branch, cloning it when absent. Applies nothing; the watcher or `config.source.apply` does.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

### `orca config source signer`

Manage signer

#### `orca config source signer delete`

Remove a signing principal's binding; commits it signs then carry no authority.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--principal` | `PRINCIPAL` | yes |  | The principal to unbind. |

#### `orca config source signer list`

Every signing principal bound to an orca user. A verified commit carries the bound user's authority; an unbound signer carries none.

#### `orca config source signer upsert`

Bind a signing principal from the allowed-signers file to an orca user, so commits it signs carry that user's authority. Kept on this system only; it never replicates.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--principal` | `PRINCIPAL` | yes |  | The principal git reports for a verified signature, as listed in the allowed-signers file. |
| `--user-id` | `USER_ID` | yes |  | Id of the orca user, a UUIDv7. |

### `orca config source status`

Report the config repo: its setting, the checkout's head, the last applied commit, any commit held for an approver, and daemon liveness. Read-only.

### `orca config source sync`

Do what the watcher does now: pull, then validate, plan and apply or hold the new head with only the authority of the commits that introduced each change. A head that is already applied, held or rejected is left alone.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

## `orca config upsert`

Upsert a config row. Refuses to write rows owned by a different host — cross-host writes route via the mesh once peer-tool dispatch lands (§3.3).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NOUN>` | `NOUN` | yes |  |  |
| `<NAME>` | `NAME` | yes |  |  |
| `<JSON>` | `JSON` | yes |  | JSON payload for the row. Must be a valid JSON document. |
| `--host` | `HOST` | no |  | Owning system id. Defaults to this host. Must equal this host until cross-host routing lands (§3.3). |

## Example

```sh
orca config delete <NOUN> <NAME>
```
