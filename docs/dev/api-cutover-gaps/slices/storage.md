# Cutover gaps: storage and activities

Every legacy tool removed from system-storage, files, backup and system-ops. Recover any source with `git show f16fb2ebb:<file>`.

## backup.verify

- **Id:** `backup.verify` (`01a2bb38-2d40-7d3c-8743-c87e8a5d417d`), `POST /api/v1/backup.verify`
- **Source:** `projects/backup/src/backup/safety.rs:45` (`backup_verify`)
- **Args:** `kind`: `Option<String>`, optional. Restrict to one kind (e.g. `host`). Omit for every kind.; `instance`: `Option<String>`, optional. Restrict to one instance within the kind. Omit for every instance.
- **Output:** `verified`: `Vec<BackupVerifyRow>`, optional
- **Flags:** role="admin", core_planned=false, local_only=true
- **Behaviour:** Test-restore the newest backup of every kind/instance on THIS host: copy its payload from each configured target into scratch, compare the copy's digest with the `payloadDigest` recorded at commit, record the result beside the backup and remove the scratch copy. Live state is never touched. Schedule it with a `schedule` row whose job is `backup.verify`; the backup-safety audit raises an alert when it fails.
- **Callers:** generated CLI `orca backup verify`, MCP, `docs/BACKUP-SUBSYSTEM.md`, `docs/storage-seam.md`, `projects/contract/src/backup.rs`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> activities (backup run/check/restore/sync/verify; list/detail)

## backup.detail

- **Id:** `backup.detail` (`0ef0fda8-dfe5-7812-abea-34b0c736759f`), `POST /api/v1/backup.detail`
- **Source:** `projects/backup/src/backup/tools.rs:99` (`backup_detail`)
- **Args:** `view`: `BackupDetailView`, optional, default providers. Which facet to report. Defaults to `providers`.; `local_only`: `bool`, optional, default type default. INTERNAL. Answer for this system only, skipping the mesh fan-out.\n\nNot a CLI flag and not something an operator selects — `#[arg(skip)]` keeps it off the surface entirely, which is the point: `peer` and \"which host\" are transport concerns that must stay under the hood.\n\nIt exists because the fan-out dispatches `backup.detail` to each system, and without it every recipient would fan out in turn — an exponential storm across the mesh instead of one round of calls.
- **Output:** variant `Providers(ProvidersOutput)`; variant `Targets(TargetsOutput)`
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Read-only backup detail. `view=providers` lists every backup kind registered with this daemon and the instances each advertises (empty before any provider registers); `view=targets` lists every registered target kind, which fit the current placement, and the targets backups currently fan out to.
- **Callers:** generated CLI `orca backup detail`, MCP, `docs/BACKUP-SUBSYSTEM.md`, `docs/planned/plugin-seams.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/backup/src/backup/tools.rs (tests)`
- **Status:** gap -> activities (backup run/check/restore/sync/verify; list/detail)

## backup.list

- **Id:** `backup.list` (`a7e72498-09a9-7a4b-9492-258a3004916a`), `POST /api/v1/backup.list`
- **Source:** `projects/backup/src/backup/tools.rs:396` (`backup_list`)
- **Args:** `kind`: `Option<String>`, optional. Restrict to one kind (e.g. `host`). Omit for every kind.; `instance`: `Option<String>`, optional. Restrict to one instance within the kind. Omit for every instance.; `limit`: `Option<u32>`, optional, default type default. Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional. Opaque cursor from a previous page's `nextCursor`. Omit for the first page.; `local_only`: `bool`, optional, default type default. INTERNAL. Answer for this system only. Not an operator-facing flag — see `BackupDetailArgs::local_only`; it terminates the fan-out at one hop so one `backup list` does not storm the mesh.
- **Output:** `backups`: `Vec<BackupRecord>`, optional. Matching backups, newest first.; `system_errors`: `Vec<String>`, optional, default type default. Systems that could not be asked. Non-empty means a restore is choosing from an INCOMPLETE set — the backup you want may exist on a host that was never reached.; `next_cursor`: `Option<String>`, optional. Opaque cursor for the next page, or absent on the last page.; `total`: `Option<u64>`, optional. Total backups across all pages.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** List available backups, newest first — the set a restore selects from. Aggregates across every configured target (refreshing each first).
- **Callers:** generated CLI `orca backup list`, MCP, `docs/BACKUP-SUBSYSTEM.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/views/src/overviews.rs`, `projects/backup/src/backup/tools.rs (tests)`
- **Status:** gap -> activities (backup run/check/restore/sync/verify; list/detail)

## backup.run

- **Id:** `backup.run` (`3399569b-c12d-7664-87b7-3528d00475d7`), `POST /api/v1/backup.run`
- **Source:** `projects/backup/src/backup/tools.rs:571` (`backup_run`)
- **Args:** `kind`: `Option<String>`, optional. Kind to back up (e.g. `host`).; `instance`: `Option<String>`, optional. Instance to back up. Omit for every instance the kind advertises.; `all`: `bool`, optional, default type default. Back up EVERY registered kind. Opt-in: with neither `--kind` nor `--all`, the run refuses and lists the kinds so a caller chooses explicitly.; `local_only`: `bool`, optional, default type default. INTERNAL. Run on this system only. Not an operator-facing flag — see `BackupDetailArgs::local_only`. It terminates the fan-out at one hop.
- **Output:** `produced`: `Vec<BackupRecord>`, optional. Records produced this run (across every target fanned out to).; `targets`: `Vec<String>`, optional. Targets this run wrote to (`<kind>/<name>`).; `errors`: `Vec<BackupError>`, optional. Per-(target,kind,instance) failures — the run does not abort on one.; `unchanged`: `Vec<UnchangedBackup>`, optional, default type default. Backups the kind skipped because nothing changed since the latest one.; `system_errors`: `Vec<String>`, optional, default type default. Systems that could not be asked to run. Distinct from `errors`: those are backups that were ATTEMPTED and failed, these were never started at all, and an operator must be able to tell those apart.
- **Flags:** role="admin", data_mutation=true, core_planned=true
- **Behaviour:** Run backups. `--kind` backs up that kind; `--all` fans out over every registered kind (log-and-skip on failure). All-kinds is opt-in: with neither, the run refuses and lists the kinds so the caller chooses explicitly. Each kind is written to every configured target that accepts it (this host's `backup`/`targets` config, or the built-in `local` fallback); old backups beyond the retention policy are pruned per instance, per target.
- **Callers:** generated CLI `orca backup run`, MCP, `docs/BACKUP-SUBSYSTEM.md`, `projects/contract/src/plan.rs`, `projects/db/src/cron_dow.rs`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/system-lifecycle/src/schedule_tools.rs`, `projects/views/src/overviews.rs`, `projects/backup/src/backup/tools.rs (tests)`
- **Status:** gap -> activities (backup run/check/restore/sync/verify; list/detail)

## backup.check

- **Id:** `backup.check` (`c852a3ac-4449-7a65-a0dc-5fc550e688ee`), `POST /api/v1/backup.check`
- **Source:** `projects/backup/src/backup/tools.rs:792` (`backup_check`)
- **Args:** `BackupCheckArgs` (no fields)
- **Output:** `collisions`: `Vec<CollisionInfo>`, optional. Fleet-wide same-folder collisions detected (empty = all clear).
- **Flags:** role="admin", data_mutation=true
- **Behaviour:** Check the whole fleet for backup destinations that write the same folder on the same backing (which corrupts backups). Re-publishes this host's resolved destinations, unions every node's, and raises a dismissable notification per collision — non-blocking, \"try to correct.\" Also clears notifications for collisions that no longer exist.
- **Callers:** generated CLI `orca backup check`, MCP, `docs/BACKUP-SUBSYSTEM.md`, `docs/planned/plugin-seams.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/backup/src/backup/tools.rs (tests)`
- **Status:** gap -> activities (backup run/check/restore/sync/verify; list/detail)

## backup.restore

- **Id:** `backup.restore` (`b38b3d82-9043-7fb3-9ae7-83a6ba1229cc`), `POST /api/v1/backup.restore`
- **Source:** `projects/backup/src/backup/tools.rs:861` (`backup_restore`)
- **Args:** `kind`: `String`, required. Kind to restore (e.g. `host`).; `instance`: `Option<String>`, optional, default type default. Instance to restore. Defaults to `default`.; `id`: `Option<String>`, optional. The backup id to restore (from `backup.list`), or `latest`. REQUIRED for MCP/REST; on the CLI you may instead pass `--approve-all`.; `approve_all`: `bool`, optional, default false. Restore the latest backup without naming an id. The explicit acknowledgement that makes a no-`--id` restore run.; `local_only`: `bool`, optional, default type default. INTERNAL. Restore on this system only — set by the routing hop once the holder has been resolved. Not an operator-facing flag: a restore is addressed by BACKUP ID, and finding its host is orca's problem.
- **Output:** `BackupRestoreOutput` (no fields)
- **Flags:** role="admin", data_mutation=true, core_planned=true
- **Behaviour:** Restore a kind/instance from a dated backup. Destructive: without `--id` or `--approve-all` it lists the available backups and restores nothing.
- **Callers:** generated CLI `orca backup restore`, MCP, `docs/BACKUP-SUBSYSTEM.md`, `docs/CAPABILITY-REGISTRIES.md`, `docs/MANAGED-UNIT.md`, `docs/learn/README.md`, `docs/planned/README.md`, `docs/planned/minimal-backup-rfc.md`, `docs/planned/plugin-seams.md`, `projects/contract/src/backup.rs`, `projects/contract/src/plan.rs`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/inventory-tests/tests/integration/id_args.rs`, `projects/backup/src/backup/tools.rs (tests)`
- **Status:** gap -> activities (backup run/check/restore/sync/verify; list/detail)

## backup.sync

- **Id:** `backup.sync` (`b09761a2-dfee-71b4-979a-886027ace11d`), `POST /api/v1/backup.sync`
- **Source:** `projects/backup/src/backup/tools.rs:1042` (`backup_sync`)
- **Args:** `kind`: `String`, required. Kind to sync (e.g. `game-saves`). Only kinds that advertise `syncable` are accepted; `host` never is.; `instance`: `Option<String>`, optional. One instance to sync. Omit for every instance the kind advertises here plus every instance already present in the kind's targets, so a host pulls instances it has never backed up.
- **Output:** `kind`: `String`, required; `targets`: `Vec<String>`, optional. Targets bound to the kind that were synced (`<kind>/<name>`).; `instances`: `Vec<SyncInstanceOutcome>`, optional; `errors`: `Vec<String>`, optional, default type default. Failures not tied to one instance: enumeration, target refresh/open/sync.
- **Flags:** role="admin", data_mutation=true, core_planned=true, local_only=true
- **Behaviour:** Sync one opted-in kind with the other hosts sharing its targets, on THIS host only. For each instance: pull the targets, restore the newest backup if another host wrote it, back up (a kind reporting nothing changed commits nothing), prune, then push the targets that changed. Restoring overwrites live state, so only kinds advertising `syncable` run, never `host`. A failing instance is reported and the rest still sync.
- **Callers:** generated CLI `orca backup sync`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/backup/src/backup/tools.rs (tests)`
- **Status:** gap -> activities (backup run/check/restore/sync/verify; list/detail)

## files.list

- **Id:** `files.list` (`e082ca95-d32d-7c96-b8ba-dec4ae9ce5ad`), `POST /api/v1/files.list`
- **Source:** `projects/files/src/tools.rs:250` (`fs_list`)
- **Args:** `root`: `Option<String>`, optional. Named root alias (e.g. \"orca\", \"docs\"). Omit to address path absolutely.; `path`: `String`, optional, default type default. Path within root, or absolute / `~/`-prefixed when no root.; `limit`: `Option<u32>`, optional, default type default. Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional. Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output:** `entries`: `Vec<FsEntry>`, optional. Populated when listing a directory (path supplied).; `roots`: `Vec<FsRootEntry>`, optional. Populated when listing registered roots (no path/root supplied).; `ignore_patterns`: `Vec<String>`, optional. Populated alongside `roots` — global ignore patterns.; `next_cursor`: `Option<String>`, optional. Opaque cursor for the next page of `entries`, or absent on the last page.; `total`: `Option<u64>`, optional. Total entries across all pages.
- **Flags:** role="read", remote_admin=true
- **Behaviour:** List filesystem resources. No args → registered roots + global ignore patterns. With `path` (and optional `root`) → directory contents at that path.
- **Callers:** generated CLI `orca files list`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/files/src/tools.rs (tests)`
- **Status:** gap -> shares (file browse under a share path)

## files.tree

- **Id:** `files.tree` (`36a03854-7442-74b6-8afd-4d0648c6db39`), `POST /api/v1/files.tree`
- **Source:** `projects/files/src/tools.rs:284` (`fs_tree`)
- **Args:** `root`: `Option<String>`, optional. Named root alias. When omitted, `path` must be absolute or `~/`-prefixed.; `path`: `String`, optional, default type default. Subpath within root, or absolute path. Empty means the root itself.; `raw`: `Option<bool>`, optional. Pass `true` to skip compaction and return the raw layout.
- **Output:** `nodes`: `Vec<FsTreeNode>`, optional
- **Flags:** role="read", remote_admin=true
- **Behaviour:** Recursive directory tree. Compacted by default; pass `raw=true` for the unmodified filesystem layout.
- **Callers:** generated CLI `orca files tree`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/files/src/tools.rs (tests)`
- **Status:** gap -> shares (file browse under a share path)

## files.read

- **Id:** `files.read` (`d5ab421f-d037-7a62-bfc1-cef42b02a941`), `POST /api/v1/files.read`
- **Source:** `projects/files/src/tools.rs:305` (`fs_read`)
- **Args:** `root`: `Option<String>`, optional. Named root alias. Omit to read by absolute path.; `path`: `String`, required. Path within root, or absolute path.; `format`: `Option<String>`, optional. `\"llm\"` strips decorative markdown to reduce tokens. `\"raw\"` returns bytes as base64 (binary support is v2). Default: plain text.
- **Output:** `root`: `Option<String>`, optional; `path`: `String`, required; `content`: `String`, required
- **Flags:** role="read"
- **Behaviour:** Read a text file. `format=\"llm\"` strips decorative markdown; binary/multi-format reads are deferred to v2.
- **Callers:** generated CLI `orca files read`, MCP, `projects/db/src/tool_mappings.rs`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/mount_managers.rs`, `projects/files/src/tools.rs (tests)`
- **Status:** gap -> shares (file browse under a share path)

## files.search

- **Id:** `files.search` (`018bd82c-98e4-7452-a92a-9b2c6611277d`), `POST /api/v1/files.search`
- **Source:** `projects/files/src/tools.rs:328` (`fs_search`)
- **Args:** `query`: `String`, required. Case-insensitive search term.; `root`: `Option<String>`, optional. Limit to one root (e.g. \"orca\"|\"docs\"). Default: search every registered root.
- **Output:** `query`: `String`, required; `hits`: `Vec<FsSearchHit>`, optional
- **Flags:** role="read"
- **Behaviour:** Case-insensitive line search across one or all registered roots. Returns hits only — LLM summarisation surface dropped 2026-05-29; callers can format hits themselves.
- **Callers:** generated CLI `orca files search`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/files/src/tools.rs (tests)`
- **Status:** gap -> shares (file browse under a share path)

## files.stat

- **Id:** `files.stat` (`4b786b2a-e34c-7890-aefe-25edd966ea03`), `POST /api/v1/files.stat`
- **Source:** `projects/files/src/tools.rs:349` (`fs_stat`)
- **Args:** `root`: `Option<String>`, optional; `path`: `String`, required
- **Output:** `name`: `String`, required; `path`: `String`, required; `kind`: `FsNodeKind`, required; `size`: `u64`, required; `exists`: `bool`, optional, default false
- **Flags:** role="read", remote_admin=true
- **Behaviour:** Metadata for a single path — kind (file/dir), byte size, existence flag.
- **Callers:** generated CLI `orca files stat`, MCP, `projects/files/src/lib.rs`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/files/src/tools.rs (tests)`
- **Status:** gap -> shares (file browse under a share path)

## files.update

- **Id:** `files.update` (`5f92c683-a9d3-7593-9a71-7c732ec23860`), `POST /api/v1/files.update`
- **Source:** `projects/files/src/tools.rs:367` (`fs_update`)
- **Args:** `path`: `Option<String>`, optional. Write a file: provide `path` (absolute or `~/`-prefixed) + `content`.; `content`: `Option<String>`, optional; `register_root_name`: `Option<String>`, optional. Register/update a root: provide `register_root_name` + `register_root_path` (+ optional `register_root_description`).; `register_root_path`: `Option<String>`, optional; `register_root_description`: `Option<String>`, optional; `add_ignore_pattern`: `Option<String>`, optional. Add a global ignore pattern.; `allow_unparseable`: `bool`, optional, default type default. Write the file even if the content does not parse as the format its extension declares. The escape hatch for repairing an already-broken file through an intermediate state; the forced write is logged at WARN and said so in the result.
- **Output:** `applied`: `Vec<String>`, optional
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Combine any of: write a file (`path` + `content`), register/update a root (`register_root_*`), add a global ignore pattern (`add_ignore_pattern`).
- **Callers:** generated CLI `orca files update`, MCP, `projects/files/src/ops.rs`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/files/src/tools.rs (tests)`
- **Status:** gap -> shares (file browse under a share path)

## files.delete

- **Id:** `files.delete` (`7c2759a3-b81a-78a5-a9a1-1831bb917f16`), `POST /api/v1/files.delete`
- **Source:** `projects/files/src/tools.rs:424` (`fs_delete`)
- **Args:** `path`: `Option<String>`, optional. Delete a file at `path` (absolute or `~/`-prefixed).; `unregister_root`: `Option<String>`, optional. Unregister a root by name.; `remove_ignore_pattern`: `Option<String>`, optional. Remove a global ignore pattern.
- **Output:** `applied`: `Vec<String>`, optional
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Combine any of: delete a file (`path`), unregister a root (`unregister_root`), remove a global ignore pattern (`remove_ignore_pattern`).
- **Callers:** generated CLI `orca files delete`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/files/src/tools.rs (tests)`
- **Status:** gap -> shares (file browse under a share path)

## system.certs.list

- **Id:** `system.certs.list` (`4c84d53e-5e77-7431-aac8-edd86aa29c9c`), `POST /api/v1/system.certs.list`
- **Source:** `projects/system-ops/src/certs_tools.rs:5` (`system_certs_list`)
- **Args:** `SystemCertsListArgs` (no fields)
- **Output:** `pki` (defined outside this slice)
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Mesh cert inventory + trust/secrets status for the host this runs on. Pure filesystem read of the PKI dir, plus the DB-backed `secure` flag layered on top.
- **Callers:** generated CLI `orca system certs list`, MCP, `docs/fleet-wipe-rejoin-runbook.md`, `docs/force-update-runbook.md`, `docs/mesh.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** gap -> activities / alerts (system diagnostics)

## db.detail

- **Id:** `db.detail` (`32540b2f-d7b3-7696-a18b-89fcac72306b`), `POST /api/v1/db.detail`
- **Source:** `projects/system-ops/src/db_admin.rs:74` (`db_detail`)
- **Args:** `view`: `DbDetailView`, optional, default summary. Which facet to report. Defaults to `summary`.
- **Output:** variant `Summary(DbStatusReport)`; variant `Stats(DbStatsReport)`
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Read-only DB detail. `view=summary` shows the current schema version and pending-migration count; `view=stats` returns per-table storage cost (bytes + row count) from the SQLite `dbstat` virtual table — use it to find which table drives db file growth.
- **Callers:** generated CLI `orca db detail`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/orca-inventory/src/lib.rs`, `projects/system-lifecycle/src/maintenance.rs`, `projects/system/src/remediation.rs`
- **Status:** gap -> activities (db maintenance)

## db.update

- **Id:** `db.update` (`86487502-82db-7446-bd36-0517110ed6f3`), `POST /api/v1/db.update`
- **Source:** `projects/system-ops/src/db_admin.rs:187` (`db_update`)
- **Args:** `action`: `DbUpdateAction`, required. Which maintenance action to run.; `table`: `Option<String>`, optional. `sweep`: table to sweep (currently only `session_events`).; `days`: `u32`, optional, default type default. `sweep`: delete rows older than this many days. Default 14.; `compaction`: `Compaction`, optional, default type default. `compact`: a full VACUUM, or an incremental one that reclaims a fixed batch of pages.
- **Output:** variant `Migrate(DbMigrateReport)`; variant `Sweep(DbSweepReport)`; variant `Compact(DbCompactReport)`
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Drive DB maintenance. `action`:\n- `migrate`: apply all pending migrations.\n- `up`: apply the next pending migration (one step).\n- `down`: revert the most recently applied migration (one step).\n- `sweep`: delete rows older than `days` from `table` (FTS5 mirrors cascade;\n run `compact` afterwards to reclaim disk).\n- `compact`: reclaim disk space — full `VACUUM` (default) or `incremental`.
- **Callers:** generated CLI `orca db update`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/system-ops/src/db_admin.rs (tests)`
- **Status:** gap -> activities (db maintenance)

## system.disk_usage

- **Id:** `system.disk_usage` (`94f181d2-0032-755b-a3d8-6ec0418c1be2`), `POST /api/v1/system.disk_usage`
- **Source:** `projects/system-ops/src/disk_usage_tools.rs:111` (`system_disk_usage`)
- **Args:** `path`: `Option<String>`, optional. Defaults to the home directory.; `limit`: `Option<usize>`, optional; `max_secs`: `Option<u64>`, optional
- **Output:** `path`: `String`, required; `entries`: `Vec<DiskUsageEntry>`, optional; `filesystem_total_bytes`: `Option<u64>`, optional; `filesystem_available_bytes`: `Option<u64>`, optional; `truncated`: `bool`, optional, default false. Set when the time budget cut the scan short; affected sizes are a lower bound.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Report the largest entries under a path, sorted by size.
- **Callers:** generated CLI `orca system disk_usage`, MCP, `docs/disk-guard.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-lifecycle/src/maintenance.rs`, `projects/system-lifecycle/src/system.rs`
- **Status:** gap -> activities / alerts (system diagnostics)

## system.history

- **Id:** `system.history` (`c8a78dec-de4f-7ebe-9420-3d08fc4bc6a1`), `POST /api/v1/system.history`
- **Source:** `projects/system-ops/src/history_tools.rs:33` (`system_history`)
- **Args:** `limit`: `Option<usize>`, optional, default type default. Max samples to return (clamped to [1, 5000]; default 200).; `cursor`: `Option<i64>`, optional. Opaque cursor from a previous page's `nextCursor` (a `ts_ms` upper bound). Omit for the newest window; pass back to page older.; `since`: `Option<i64>`, optional. Lower bound: only samples at/after this unix-seconds time. Omit for the beginning of retained history.
- **Output:** `points`: `Vec<SystemHistoryPoint>`, optional. Samples, newest-first.; `next_cursor`: `Option<i64>`, optional. Cursor for the next (older) page, or `None` when the window is exhausted. Pass back as `cursor`.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Read a cursor-paginated window of the host's `system` metric history.
- **Callers:** generated CLI `orca system history`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/system-lifecycle/src/system.rs`, `projects/system/src/system_info_tool.rs`, `projects/views/src/storage.rs`
- **Status:** gap -> activities / alerts (system diagnostics)

## media.library.scan

- **Id:** `media.library.scan` (`01a2ae58-9aa9-75a2-b013-7ea72a583e1e`), `POST /api/v1/media.library.scan`
- **Source:** `projects/system-ops/src/media_seam_tools.rs:142` (`media_library_scan`)
- **Args:** `media_type`: `String`, required. Media type whose backends are asked.; `backend`: `Option<String>`, optional. Ask only this backend. Omit to fan out to every capable backend.; `library`: `Option<String>`, optional. Scope to one backend-local library/section.; `path`: `Option<String>`, optional. Scope to one filesystem path.; `ids`: `Vec<String>`, optional. Scope to one item by external id `<source>:<id>`. Repeatable.; `title`: `Option<String>`, optional. Scope to one item by title.
- **Output:** `media_type`: `String`, required; `results`: `Vec<MediaBackendResult<T>>`, optional. One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Scan/refresh a library scope (whole library, one section, one path, or one item) on every server of the media type that advertises `scan`, or on `--backend` only.
- **Callers:** generated CLI `orca media library scan`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> titles

## media.library.status

- **Id:** `media.library.status` (`01a2ae58-9aaa-7ab3-b3a2-8181decd85d6`), `POST /api/v1/media.library.status`
- **Source:** `projects/system-ops/src/media_seam_tools.rs:159` (`media_library_status`)
- **Args:** `media_type`: `String`, required. Media type whose backends are asked.; `backend`: `Option<String>`, optional. Ask only this backend. Omit to fan out to every capable backend.; `library`: `Option<String>`, optional. Scope to one backend-local library/section.; `path`: `Option<String>`, optional. Scope to one filesystem path.; `ids`: `Vec<String>`, optional. Scope to one item by external id `<source>:<id>`. Repeatable.; `title`: `Option<String>`, optional. Scope to one item by title.
- **Output:** `media_type`: `String`, required; `results`: `Vec<MediaBackendResult<T>>`, optional. One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** What each server of the media type holds for a scope: item count and identity-keyed entries with the editions held.
- **Callers:** generated CLI `orca media library status`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> titles

## media.library.dedupe

- **Id:** `media.library.dedupe` (`01a2ae58-9aab-7ab8-b376-49d23b3f51e3`), `POST /api/v1/media.library.dedupe`
- **Source:** `projects/system-ops/src/media_seam_tools.rs:173` (`media_library_dedupe`)
- **Args:** `media_type`: `String`, required. Media type whose backends are asked.; `backend`: `Option<String>`, optional. Ask only this backend. Omit to fan out to every capable backend.; `library`: `Option<String>`, optional. Scope to one backend-local library/section.; `path`: `Option<String>`, optional. Scope to one filesystem path.; `ids`: `Vec<String>`, optional. Scope to one item by external id `<source>:<id>`. Repeatable.; `title`: `Option<String>`, optional. Scope to one item by title.
- **Output:** `media_type`: `String`, required; `results`: `Vec<MediaBackendResult<T>>`, optional. One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Collapse duplicate copies of one identity within a scope. Each backend reports the changes it made, or under dry-run the changes it would make.
- **Callers:** generated CLI `orca media library dedupe`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> titles

## media.series.renumber

- **Id:** `media.series.renumber` (`01a2ae58-9ab7-7310-9748-c86c052bc935`), `POST /api/v1/media.series.renumber`
- **Source:** `projects/system-ops/src/media_seam_tools.rs:204` (`media_series_renumber`)
- **Args:** `media_type`: `String`, required. Media type whose backends are asked.; `backend`: `Option<String>`, optional. Ask only this backend. Omit to fan out to every capable backend.; `series`: `Option<String>`, optional. Series name (case-insensitive).
- **Output:** `media_type`: `String`, required; `results`: `Vec<MediaBackendResult<T>>`, optional. One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Rewrite a series' sequence numbers to the canonical order. Each backend reports the changes it made, or under dry-run the changes it would make.
- **Callers:** generated CLI `orca media series renumber`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> titles

## media.list

- **Id:** `media.list` (`2f2d1282-886e-7fdf-bea5-fa4fab5cda4c`), `POST /api/v1/media.list`
- **Source:** `projects/system-ops/src/media_tools.rs:60` (`media_list`)
- **Args:** `media_type`: `Option<String>`, optional. Filter to one media type (movies/tv/music/podcasts/audiobooks/ebooks/comics).; `role`: `Option<String>`, optional. Filter to one role (`downloaded_by` / `served_by`).; `limit`: `Option<u32>`, optional, default type default. Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional. Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output:** `providers`: `Vec<MediaProvider>`, optional; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Every registered media provider (app × media-type × role) and its capabilities. Empty before any media plugin has bootstrapped.
- **Callers:** generated CLI `orca media list`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/views/src/home.rs`, `projects/views/src/overviews.rs`
- **Status:** gap -> titles

## media.detail

- **Id:** `media.detail` (`1b1ca2c5-2599-7f36-ac0a-6cc305b458d5`), `POST /api/v1/media.detail`
- **Source:** `projects/system-ops/src/media_tools.rs:151` (`media_detail`)
- **Args:** `media_type`: `String`, required. Media type to resolve the relation for.; `user`: `Option<String>`, optional. Resolve reachable URL + orca-managed credentials for this user, so a device can be set up. Omit to just list the servers.
- **Output:** `media_type`: `String`, required; `downloaded_by`: `Vec<MediaProvider>`, optional. Acquirers registered for this type — capability, not fact. Empty is a legitimate answer (nothing registered yet), never an error.; `served_by`: `Vec<ServedByEntry>`, optional. Servers registered for this type. Multi-provider is normal (tv is served by BOTH plex and jellyfin).
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** The media TYPE as an entity: both halves of the served-by/downloaded-by relation at the registration level — what *can* acquire and what *can* serve it, each server with its reachable URL and, with `--user`, the orca-managed per-user credentials to set up a device. `media detail --media-type audiobooks --user skey` returns skey's username + URL for Audiobookshelf alongside the acquirers that feed it.
- **Callers:** generated CLI `orca media detail`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/media/src/lib.rs`, `projects/rollout/src/plan.rs`
- **Status:** gap -> titles

## notify.create

- **Id:** `notify.create` (`80d46826-812c-7972-80c6-fb7d7eaabd83`), `POST /api/v1/notify.create`
- **Source:** `projects/system-ops/src/notify_tools.rs:57` (`notify_create`)
- **Args:** `action`: `Option<NotifyCreateAction>`, optional. Which create action to run: `ingest` or `send`.; `source`: `Option<String>`, optional. `send`: origin, e.g. `unraid@<host>` or `diagnostics:proxmox`.; `severity`: `Option<String>`, optional. `send`: severity `info`|`warn`|`error`|`critical`. Defaults to `info`.; `title`: `Option<String>`, optional. `send`: notification title.; `body`: `Option<String>`, optional. `send`: optional body.; `class`: `Option<String>`, optional. `send`: event class — `heartbeat`|`drift`|`rotation`|`lifecycle`|`alert`| `approval`. Defaults to `alert`.; `host`: `Option<String>`, optional. `send`: host this event is about (not necessarily this host).; `click`: `Option<String>`, optional. `send`: optional tap-through URL surfaced as the click target.
- **Output:** variant `Ingest(crate::notify_ingest::IngestReport)`; variant `Send(notifications::notify_send::NotifySendOutput)`
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** `action=ingest` polls every registered external source and reconciles what they report into alerts; `action=send` fires an ephemeral event through the installed dispatcher (no persistent state). Alerts themselves are the `alerts` resource.
- **Callers:** generated CLI `orca notify create`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/wire_compat.rs`, `projects/system-ops/src/notify_tools.rs (tests)`
- **Status:** gap -> alerts.create / alerts.patch

## notify.update

- **Id:** `notify.update` (`64956298-2fde-7edf-bba9-6b1f3e1d15b2`), `POST /api/v1/notify.update`
- **Source:** `projects/system-ops/src/notify_tools.rs:93` (`notify_update`)
- **Args:** `tool_registry` (defined outside this slice)
- **Output:** `crate` (defined outside this slice)
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Run the diagnostics→alerts reconcile pass: every open diagnostics finding is raised as an alert and every alert whose finding cleared is dismissed.
- **Callers:** generated CLI `orca notify update`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** gap -> alerts.create / alerts.patch

## system.profile

- **Id:** `system.profile` (`ec310f9d-be43-7f5b-b5de-7aeb091bc0b0`), `POST /api/v1/system.profile`
- **Source:** `projects/system-ops/src/profile_tool.rs:34` (`system_profile`)
- **Args:** `plugin`: `String`, required. Plugin to profile (its `target_software`, e.g. `docker`).; `off`: `bool`, optional, default false. Turn profiling OFF for the plugin instead of on. The plugin runs stock again after its next respawn.
- **Output:** `plugin`: `String`, required. The plugin the flag was set for.; `enabled`: `bool`, optional, default false. Whether instrumentation is now enabled for the plugin.; `prof_dir`: `Option<String>`, optional. Directory heap-profile dumps land in once the plugin respawns with profiling active. `None` if no state dir could be resolved.; `respawned`: `bool`, optional, default false. Whether this call respawned the plugin. Currently always `false` — the operator restarts the plugin to activate (toggle+restart contract).; `recipe`: `String`, required. Human-readable next step + the `jeprof` collect/diff recipe.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Toggle heap profiling for a plugin. Takes effect on the plugin's next spawn.
- **Callers:** generated CLI `orca system profile`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/server/tests/integration/http_api_v1.rs`, `projects/system-ops/src/profile_tool.rs (tests)`
- **Status:** gap -> activities / alerts (system diagnostics)

## system.refusal_detail

- **Id:** `system.refusal_detail` (`a39f758a-f1d7-7596-a450-8c89e4964733`), `POST /api/v1/system.refusal_detail`
- **Source:** `projects/system-ops/src/refusal_tools.rs:16` (`system_refusal_detail`)
- **Args:** `enabled`: `Option<bool>`, optional. Turn refusal detail on (`true`) or off (`false`). Omit to read the current setting.
- **Output:** `enabled`: `bool`, optional, default false
- **Flags:** role="admin"
- **Behaviour:** Read or set whether refusals on this host include their reason. Off by default and only possible in a development build; the reason always goes to the audit log.
- **Callers:** generated CLI `orca system refusal_detail`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/server/src/serve/middleware.rs`
- **Status:** gap -> activities / alerts (system diagnostics)

## security.scan

- **Id:** `security.scan` (`818631a1-8737-7cb6-8118-70e7d8e94e23`), `POST /api/v1/security.scan`
- **Source:** `projects/system-ops/src/security/mod.rs:82` (`security_scan`)
- **Args:** `unit_id`: `Id`, required; `scanner`: `Option<String>`, optional
- **Output:** `member_id`: `String`, required; `unit_id`: `Id`, required; `scanners`: `Vec<ScannerOutcome>`, optional
- **Flags:** role="admin", core_planned=true
- **Behaviour:** Run registered security scanners against one unit and record their findings on this system. Requires the daemon.
- **Callers:** generated CLI `orca security scan`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> alerts (security scan findings)

## system.telemetry.list

- **Id:** `system.telemetry.list` (`31981f67-600f-7c25-8e03-4cac4bf1115c`), `POST /api/v1/system.telemetry.list`
- **Source:** `projects/system-ops/src/telemetry_tools.rs:100` (`system_telemetry_list`)
- **Args:** `peer_id`: `Option<()>`, optional, default type default. Refused with a 400 unless null: `peerId` is declared so it is never mistaken for a routing target that would answer with this system's rows; another system's telemetry is read with `id`. Null is accepted because clients that serialize an unset optional `peerId` send it.; `id`: `Option<SystemId>`, optional. Read ONE system's telemetry, by its id (the stable `machineId` UUID). Omit for this system.; `since_unix`: `Option<i64>`, optional. Return only rows with `snapshot_at_unix > since_unix`. Omit for the full retained history (capped in storage).; `limit`: `Option<u32>`, optional. Maximum rows to return. Defaults to 256 — a day at 1/min with room to spare; pass lower for sparkline-style queries.
- **Output:** `TelemetrySnapshots` (unit)
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Per-host snapshot timeseries, newest-first. Latest snapshot is already on `system.list` (each member row enriches its `system` field from the same `host_status` table), so this verb is the timeseries tail behind it.
- **Callers:** generated CLI `orca system telemetry list`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/system-ops/src/telemetry_tools.rs (tests)`
- **Status:** gap -> activities / alerts (system diagnostics)

## ci.runner.env.set

- **Id:** `ci.runner.env.set` (`01a2b997-1dcf-749d-b386-20d6cec0cb44`), `POST /api/v1/ci.runner.env.set`
- **Source:** `projects/system-storage/src/ci_runner_env.rs:859` (`ci_runner_env_set`)
- **Args:** `set`: `Vec<EnvAssignment>`, optional. `KEY=VALUE` to set in `runner.envs`; repeatable.; `unset`: `Vec<String>`, optional. Key to remove from `runner.envs`; repeatable.; `endpoint`: `Option<String>`, optional. Forge endpoint the runner is registered with, as the forge plugin names it (`orca gitea list`). Its address must match the runner's registration. Without it the forge cannot be asked whether the runner is idle, so the restart is left pending.; `forge`: `Option<String>`, optional. Forge plugin to ask, when more than one reports runner status.; `idle_timeout_secs`: `Option<u64>`, optional. How long to wait for the forge to report the runner idle before leaving the restart pending. Default 600.
- **Output:** variant `Plan(Box<ExecutionPlan>)`; variant `Report(CiRunnerEnvReport)`
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Set or remove allowlisted keys (`CI_TARGET_CACHE_*`, `SCCACHE_*`, `CARGO_TERM_*`, `CARGO_INCREMENTAL`, `RUST_BACKTRACE`, `RUST_LOG`; never a key naming a token, secret, key, password or credential) in this system's act_runner `runner.envs`, then restart the runner so jobs see them. The config is edited as text, so comments and ordering survive, and written atomically with its existing mode; a root-owned config is edited by orca's privileged helper, which takes only the key changes and refuses any edit outside `runner.envs` or a group/world-writable or setuid file. Values are never reported. The restart happens only once the forge plugin, asked through the endpoint whose address matches the runner's registration, reports the runner idle, waiting up to `idleTimeoutSecs`; a busy, offline or unknown runner is left with the restart pending. The service is the OpenRC service, systemd unit or launchd agent whose definition references the runner's config directory. `dryRun` returns the plan and changes nothing.
- **Callers:** generated CLI `orca ci runner env set`, MCP, `docs/README.md`, `docs/ci-runner-env.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** gap -> activities

## disk.guard.config.upsert

- **Id:** `disk.guard.config.upsert` (`019b5c6e-0a41-7d2c-9b6e-3f1a8c2d4e51`), `POST /api/v1/disk.guard.config.upsert`
- **Source:** `projects/system-storage/src/disk_guard.rs:377` (`disk_guard_config_upsert`)
- **Args:** `scope`: `Option<String>`, optional. `fleet`, `class:<name>` or `member:<id>`; the most specific scope's row applies whole. Defaults to this member.; `config`: `DiskGuardConfig`, required
- **Output:** `scope`: `String`, required; `config`: `DiskGuardConfig`, required; `warning`: `Option<String>`, optional
- **Flags:** role="admin"
- **Behaviour:** Replace the low-disk monitor and cleanup config at one scope: free-space thresholds, the dev roots searched for build output and worktrees, cache locations and budgets, and whether the safe cleanup classes may run on their own at critical level.
- **Callers:** generated CLI `orca disk guard config upsert`, MCP, `docs/disk-guard.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-lifecycle/src/config_tools.rs`, `projects/system-lifecycle/src/maintenance.rs`
- **Status:** gap -> alerts (disk guard) + activities (cleanup)

## disk.cleanup

- **Id:** `disk.cleanup` (`019b5c6e-0a41-7d2c-9b6e-3f1a8c2d4e52`), `POST /api/v1/disk.cleanup`
- **Source:** `projects/system-storage/src/disk_guard.rs:1346` (`disk_cleanup`)
- **Args:** `classes`: `Vec<CleanupClass>`, optional. Which classes to plan; repeatable. Empty means every class except `worktrees`, which is planned only when named.; `items`: `Vec<PinnedItem>`, optional. The exact items a dry run pinned. The plan fills these in and `activities.patch` replays them; without items the verb only plans.
- **Output:** variant `Plan(Box<ExecutionPlan>)`; variant `Report(DiskCleanupReport)`
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Plan freeing disk space on this system from rebuildable data only: Rust `target/` output under the dev roots idle for `idleDays` (skipping any whose cargo lock is held, whose checkout a build process works in, or whose checkout has uncommitted changes), CI slots beyond the cache budget oldest first, sccache trimmed oldest first to its budget, the Go build cache, npm's cache and unreferenced pnpm packages, and, only when `worktrees` is named, clean idle worktrees whose branch is merged into the remote default branch. The plan pins every item with its size and last use; `activities.patch` removes only those, re-checking each and skipping any that changed. Without pinned items the verb only plans. Never touches VM disks, user data or anything outside the configured roots, and refuses to run as root.
- **Callers:** generated CLI `orca disk cleanup`, MCP, `docs/README.md`, `docs/disk-guard.md`, `docs/planned/plugin-seams.md`, `docs/quick-view.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/system-lifecycle/src/maintenance.rs`
- **Status:** built -> `POST /v1/systems/{id}/repair` (kind `disk_cleanup`)

## disk.logs.repair

- **Id:** `disk.logs.repair` (`01a2b640-afaa-7b92-b438-400de492c954`), `POST /api/v1/disk.logs.repair`
- **Source:** `projects/system-storage/src/log_guard.rs:1072` (`disk_logs_repair`)
- **Args:** `actions`: `Vec<LogAction>`, optional. The exact repairs a dry run pinned. Without actions the verb audits and plans every repair the findings name; `activities.patch` replays them.
- **Output:** variant `Plan(Box<ExecutionPlan>)`; variant `Report(LogRepairReport)`
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Plan, then apply, repairs for runaway logs on this system: set the engine's log default (`logMaxSizeMb` x `logMaxFiles`) and restart the engine through its runtime adapter, truncate oversized container logs in place without stopping the container, recreate containers through their runtime adapter so they take the bounded options, cap and vacuum journald, add logrotate coverage for unrotated `/var/log` files, lower a verbose app's log level through its `app_logs` provider, prune act_runner cache entries by age, and restart a runner holding deleted files open only while no `GITEA-ACTIONS-TASK-*` container runs. Without pinned actions the verb only plans; `activities.patch` replays exactly the pinned actions, and host repairs are re-checked as root.
- **Callers:** generated CLI `orca disk logs repair`, MCP, `docs/disk-guard.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/inventory-tests/tests/integration/id_args.rs`, `projects/system-lifecycle/src/maintenance.rs`
- **Status:** built -> `POST /v1/systems/{id}/repair` (kind `log_repair`)

## host.inventory

- **Id:** `host.inventory` (`01a2bdc8-d66b-71da-964f-27bd42acc9e6`), `POST /api/v1/host.inventory`
- **Source:** `projects/system-storage/src/reclaim/tools.rs:69` (`read_host_inventory`)
- **Args:** `provider`: `Option<String>`, optional. Ask only this provider. Omit to ask every provider on this host.
- **Output:** `inventories`: `Vec<HostInventory>`, optional; `errors`: `Vec<ProviderError>`, optional, default type default
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Every container, image, volume, network and build cache record on this host's engines: state (including never started), age, unique and shared size, owner, what uses it, and why a provider protects it.
- **Callers:** generated CLI `orca host inventory`, MCP, `docs/host-reclaim.md`, `docs/planned/README.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> activities (host inventory/usage)

## host.usage

- **Id:** `host.usage` (`01a2bdc8-d66c-7f7f-9b92-b18bfb17bb36`), `POST /api/v1/host.usage`
- **Source:** `projects/system-storage/src/reclaim/tools.rs:89` (`read_host_usage`)
- **Args:** `provider`: `Option<String>`, optional. Ask only this provider. Omit to ask every provider on this host.
- **Output:** `usage`: `Vec<HostUsage>`, optional; `errors`: `Vec<ProviderError>`, optional, default type default
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Filesystem capacity and per-kind engine totals (count, active, size, reclaimable) for this host's engines.
- **Callers:** generated CLI `orca host usage`, MCP, `docs/host-reclaim.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> activities (host inventory/usage)

## reclaim.plan

- **Id:** `reclaim.plan` (`01a2bdc8-d66d-7b9b-b293-a5b6825b88f6`), `POST /api/v1/reclaim.plan`
- **Source:** `projects/system-storage/src/reclaim/tools.rs:106` (`reclaim_plan`)
- **Args:** `provider`: `Option<String>`, optional. Ask only this provider. Omit to ask every provider on this host.
- **Output:** `policy`: `ReclaimPolicy`, required; `providers`: `Vec<ProviderReclaim>`, optional
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Classify every resource on this host against the reclaim policy: what it would remove under which rule, what it keeps and why, and the bytes it expects to free. Resources a removed container frees are reconsidered when the policy is applied.
- **Callers:** generated CLI `orca reclaim plan`, MCP, `docs/host-reclaim.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/reclaim/monitor.rs`
- **Status:** gap -> activities (reclaim plan/apply runs) + alerts (monitor)

## reclaim.apply

- **Id:** `reclaim.apply` (`01a2bdc8-d66e-713a-b90f-19a03d14d23a`), `POST /api/v1/reclaim.apply`
- **Source:** `projects/system-storage/src/reclaim/tools.rs:121` (`reclaim_apply`)
- **Args:** `provider`: `Option<String>`, optional. Ask only this provider. Omit to ask every provider on this host.
- **Output:** `policy`: `ReclaimPolicy`, required; `providers`: `Vec<ProviderReclaim>`, optional
- **Flags:** role="admin"
- **Behaviour:** Apply the reclaim policy on this host. Each kind is re-inventoried and re-classified right before removal, so nothing removed was decided from a stale list; then the build cache is shrunk to its cap. Reports what was removed, what the engine refused, and the bytes measured freed. With dryRun it returns the plan and removes nothing.
- **Callers:** generated CLI `orca reclaim apply`, MCP, `docs/host-reclaim.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/reclaim/monitor.rs`
- **Status:** gap -> activities (reclaim plan/apply runs) + alerts (monitor)

## reclaim.monitor

- **Id:** `reclaim.monitor` (`01a2bdc8-d66f-76f3-8f50-6e4163367ec7`), `POST /api/v1/reclaim.monitor`
- **Source:** `projects/system-storage/src/reclaim/tools.rs:137` (`reclaim_monitor`)
- **Args:** `provider`: `Option<String>`, optional. Ask only this provider. Omit to ask every provider on this host.
- **Output:** `schedule_hours`: `Option<u64>`, optional. Hours between unattended runs; absent when the host has not opted in.; `last_run_at`: `Option<i64>`, optional. When the policy last ran on its own since the daemon started, unix seconds.; `findings`: `Vec<Finding>`, optional
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Findings for this host: filesystems below the free-space thresholds and engines holding more reclaimable space than the policy allows, each with the reclaim that fixes it, plus whether and when the policy runs on its own.
- **Callers:** generated CLI `orca reclaim monitor`, MCP, `docs/host-reclaim.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> activities (reclaim plan/apply runs) + alerts (monitor)

## reclaim.policy.show

- **Id:** `reclaim.policy.show` (`01a2bdc8-d670-7fa5-9134-a7a175e97ac4`), `POST /api/v1/reclaim.policy.show`
- **Source:** `projects/system-storage/src/reclaim/tools.rs:150` (`reclaim_policy_show`)
- **Args:** `tool_registry` (defined outside this slice)
- **Output:** `dangling_images`: `Option<bool>`, optional. Remove untagged images. Default true.; `dangling_volumes`: `Option<bool>`, optional. Remove anonymous volumes nothing mounts. Default true.; `never_started_hours`: `Option<u64>`, optional. Remove containers created but never started once this many hours old. 0 turns the rule off. Default 24.; `unused_container_days`: `Option<u64>`, optional. Remove stopped containers nothing owns once unused this many days. 0 turns the rule off. Default 14.; `unused_image_days`: `Option<u64>`, optional. Remove tagged images no container uses once unused this many days, beyond the newest kept per repository. 0 turns the rule off. Default 30.; `keep_tags_per_repo`: `Option<u64>`, optional. Newest tagged images kept per repository regardless of age. Default 2.; `orphan_volume_days`: `Option<u64>`, optional. Remove named volumes nothing owns or mounts once this many days old. 0 turns the rule off. Default 7.; `unused_networks`: `Option<bool>`, optional. Remove networks nothing owns or uses. Default true.; `build_cache_keep_bytes`: `Option<u64>`, optional. Shrink the build cache to this many bytes. Default 10 GiB.; `protect`: `Vec<String>`, optional, default type default. Ids, names, image references or owner names never removed.; `schedule_hours`: `Option<u64>`, optional. Run this policy on its own every this many hours. Absent or 0: never runs unattended.; `warn_free_pct`: `Option<u8>`, optional. Warn when a filesystem has less than this percent free. Default 15.; `crit_free_pct`: `Option<u8>`, optional. Critical when a filesystem has less than this percent free. Default 5.; `warn_reclaimable_bytes`: `Option<u64>`, optional. Warn when the policy could reclaim at least this many bytes. Default 20 GiB.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** The reclaim policy in effect on this host: the most specific stored scope's policy, absent fields taking their defaults.
- **Callers:** generated CLI `orca reclaim policy show`, MCP, `docs/host-reclaim.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> activities (reclaim plan/apply runs) + alerts (monitor)

## reclaim.policy.upsert

- **Id:** `reclaim.policy.upsert` (`01a2bdc8-d671-79ed-bbdb-e51bc31e50ad`), `POST /api/v1/reclaim.policy.upsert`
- **Source:** `projects/system-storage/src/reclaim/tools.rs:179` (`reclaim_policy_upsert`)
- **Args:** `scope`: `Option<String>`, optional. `fleet`, `class:<name>` or `member:<id>`; the most specific scope's policy applies whole. Defaults to this member.; `policy`: `ReclaimPolicy`, required
- **Output:** `scope`: `String`, required; `policy`: `ReclaimPolicy`, required; `warning`: `Option<String>`, optional
- **Flags:** role="admin"
- **Behaviour:** Replace the reclaim policy at one scope. Setting `scheduleHours` opts this host into reclaiming on its own on that interval.
- **Callers:** generated CLI `orca reclaim policy upsert`, MCP, `docs/host-reclaim.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> activities (reclaim plan/apply runs) + alerts (monitor)

## storage.lock

- **Id:** `storage.lock` (`621150d1-a3be-7c2f-b5d1-cae334483184`), `POST /api/v1/storage.lock`
- **Source:** `projects/system-storage/src/storage_lease.rs:288` (`storage_lock`)
- **Args:** `path`: `String`, required; `holder`: `String`, required. Who holds the lease, e.g. a job or user name.; `ttl_secs`: `Option<u64>`, optional, default type default. Lease length. Default 1h; capped by the quota config's `maxLeaseSecs` (default 24h).
- **Output:** `id`: `utils::id::Id`, required; `path`: `String`, required; `holder`: `String`, required; `expires_unix`: `u64`, required
- **Flags:** role="admin"
- **Behaviour:** Lease a path on this member so the storage quota janitor leaves it, everything under it and anything containing it alone until the lease expires or is unlocked. Without orca, holding an exclusive flock on an `.orca-in-use` file inside a directory protects it the same way.
- **Callers:** generated CLI `orca storage lock`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/storage_quota.rs`, `projects/system-storage/src/storage_lease.rs (tests)`
- **Status:** gap -> shares (list/detail/lock/unlock)

## storage.unlock

- **Id:** `storage.unlock` (`88403315-1d1b-7b54-91ba-dab093f0eb53`), `POST /api/v1/storage.unlock`
- **Source:** `projects/system-storage/src/storage_lease.rs:316` (`storage_unlock`)
- **Args:** `id`: `utils::id::Id`, required. The lease id, from `storage lock`.
- **Output:** `id`: `utils::id::Id`, required; `path`: `String`, required; `holder`: `String`, required; `expires_unix`: `u64`, required
- **Flags:** role="admin"
- **Behaviour:** Release a storage lease by id.
- **Callers:** generated CLI `orca storage unlock`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> shares (list/detail/lock/unlock)

## storage.lock.reset

- **Id:** `storage.lock.reset` (`53f7d38b-c2cc-7af2-b312-f5bcd4dd7e71`), `POST /api/v1/storage.lock.reset`
- **Source:** `projects/system-storage/src/storage_lease.rs:340` (`storage_lock_reset`)
- **Args:** `StorageLockResetArgs` (no fields)
- **Output:** `moved_to`: `String`, required. Where the unreadable lease file now lives.
- **Flags:** role="admin", risk="high"
- **Behaviour:** Move a corrupt lease file aside (as a uniquely named `.corrupt` file) and start with no leases. Every lease it held is dropped.
- **Callers:** generated CLI `orca storage lock reset`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> shares (lease state + reset action)

## storage.lock.list

- **Id:** `storage.lock.list` (`3bb02849-a534-719b-9c2e-0b7df66b408a`), `POST /api/v1/storage.lock.list`
- **Source:** `projects/system-storage/src/storage_lease.rs:392` (`storage_lock_list`)
- **Args:** `StorageLockListArgs` (no fields)
- **Output:** `active`: `Vec<Lease>`, optional; `expired`: `Vec<Lease>`, optional. Leases past their expiry; they protect nothing and are dropped by the next executing quota run.; `covering_root`: `Vec<Lease>`, optional, default type default. Active leases at or above a quota root; they protect nothing. Empty when the quota config cannot be loaded.
- **Flags:** role="admin"
- **Behaviour:** Storage leases on this member.
- **Callers:** generated CLI `orca storage lock list`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> shares (lease state + reset action)

## storage.quota.list

- **Id:** `storage.quota.list` (`a5c6b426-8219-71c6-94be-9b225cbedcd9`), `POST /api/v1/storage.quota.list`
- **Source:** `projects/system-storage/src/storage_quota.rs:2049` (`storage_quota_list`)
- **Args:** `StorageQuotaListArgs` (no fields)
- **Output:** `configured`: `bool`, optional, default false; `enabled`: `bool`, optional, default false; `layers`: `Vec<String>`, optional, default type default. Scopes the effective config was merged from, least specific first.; `ignored_layers`: `Vec<String>`, optional, default type default. Stored scopes skipped because their writer could not be trusted, as `name@owner`.; `floor_pct`: `u8`, required; `refused_bases`: `Vec<RefusedRoot>`, optional, default type default; `classes`: `Vec<ClassReport>`, optional; `volumes`: `Vec<VolumeReport>`, optional
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Usage of each declared path class against its budget, and free space of every volume a root lives on against the free floor. Reads only; results are cached for a minute.
- **Callers:** generated CLI `orca storage quota list`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`
- **Status:** gap -> shares (quota fields + enforce action)

## storage.quota.enforce

- **Id:** `storage.quota.enforce` (`a0634e73-477a-7da8-bb06-9a57462373b9`), `POST /api/v1/storage.quota.enforce`
- **Source:** `projects/system-storage/src/storage_quota.rs:2623` (`storage_quota_enforce`)
- **Args:** `StorageQuotaEnforceArgs` (no fields)
- **Output:** `dry_run`: `bool`, optional, default false; `evictions`: `Vec<Eviction>`, optional; `freed_bytes`: `u64`, required; `floor_shortfalls`: `Vec<FloorShortfall>`, optional, default type default; `build_cache`: `Vec<BuildCachePrune>`, optional, default type default; `dangling_images`: `Vec<DanglingImagePrune>`, optional, default type default; `refused_bases`: `Vec<RefusedRoot>`, optional, default type default. Configured bases refused on this member; nothing under them was considered.; `refused_roots`: `Vec<RefusedRoot>`, optional, default type default; `expired_leases`: `Vec<crate::storage_lease::Lease>`, optional, default type default. Storage leases past their expiry: listed on a dry run, dropped otherwise.
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Delete items older than their class's max age, then least-recently-used items in rebuildable path classes (`cargo-target`, `ci-cache`, `sccache`, `tmp`) until every class is within budget, then (bounded by min age and per-run caps) until every volume is above the free floor. Never touches anything outside a declared root, and skips items whose cargo/CI lock is held. With `buildCacheKeepBytes` set, also prunes the build cache of every container runtime that supports it; with `pruneDanglingImages`, removes their dangling images. `dryRun` lists exactly what would be deleted and deletes nothing.\n\nEach directory item is renamed to a tombstone while its cargo/CI locks are held, so a build that starts after that recreates the item fresh rather than writing into the tree being deleted. An item modified after the scan but before its removal begins is skipped; a writer that holds no lock while the item is being removed is not protected. Tombstones left by an interrupted run are deleted on the next executing run.
- **Callers:** generated CLI `orca storage quota enforce`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** gap -> shares (quota fields + enforce action)

## storage.quota.config.upsert

- **Id:** `storage.quota.config.upsert` (`f07add29-6e28-79d9-9991-cde35314c510`), `POST /api/v1/storage.quota.config.upsert`
- **Source:** `projects/system-storage/src/storage_quota.rs:2754` (`storage_quota_config_upsert`)
- **Args:** `scope`: `Option<String>`, optional. `fleet`, `class:<name>` (e.g. `class:ci-runner`) or `member:<id>`; the most specific scope wins per field and per path class. Defaults to this member.; `config`: `QuotaConfig`, required
- **Output:** `scope`: `String`, required; `config`: `QuotaConfig`, required; `warning`: `Option<String>`, optional
- **Flags:** role="admin"
- **Behaviour:** Replace the storage quota config at one scope after validating it: bases may not be `/`, `$HOME`, its ancestors or system directories (fleet and class bases are checked for shape only, as existence is per member), the floor is capped at 90%, and every root must be a valid path or glob. Only rows this member wrote count; replicated rows are ignored.
- **Callers:** generated CLI `orca storage quota config upsert`, MCP, `docs/dev/06-dev-mode.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-lifecycle/src/config_tools.rs`, `projects/system-storage/src/storage_quota.rs (tests)`
- **Status:** gap -> shares (quota fields + enforce action)

## storage.list

- **Id:** `storage.list` (`746683d1-ae6a-7700-8768-1fe33e50ea13`), `POST /api/v1/storage.list`
- **Source:** `projects/system-storage/src/storage_tools.rs:159` (`storage_list`)
- **Args:** `limit`: `Option<u32>`, optional, default type default. Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional. Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output:** `providers`: `Vec<StorageProvider>`, optional; `next_cursor`: `Option<String>`, optional. Opaque cursor for the next page, or absent on the last page.; `total`: `Option<u64>`, optional. Total providers across all pages.
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Every storage backend registered with this daemon, with the capabilities each advertises. Empty before any storage adapter has bootstrapped.
- **Callers:** generated CLI `orca storage list`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/storage/src/lib.rs`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** gap -> shares (list/detail/lock/unlock)

## storage.replication.detail

- **Id:** `storage.replication.detail` (`52923f31-71e9-76c9-88ab-d4ab9f88118e`), `POST /api/v1/storage.replication.detail`
- **Source:** `projects/system-storage/src/storage_tools.rs:211` (`storage_replication_detail`)
- **Args:** `name`: `String`, required. The relationship's role label (the `replications` PK).
- **Output:** `relationship`: `crate::replication::ReplicationEntry`, required. The relationship config row — provider/folder, mode, members and routes.; `status`: `Option<storage::ReplicationStatus>`, optional. Observed sync health with per-member detail, resolved on read. `None` = unknown (no provider registered, or the relationship's provider has no adapter loaded).
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Detail for one replication relationship, folding in its observed [`ReplicationStatus`](storage::ReplicationStatus) with per-member mode, connection, state and errors, resolved host-local on read.
- **Callers:** generated CLI `orca storage replication detail`, MCP, `docs/storage-seam.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** gap -> shares (replication health on get; reconcile/repair as shares.patch action)

## storage.replication.reconcile

- **Id:** `storage.replication.reconcile` (`01a2bb38-2d3b-7ae9-b8b0-dd7dd77549b1`), `POST /api/v1/storage.replication.reconcile`
- **Source:** `projects/system-storage/src/storage_tools.rs:300` (`storage_replication_reconcile`)
- **Args:** `name`: `String`, required. The relationship's role label (the `replications` PK).
- **Output:** `change`: `Option<storage::ReplicationChange>`, optional. What the provider changed. Absent on a dry run.; `audit`: `storage::ReplicationAudit`, required. The audit after the change (before it, on a dry run).
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Put the provider in the relationship's declared mode: set each member's mode, share the folder with every member and connect them. `dryRun` returns the audit findings reconcile would fix without changing anything.
- **Callers:** generated CLI `orca storage replication reconcile`, MCP, `docs/storage-seam.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** gap -> shares (replication health on get; reconcile/repair as shares.patch action)

## storage.replication.repair

- **Id:** `storage.replication.repair` (`01a2bb38-2d3e-71a2-8517-91fac30719ab`), `POST /api/v1/storage.replication.repair`
- **Source:** `projects/system-storage/src/storage_tools.rs:371` (`storage_replication_repair`)
- **Args:** `name`: `String`, required. The relationship's role label (the `replications` PK).; `action`: `StorageReplicationRepairAction`, required. `rescan` rescans the folder on every member; `clear_errors` retries failed pulls and clears the errors list; `recreate_path` creates the folder path where it is missing.
- **Output:** `change`: `Option<storage::ReplicationChange>`, optional. What the provider changed. Absent on a dry run.; `audit`: `storage::ReplicationAudit`, required. The audit after the change (before it, on a dry run).
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Apply one repair to a replicated folder on every member: `rescan`, `clear_errors` (retry and clear pull errors) or `recreate_path` (create a missing folder path). Returns the change and the audit afterwards. `dryRun` returns the current audit without changing anything.
- **Callers:** generated CLI `orca storage replication repair`, MCP, `docs/storage-seam.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** gap -> shares (replication health on get; reconcile/repair as shares.patch action)

## storage.exports

- **Id:** `storage.exports` (`7f4a89c9-1f1a-70d7-85f5-cd1e7cbe2036`), `POST /api/v1/storage.exports`
- **Source:** `projects/system-storage/src/storage_tools.rs:435` (`storage_exports`)
- **Args:** `provider`: `Option<String>`, optional. Restrict enumeration to a single backend by provider name. Empty = all backends that advertise the `exports` capability.
- **Output:** `exports`: `Vec<ExportRow>`, optional; `errors`: `Vec<StorageBackendError>`, optional. Per-backend enumeration errors (non-fatal), keyed by provider name, so a single unreachable backend doesn't blank the whole listing.
- **Flags:** remote_admin=true
- **Behaviour:** What this host *serves* to the network — the NFS/SMB server exports each registered backend publishes, distinct from the shares it mounts. Backends that don't advertise the `exports` capability are skipped; per-backend failures are collected into `errors` rather than failing the whole call. Empty until a backend implements `list_exports` (nfs reading `/etc/exports` / `showmount -e`, unraid reading share config).
- **Callers:** generated CLI `orca storage exports`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by `shares.list` (filter `exported`)

## storage.export.update

- **Id:** `storage.export.update` (`fe877334-2f3e-72f1-ab54-d88bf1ca80cc`), `POST /api/v1/storage.export.update`
- **Source:** `projects/system-storage/src/storage_tools.rs:550` (`storage_export_update`)
- **Args:** `provider`: `String`, required; `path`: `String`, required; `clients`: `Vec<String>`, optional; `options`: `Vec<String>`, optional; `fsid`: `Option<String>`, optional; `allow_unsafe`: `bool`, optional, default false. DANGEROUS: permits `no_root_squash`, `insecure`, `no_all_squash`, fsid `0`/`root` and clients wider than /24 (v4) or /64 (v6).
- **Output:** `provider`: `String`, required; `path`: `String`, required; `dry_run`: `bool`, optional, default false; `before`: `Option<ExportRow>`, optional; `after`: `Option<ExportRow>`, optional
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Create or replace the export at `path` on `provider`. Clients must be IP addresses or CIDRs no wider than /24 (v4) or /64 (v6) unless `allowUnsafe`; options come from an allowlist. `dryRun` returns the before/after without writing.
- **Callers:** generated CLI `orca storage export update`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by shares.patch (exported)

## storage.export.delete

- **Id:** `storage.export.delete` (`456e9f57-31b6-7b4b-a9fa-ae456d658292`), `POST /api/v1/storage.export.delete`
- **Source:** `projects/system-storage/src/storage_tools.rs:601` (`storage_export_delete`)
- **Args:** `provider`: `String`, required; `path`: `String`, required
- **Output:** `provider`: `String`, required; `path`: `String`, required; `dry_run`: `bool`, optional, default false; `before`: `Option<ExportRow>`, optional; `after`: `Option<ExportRow>`, optional
- **Flags:** role="admin", core_planned=false, dry_run_aware=true
- **Behaviour:** Withdraw the export at `path` on `provider`; the data is left untouched. `dryRun` returns the before/after without writing.
- **Callers:** generated CLI `orca storage export delete`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by shares.patch (exported)

## storage.mount.update

- **Id:** `storage.mount.update` (`edda9b45-5ac2-7c10-ad86-453cfe384657`), `POST /api/v1/storage.mount.update`
- **Source:** `projects/system-storage/src/storage_tools.rs:1128` (`storage_mount_update`)
- **Args:** `action`: `Option<StorageMountAction>`, optional. Imperative action. Omit to edit the `mounts` placement row (CRUD update).; `id`: `Option<Id>`, optional. Placement uuidv7 `id` (the row PK). With `action` omitted, the row to edit. With `action=apply` or `action=unmount`, the placement being ADDRESSED: orca acts on the host that row declares as its owner, not on whichever daemon took the call (#647).; `name`: `Option<String>`, optional. New per-host `name` label for this placement (unique per `host`).; `share_id`: `Option<Id>`, optional. New `shares.id` this placement mounts.; `host`: `Option<SystemId>`, optional. New target host (system id) for this placement.; `target`: `Option<String>`, optional. New absolute mountpoint on `host`; also the `action=unmount` target. With `action=unmount --id`, optional — it defaults to the addressed placement's own target, and overrides it when given.; `remount_policy`: `Option<String>`, optional. New serialized remount policy for this placement.; `enabled`: `Option<bool>`, optional. Enable/disable this placement.; `trigger`: `Option<bool>`, optional. `action=apply`: immediately trigger each declared mountpoint after rendering so shares come up now. Defaults to true.; `provider`: `Option<String>`, optional. `action=unmount`: backend provider name (e.g. `nfs`, `smb`).; `health_timeout_secs`: `Option<u64>`, optional. `action=recover`: per-target liveness-probe timeout in seconds. Defaults to 5.
- **Output:** variant `Edit(StorageMountEditOutput)`; variant `Apply(StorageMountOutput)`; variant `Unmount(MountOutcome)`; variant `Recover(StorageRecoverOutput)`
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Edit a mount placement or drive one of the mount imperatives. `action` omitted → PATCH the `mounts` placement row (CRUD); `apply` / `unmount` / `recover` → the autofs-backed imperatives, byte-for-byte unchanged.
- **Callers:** generated CLI `orca storage mount update`, MCP, `docs/design/nfs-share-model.md`, `docs/planned/README.md`, `docs/planned/storage-serving-followups.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/server/tests/integration/http_api_v1.rs`, `projects/system-storage/src/mount_converge.rs`, `projects/views/src/storage.rs`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by shares.patch (mounts placements)

## storage.mount.list

- **Id:** `storage.mount.list` (`9c2c2710-8fb8-78bd-aefd-6d937d5b465a`), `POST /api/v1/storage.mount.list`
- **Source:** `projects/system-storage/src/storage_tools.rs:1217` (`storage_mount_list`)
- **Args:** `host`: `Option<SystemId>`, optional. Restrict to placements targeting a single host (system id). Omit for all.
- **Output:** `Vec` (defined outside this slice)
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Every mount placement, oldest-authored order stable by `(host, name)`, as a plain array of the reference-object view. Optionally scoped to one host.\n\nLiveness for a placement is host-LOCAL to its owner and never replicates, so this read answers each foreign owner's own view from a per-system cache that refreshes in the background — an owner not yet heard from, or unreachable, renders `Unknown` rather than a stale column.
- **Callers:** generated CLI `orca storage mount list`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/views/src/storage.rs`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by shares.patch (mounts placements)

## storage.mount.detail

- **Id:** `storage.mount.detail` (`b0cd196f-e9e4-77e0-ac69-673bbcdafeef`), `POST /api/v1/storage.mount.detail`
- **Source:** `projects/system-storage/src/storage_tools.rs:1273` (`storage_mount_detail`)
- **Args:** `id`: `Option<Id>`, optional. Placement uuidv7 `id`. Preferred; unambiguous.; `host`: `Option<SystemId>`, optional. Host (system id) — with `--name`, resolves the per-host-unique placement.; `name`: `Option<String>`, optional. Per-host `name` label — with `--host`, resolves the placement.
- **Output:** `id`: `String`, required; `name`: `String`, required; `share`: `MountRef`, required; `host`: `MountRef`, required; `target`: `String`, required; `remount_policy`: `Option<storage::RemountPolicy>`, optional; `health`: `storage::MountHealth`, required. Last-known liveness, written by the convergence tick — the STORED value, never a live probe (the read path takes no fan-out).; `routes`: `Vec<MountRoute>`, optional. The share's canonical routes (failover candidates), each annotated with this placement's live state. **The route self-annotates `active`** — there is no separate `activeRoute` scalar. Derived read-only from the joined share; a placement owns no routes of its own. Empty if the share is gone.; `multi_mounted`: `bool`, optional, default false. Whether the convergence tick observed more than one mount stacked at this target (an anomaly: the write path blocks it, a reconcile tolerates and surfaces it here). More than one `active` route implies the same.; `enabled`: `bool`, optional, default false
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** A single placement by `id`, or by its per-host `(host, name)` pair.\n\nLiveness is host-LOCAL to the owner; when the placement targets another host this read fetches that owner's authoritative view live over the mesh (default). An unreached owner degrades to `Unknown` rather than reporting a stale column.
- **Callers:** generated CLI `orca storage mount detail`, MCP, `docs/dev/06-dev-mode.md`, `projects/dev/src/root_scan.rs`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by shares.patch (mounts placements)

## storage.mount.create

- **Id:** `storage.mount.create` (`093307af-725e-72c1-88b2-eca435e0238a`), `POST /api/v1/storage.mount.create`
- **Source:** `projects/system-storage/src/storage_tools.rs:1373` (`storage_mount_create`)
- **Args:** `name`: `String`, required. Per-host `name` label for the placement (unique per `host`).; `share_id`: `Id`, required. The `shares.id` this placement mounts.; `host`: `SystemId`, required. Target host (system id) — the host whose convergence loop materializes it.; `target`: `String`, required. Absolute mountpoint on `host`.; `remount_policy`: `Option<String>`, optional. Serialized remount policy (per-placement host behaviour).; `guest`: `Option<String>`, optional, default type default. Apply this placement INSIDE a guest (an LXC vmid or VM name) hosted on `host`, rather than mounting on the host filesystem. When set, `host`'s convergence loop hands the placement to a `GuestMountApplier` (e.g. the proxmox plugin renders an `lxc.mount.entry` so an unprivileged guest gets the share mounted, lifecycle-tied to the guest). Omit for a host mount.; `force`: `bool`, optional, default type default. Override the multi-mount guard: allow authoring a second placement whose `(host, target)` collides with an existing one. Off by default — stacking two mounts at one target is an anomaly the write path blocks.
- **Output:** `id`: `String`, required; `name`: `String`, required; `share`: `MountRef`, required; `host`: `MountRef`, required; `target`: `String`, required; `remount_policy`: `Option<storage::RemountPolicy>`, optional; `health`: `storage::MountHealth`, required. Last-known liveness, written by the convergence tick — the STORED value, never a live probe (the read path takes no fan-out).; `routes`: `Vec<MountRoute>`, optional. The share's canonical routes (failover candidates), each annotated with this placement's live state. **The route self-annotates `active`** — there is no separate `activeRoute` scalar. Derived read-only from the joined share; a placement owns no routes of its own. Empty if the share is gone.; `multi_mounted`: `bool`, optional, default false. Whether the convergence tick observed more than one mount stacked at this target (an anomaly: the write path blocks it, a reconcile tolerates and surfaces it here). More than one `active` route implies the same.; `enabled`: `bool`, optional, default false
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Author a new mount placement. A placement owns no routes — it references a share, whose canonical route set is the failover truth. Errors if the host already has a placement with the same `name` (`UNIQUE(host, name)`), or — the multi-mount guard — a placement already targeting the same `(host, target)`, unless `--force`.
- **Callers:** generated CLI `orca storage mount create`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/server/src/mcp/mod.rs`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by shares.patch (mounts placements)

## storage.mount.delete

- **Id:** `storage.mount.delete` (`65b3e2b1-4fb9-7c86-b347-2dfa30ae78d9`), `POST /api/v1/storage.mount.delete`
- **Source:** `projects/system-storage/src/storage_tools.rs:1459` (`storage_mount_delete`)
- **Args:** `id`: `Id`, required. Placement uuidv7 `id` to remove.
- **Output:** `id`: `String`, required; `changed`: `bool`, optional, default false
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Remove a mount placement by `id`. Idempotent — a missing id reports `changed: false`.
- **Callers:** generated CLI `orca storage mount delete`, MCP, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** replaced-by shares.patch (mounts placements)

## storage.detail

- **Id:** `storage.detail` (`ff65ac04-91d0-72b9-893e-0101a1fd19ba`), `POST /api/v1/storage.detail`
- **Source:** `projects/system-storage/src/storage_tools.rs:1504` (`storage_detail`)
- **Args:** `view`: `StorageDetailView`, optional, default usage. Which facet to report. Defaults to `usage`.; `provider`: `String`, required. Backend provider name (e.g. an object store).; `id`: `String`, required. Share/volume id to report on (`s3://bucket/prefix`, …).
- **Output:** `Usage` (defined outside this slice)
- **Flags:** none (role default, not sensitive, no second factor, no dry-run, not local-only)
- **Behaviour:** Capacity/usage for a volume on a named backend. Errors if the provider is unknown or does not advertise the `usage` capability. Object stores that cannot report usage return a documented stub from the backend — this view surfaces whatever the backend implements without special-casing any kind.
- **Callers:** generated CLI `orca storage detail`, MCP, `docs/planned/README.md`, `projects/inventory-tests/tests/fixtures/server_tool_names.txt`, `projects/inventory-tests/tests/integration/id_args.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/system-storage/src/storage_tools.rs (tests)`
- **Status:** gap -> shares (list/detail/lock/unlock)
