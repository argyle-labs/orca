# `orca backup`

Manage backup

## `orca backup check`

Check the whole fleet for backup destinations that write the same folder on the same backing (which corrupts backups). Re-publishes this host's resolved destinations, unions every node's, and raises a dismissable notification per collision — non-blocking, "try to correct." Also clears notifications for collisions that no longer exist.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |

## `orca backup detail`

Read-only backup detail. `view=providers` lists every backup kind registered with this daemon and the instances each advertises (empty before any provider registers); `view=targets` lists every registered target kind, which fit the current placement, and the targets backups currently fan out to.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--view` | `providers \| targets` | no | `providers` | Which facet to report. Defaults to `providers`. |

## `orca backup list`

List available backups, newest first — the set a restore selects from. Aggregates across every configured target (refreshing each first).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--kind` | `KIND` | no |  | Restrict to one kind (e.g. `host`). Omit for every kind. |
| `--instance` | `INSTANCE` | no |  | Restrict to one instance within the kind. Omit for every instance. |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca backup overview`

Every recorded backup across the fleet, counted by checksum and kind, with any system that did not answer and any backup that cannot be verified as attention.

## `orca backup restore`

Restore a kind/instance from a dated backup. Destructive: without `--id` or `--approve-all` it lists the available backups and restores nothing.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--kind` | `KIND` | yes |  | Kind to restore (e.g. `host`). |
| `--instance` | `INSTANCE` | no |  | Instance to restore. Defaults to `default`. |
| `--id` | `ID` | no |  | The backup id to restore (from `backup.list`), or `latest`. REQUIRED for MCP/REST; on the CLI you may instead pass `--approve-all`. |
| `--approve-all` | `flag` | no | `false` | Restore the latest backup without naming an id. The explicit acknowledgement that makes a no-`--id` restore run. |

## `orca backup run`

Run backups. `--kind` backs up that kind; `--all` fans out over every registered kind (log-and-skip on failure). All-kinds is opt-in: with neither, the run refuses and lists the kinds so the caller chooses explicitly. Each kind is written to every configured target that accepts it (this host's `backup`/`targets` config, or the built-in `local` fallback); old backups beyond the retention policy are pruned per instance, per target.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--kind` | `KIND` | no |  | Kind to back up (e.g. `host`). |
| `--instance` | `INSTANCE` | no |  | Instance to back up. Omit for every instance the kind advertises. |
| `--all` | `flag` | no |  | Back up EVERY registered kind. Opt-in: with neither `--kind` nor `--all`, the run refuses and lists the kinds so a caller chooses explicitly. |

## `orca backup sync`

Sync one opted-in kind with the other hosts sharing its targets, on THIS host only. For each instance: pull the targets, restore the newest backup if another host wrote it, back up (a kind reporting nothing changed commits nothing), prune, then push the targets that changed. Restoring overwrites live state, so only kinds advertising `syncable` run, never `host`. A failing instance is reported and the rest still sync.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--kind` | `KIND` | yes |  | Kind to sync (e.g. `game-saves`). Only kinds that advertise `syncable` are accepted; `host` never is. |
| `--instance` | `INSTANCE` | no |  | One instance to sync. Omit for every instance the kind advertises here plus every instance already present in the kind's targets, so a host pulls instances it has never backed up. |

## `orca backup verify`

Test-restore the newest backup of every kind/instance on THIS host: copy its payload from each configured target into scratch, compare the copy's digest with the `payloadDigest` recorded at commit, record the result beside the backup and remove the scratch copy. Live state is never touched. Schedule it with a `schedule` row whose job is `backup.verify`; the backup-safety audit raises an alert when it fails.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--kind` | `KIND` | no |  | Restrict to one kind (e.g. `host`). Omit for every kind. |
| `--instance` | `INSTANCE` | no |  | Restrict to one instance within the kind. Omit for every instance. |

## Example

```sh
orca backup check
```
