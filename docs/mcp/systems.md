# systems

## `systems_accept_create`

Record one of the accept of systems by `id`.

REST: `POST /v1/systems/{id}/accept` (`systems_accept_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `code` | `string` | yes | The 6-character pairing code printed on the inviter. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshCreateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshCreateOutput` | no | Result of `system.join`: the membership accept payload. |

## `systems_arm_create`

Record one of the arm of systems by `id`.

REST: `POST /v1/systems/{id}/arm` (`systems_arm_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `iface` | `string or null` | no | Only this interface; every wired interface when omitted. |

### Output (`Mutation_for_Array_of_ArmReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ArmReport[]` | no |  |

## `systems_bulk_patch`

Plan a PATCH of every systems a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/systems` (`systems_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `SystemChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_SystemFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_MeshInstance` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `systems_cancel_offer_create`

Record one of the cancel_offer of systems by `id`.

REST: `POST /v1/systems/{id}/cancel_offer` (`systems_cancel_offer_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string or null` | no | The joiner's address; the id picks one when several share it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

## `systems_create`

Create systems; `dryRun` returns the plan.

REST: `POST /v1/systems` (`systems_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | yes | The inviter to dial: host or `host:port`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `port` | `integer or null` | no |  |
| `token` | `string` | yes | A single-use token from the inviter's `systems/{id}/join_token`. |

### Output (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

## `systems_cron_create`

Record one of the cron of systems by `id`.

REST: `POST /v1/systems/{id}/cron` (`systems_cron_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `CronAction or null` | no | Edit to make: `enable`, `disable`, `add` or `remove`. One of: `enable`, `disable`, `add`, `remove`. |
| `command` | `string or null` | no | `enable`/`disable`/`remove`: select the job whose command is exactly this. `add`: the command to run. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `expectedCurrent` | `string or null` | no | hash from `systems/{id}/crontab` or a `dryRun` edit; the edit is refused if the live crontab no longer matches it. |
| `id` | `string (uuid)` | yes |  |
| `line` | `integer or null` | no | `enable`/`disable`/`remove`: select the job on this 1-based line. |
| `marker` | `string or null` | no | `disable`: comment line written above the disabled job. |
| `schedule` | `string or null` | no | `add`: five time fields or an `@keyword`. |
| `user` | `string` | no | Login name whose crontab to edit. |

### Output (`Mutation_for_CronChangeOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CronChangeOutput` | no |  |

## `systems_crontab_create`

Record one of the crontab of systems by `id`.

REST: `POST /v1/systems/{id}/crontab` (`systems_crontab_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `user` | `string` | no | Login name whose crontab to read. |

### Output (`Mutation_for_SystemCronListOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SystemCronListOutput` | no |  |

## `systems_delete`

Delete systems; `dryRun` returns the plan.

REST: `DELETE /v1/systems/{id}` (`systems_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `wipe` | `LeaveWipe or null` | no | `secrets` also wipes the secrets; `all` also wipes every plugin and credential table. One of: `membership`, `secrets`, `all`. |

### Output (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

## `systems_discovered_list`

List the discovered of one of systems by `id`, paged.

REST: `GET /v1/systems/{id}/discovered` (`systems_discovered_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_MeshDiscoveryRowDto`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshDiscoveryRowDto[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `systems_forget_asleep_create`

Record one of the forget_asleep of systems by `id`.

REST: `POST /v1/systems/{id}/forget_asleep` (`systems_forget_asleep_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Singleton` | no | The address of a singleton resource: there is only one, so nothing names it. |

## `systems_forget_create`

Record one of the forget of systems by `id`.

REST: `POST /v1/systems/{id}/forget` (`systems_forget_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshForgetOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshForgetOutput` | no |  |

## `systems_get`

Read systems.

REST: `GET /v1/systems/{id}` (`systems_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `addresses` | `MeshInstanceAddress[]` | yes |  |
| `alerts` | `integer or null` | no | Active user-audience notifications on this system. Absent when the caller cannot read notifications or the system has not reported. |
| `asleep_since` | `Timestamp or null` | no | When this system announced sleep; `null` while awake. |
| `available_versions` | `VersionEntry[]` | yes | Full version list from a `systems.update.create` dry-run probe. Always empty on this endpoint — the page-level probe overlay populates it client-side. |
| `cert` | `LeafCertState or null` | no | This system's mesh certificate; set on the answering system's own row. |
| `channel` | `string or null` | no |  |
| `disk` | `DiskPressure or null` | no |  |
| `error` | `string or null` | no |  |
| `health` | `string` | yes | `"up"` \| `"down"` \| `"unknown"`. |
| `id` | `string` | yes |  |
| `label` | `string` | yes |  |
| `last_checked` | `Timestamp or null` | no | When this row was assembled. |
| `last_roll` | `RollStatus or null` | no | The last fleet roll this system ran; set on the answering system's own row. |
| `last_seen_at` | `Timestamp or null` | no | When this system was last seen. Set when `state` is `stale`. |
| `mode` | `string or null` | no |  |
| `origin` | `string` | yes | For the synthetic local row this is emitted as `""` — the frontend overwrites it with `window.location.origin` after fetch since the daemon doesn't know how the browser reached it. Remote rows carry the `addr:port` of the peer. |
| `peer_id` | `string` | yes |  |
| `pinned_to` | `string or null` | no |  |
| `port` | `integer (uint16)` | yes |  |
| `reachable_addrs` | `string[]` | yes | LAN addresses reachable by the browser. Computed server-side from `addresses` + `system` to replace the JS `reachableAddrs()` helper. |
| `remediation` | `RemediationPolicy or null` | no | How this system's repairs run; set on the answering system's own row. One of: `auto_fix`, `auto_fix_notify`, `notify`, `disabled`. |
| `role` | `string` | yes | `"local"` for the synthetic self row, `"system"` for every paired peer. |
| `route` | `string` | no | Address orca dials this system on: the last route that answered, else the first reachable address, else `origin`. |
| `running` | `boolean or null` | no | Whether the orca daemon is running, from the system's cached report. |
| `state` | `SystemState` | no | Liveness of a roster row as orca sees it. `up`: answering. `asleep`: announced it is suspending, so nothing dials it. `busy`: a wake is in flight. `unreachable`: the last probe failed. `stale`: no fresh observation; `last_seen_at` says when it was last seen. One of: `up`, `asleep`, `busy`, `unreachable`, `stale`. |
| `status` | `string or null` | no |  |
| `system` | `TopologyFacts or null` | no |  |
| `target` | `string or null` | no |  |
| `transport` | `MeshPortStatus or null` | no | This system's mesh port; set on the answering system's own row. |
| `update_available` | `boolean` | yes |  |
| `update_checked_at` | `Timestamp or null` | no |  |
| `update_latest` | `string or null` | no |  |
| `uptime_secs` | `integer or null` | no |  |
| `version` | `string or null` | no |  |
| `wake_macs` | `string[]` | no | The MACs a magic packet wakes this system on. |

## `systems_grant_create`

Record one of the grant of systems by `id`.

REST: `POST /v1/systems/{id}/grant` (`systems_grant_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `grant` | `PromotionGrant or null` | no |  |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

## `systems_init_create`

Record one of the init of systems by `id`.

REST: `POST /v1/systems/{id}/init` (`systems_init_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshFounding`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshFounding` | no | A mesh founded on this system: its id, and this system as the first secure member. |

## `systems_join_token_create`

Record one of the join_token of systems by `id`.

REST: `POST /v1/systems/{id}/join_token` (`systems_join_token_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

## `systems_list`

List systems: paged, searchable, filterable and sortable.

REST: `GET /v1/systems` (`systems_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `SystemFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `mesh` | `string or null` | no | Only rows whose home is this mesh. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_SystemSortKey or null` | no |  |

### Output (`Page_for_Tagged_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Tagged_for_MeshInstance[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `systems_migrate-runtime_create`

Record one of the migrate-runtime of systems by `id`.

REST: `POST /v1/systems/{id}/migrate-runtime` (`systems_migrate-runtime_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `runtime` | `RuntimeKind` | yes | Which container runtime backs an adapter / container row. `RuntimeKind` is the single discriminator the reconciler keys on when it picks a remediation primitive (e.g. `docker start` vs `pct start` vs `machinectl start`). Adding a new runtime in the future means adding a variant here, implementing [`RuntimeAdapter`] for it, and teaching [`detect_available_runtimes`] to probe for it. One of: `docker`, `lxc`, `podman`, `nspawn`. |

### Output (`Mutation_for_HardeningApplied`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `HardeningApplied` | no | What an approved hardening change did on each step. |

## `systems_offers_list`

List the offers of one of systems by `id`, paged.

REST: `GET /v1/systems/{id}/offers` (`systems_offers_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_MeshPendingOfferDto`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshPendingOfferDto[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `systems_patch`

Set fields of systems; `dryRun` returns the plan.

REST: `PATCH /v1/systems/{id}` (`systems_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `leafLifetimeHours` | `integer or null` | no | Mesh-wide lifetime of node certificates in hours, 1 to 48 (default 12). Signed by a CA holder and replicated, so it runs on a secure member. |
| `maxOfflineDays` | `integer or null` | no | Mesh-wide days a system may stay offline and still re-enrol on its own, 1 to 365 (default 90). Runs on a secure member. |
| `mdns` | `boolean or null` | no | Whether this system advertises a mesh id and fingerprint over mDNS. Off unless set; applies on restart. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `meshRoutes` | `array or null` | no | The ids of the routes the mesh port binds, from `transport.dialable_routes`, e.g. `tailscale_v4:100.64.0.9`. |
| `power` | `PowerConfig or null` | no | This system's power policy: idle sleep and wake-on-LAN. It layers over the mesh-wide policy. |
| `remediation` | `RemediationPolicy or null` | no | Whether this system's repairs ask first (`notify`, the default) or run on their own (`auto_fix`, `auto_fix_notify`). One of: `auto_fix`, `auto_fix_notify`, `notify`, `disabled`. |
| `tier` | `SystemTier or null` | no | `secure` promotes the system with a mesh-CA-signed grant; `insecure` demotes it. Runs on a secure member. One of: `secure`, `insecure`. |

### Output (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

## `systems_pin_create`

Record one of the pin of systems by `id`.

REST: `POST /v1/systems/{id}/pin` (`systems_pin_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `version` | `string or null` | no | The version to hold the system at; omit to clear the pin. |

### Output (`Mutation_for_PinBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PinBody` | no | Hold a system at one version, or release it. |

## `systems_power_list`

List the power of one of systems by `id`, paged.

REST: `GET /v1/systems/{id}/power` (`systems_power_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_PowerReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `PowerReport[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `systems_recover_create`

Record one of the recover of systems by `id`.

REST: `POST /v1/systems/{id}/recover` (`systems_recover_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

## `systems_rejoin_create`

Record one of the rejoin of systems by `id`.

REST: `POST /v1/systems/{id}/rejoin` (`systems_rejoin_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | yes | The CA holder that issued `token`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `token` | `string` | yes |  |

### Output (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

## `systems_release_create`

Record one of the release of systems by `id`.

REST: `POST /v1/systems/{id}/release` (`systems_release_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `channel` | `string or null` | no | Channel the requester wants the latest of (`stable` \| `rc`). Required when `version` is omitted; ignored when `version` is present. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `target` | `string` | yes | Rust target triple of the requester (e.g. `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`). The holder may be on a different arch, so the caller MUST specify the asset they need. |
| `version` | `string or null` | no | Release tag to fetch, with or without `v` prefix (e.g. `0.0.6-rc.15` or `v0.0.6-rc.15`). Optional — when omitted the holder resolves the channel's latest tag using its own GitHub token. |

### Output (`Mutation_for_FetchReleaseAssetOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `FetchReleaseAssetOutput` | no | Result of [`system_fetch_release_asset`]. `asset_b64` is base64-STANDARD of the raw binary bytes; `sha256` is the hex digest the holder verified against the release `.sha256` blob (callers MUST re-verify after decode before swapping). |

## `systems_repair_create`

Record one of the repair of systems by `id`.

REST: `POST /v1/systems/{id}/repair` (`systems_repair_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `LogAction[]` | no | The exact repairs a dry run pinned. Without actions the verb audits and plans every repair the findings name; `activities.patch` replays them. |
| `classes` | `CleanupClass[]` | no | Which classes to plan; repeatable. Empty means every class except `worktrees`, which is planned only when named. One of: `rust-targets`, `ci-cache`, `sccache`, `go-cache`, `package-caches`, `worktrees`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `items` | `PinnedItem[]` | no | The exact items a dry run pinned. The plan fills these in and `activities.patch` replays them; without items the verb only plans. |
| `kind` | `RepairKind` | no | What a repair fixes. One of: `privilege`, `disk_cleanup`, `log_repair`. |
| `reason` | `string` | yes | Why the repair runs; kept in the audit log. |
| `serviceUser` | `string or null` | no | `privilege`: the service user; defaults to the one the sudoers drop-in names. |

### Output (`Mutation_for_RepairOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `RepairOutput` | no | What a repair did, by kind. |

## `systems_repin_create`

Record one of the repin of systems by `id`.

REST: `POST /v1/systems/{id}/repin` (`systems_repin_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `identityFp` | `string` | yes |  |
| `subject` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

## `systems_require_bound_create`

Record one of the require_bound of systems by `id`.

REST: `POST /v1/systems/{id}/require_bound` (`systems_require_bound_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

## `systems_restart_create`

Record one of the restart of systems by `id`.

REST: `POST /v1/systems/{id}/restart` (`systems_restart_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `service` | `string` | yes | The service as the init system spells it, e.g. `act_runner`. |

### Output (`Mutation_for_ServiceRestart`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ServiceRestart` | no | What a service restart ran and whether it worked. |

## `systems_revoke_create`

Record one of the revoke of systems by `id`.

REST: `POST /v1/systems/{id}/revoke` (`systems_revoke_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `subject` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

## `systems_roll_create`

Record one of the roll of systems by `id`.

REST: `POST /v1/systems/{id}/roll` (`systems_roll_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SystemUpdateAction or null` | no | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry; `set_retention` writes retention knobs. One of: `enable_cap`, `disable_cap`, `recheck_cap`, `set_retention`. |
| `channel` | `string or null` | no | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `component` | `UpdateComponent or null` | no | What to update; the orca binary and host when omitted. One of: `orca`, `web`. |
| `daemon` | `string or null` | no | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). |
| `days` | `number or null` | no | Age cap in days. Pass to set, omit to leave unchanged. |
| `dev_source` | `string or null` | no | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `dry_run_leg` | `boolean` | no | Set by a controller that previews its legs with `dryRun`. A direct call (`self_only` unset) applies unless `dryRun`; a `self_only` leg applies only when this (or `version`) is set and `dryRun` is not, so a bare `self_only` probe never applies. |
| `expected_digests` | `AssetDigest[]` | no | The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded binary must match one of them, on the direct and the delegated fetch alike, and `version` is required. |
| `fleet_options` | `FleetOption[]` | no | Fleet scope only: roll modifiers. Repeat the flag to combine them. One of: `prerelease`, `break_lock`, `daemons_only`. |
| `fqdn` | `string or null` | no | Set the host's FQDN setting (no DNS write — UI/peer-display only). |
| `host_actions` | `HostAction[]` | no | THIS-system maintenance actions to run. Repeat the flag to combine them. One of: `os_packages`, `refresh_host`, `clear_dev_source`. |
| `hostname` | `string or null` | no | Change this host's OS hostname. Also updates `host.display_name` setting. |
| `id` | `string or null` | yes | The system to update. Omit to update them ALL — every joined system's daemon, then every installed plugin on every one. Pass a system id to update exactly that one; orca resolves it and routes there itself, so this names the RESOURCE and is never a host selector (#647). Host-only args (hostname/fqdn/addressing/daemon/action/channel/ dev-source/release-source/…) configure THIS system and are rejected on a fleet-wide update rather than silently ignored. |
| `lan_v4` | `string or null` | no | Manual LAN IPv4 override. |
| `lan_v6` | `string or null` | no | Manual LAN IPv6 override. |
| `local_login` | `boolean or null` | no | Toggle local (loopback) operator login on THIS host. `true` (default when unset) accepts `orca sessions create`/MCP/REST login over loopback; `false` refuses it so only browser/remote signin remains. Per-instance security control — disabling it on a host with no browser signin path can lock you out, so re-enable requires an existing session. |
| `maxMb` | `number or null` | no | Size cap in megabytes. Pass to set, omit to leave unchanged. |
| `maxRows` | `integer or null` | no | Row count cap. Pass to set, omit to leave unchanged. |
| `name` | `string or null` | no | Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`). |
| `peer` | `string or null` | no | Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`. |
| `plugin_signatures` | `string or null` | no | Set the fleet plugin signature policy: `enforce` refuses a plugin release published without a `.minisig`; `warn` (the default) installs it with a warning, untrusted for privileged ops. A signature that does not verify is refused under both. |
| `reason` | `string or null` | no | Operator-visible reason for `disable_cap`. |
| `release_source` | `string or null` | no | Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `systems.update.create` to roll. |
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
| `web_owner` | `string or null` | no | `component=web`: the provider to serve `webPath`. |
| `web_path` | `string or null` | no | `component=web`: the exact route path to give an owner, e.g. `/`. |

### Output (`Mutation_for_SystemUpdateResult`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SystemUpdateResult` | no | Untagged so the default (`action` omitted) `Update` variant serializes as a bare `SystemUpdateOutput` — preserving every existing wire decoder (the mesh `peer_update_state` cache decodes `SystemUpdateOutput` straight from a `{}` call). |

## `systems_roster_list`

List the roster of one of systems by `id`, paged.

REST: `GET /v1/systems/{id}/roster` (`systems_roster_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_MeshRosterEntry`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshRosterEntry[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `systems_rotate_ca_create`

Record one of the rotate_ca of systems by `id`.

REST: `POST /v1/systems/{id}/rotate_ca` (`systems_rotate_ca_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `overlapDays` | `integer or null` | no | Days the old CA stays trusted, 1 to 90 (default 30). |
| `reason` | `string` | yes | Why the CA is rotated; kept in the audit log. |

### Output (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

## `systems_rotate_identity_create`

Record one of the rotate_identity of systems by `id`.

REST: `POST /v1/systems/{id}/rotate_identity` (`systems_rotate_identity_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `reason` | `string` | yes | Why the identity key is rotated; kept in the audit log. |

### Output (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

## `systems_run_schedule_create`

Record one of the run_schedule of systems by `id`.

REST: `POST /v1/systems/{id}/run_schedule` (`systems_run_schedule_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes | The schedule's name, from `systems/{id}/schedules`. |

### Output (`Mutation_for_ScheduleRun`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ScheduleRun` | no | What an out-of-band schedule run did. |

## `systems_schedules_list`

List the schedules of one of systems by `id`, paged.

REST: `GET /v1/systems/{id}/schedules` (`systems_schedules_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_SystemSchedule`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `SystemSchedule[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `systems_sleep_create`

Record one of the sleep of systems by `id`.

REST: `POST /v1/systems/{id}/sleep` (`systems_sleep_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `force` | `boolean` | yes | Sleep even when no member could wake this system. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_PowerSleepOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PowerSleepOutput` | no |  |

## `systems_status_list`

List the status of one of systems by `id`, paged.

REST: `GET /v1/systems/{id}/status` (`systems_status_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_SystemDetailOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `SystemDetailOutput[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `systems_unpin_create`

Record one of the unpin of systems by `id`.

REST: `POST /v1/systems/{id}/unpin` (`systems_unpin_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

## `systems_update_create`

Record one of the update of systems by `id`.

REST: `POST /v1/systems/{id}/update` (`systems_update_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SystemUpdateAction or null` | no | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry; `set_retention` writes retention knobs. One of: `enable_cap`, `disable_cap`, `recheck_cap`, `set_retention`. |
| `channel` | `string or null` | no | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `component` | `UpdateComponent or null` | no | What to update; the orca binary and host when omitted. One of: `orca`, `web`. |
| `daemon` | `string or null` | no | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). |
| `days` | `number or null` | no | Age cap in days. Pass to set, omit to leave unchanged. |
| `dev_source` | `string or null` | no | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `dry_run_leg` | `boolean` | no | Set by a controller that previews its legs with `dryRun`. A direct call (`self_only` unset) applies unless `dryRun`; a `self_only` leg applies only when this (or `version`) is set and `dryRun` is not, so a bare `self_only` probe never applies. |
| `expected_digests` | `AssetDigest[]` | no | The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded binary must match one of them, on the direct and the delegated fetch alike, and `version` is required. |
| `fleet_options` | `FleetOption[]` | no | Fleet scope only: roll modifiers. Repeat the flag to combine them. One of: `prerelease`, `break_lock`, `daemons_only`. |
| `fqdn` | `string or null` | no | Set the host's FQDN setting (no DNS write — UI/peer-display only). |
| `host_actions` | `HostAction[]` | no | THIS-system maintenance actions to run. Repeat the flag to combine them. One of: `os_packages`, `refresh_host`, `clear_dev_source`. |
| `hostname` | `string or null` | no | Change this host's OS hostname. Also updates `host.display_name` setting. |
| `id` | `string or null` | yes | The system to update. Omit to update them ALL — every joined system's daemon, then every installed plugin on every one. Pass a system id to update exactly that one; orca resolves it and routes there itself, so this names the RESOURCE and is never a host selector (#647). Host-only args (hostname/fqdn/addressing/daemon/action/channel/ dev-source/release-source/…) configure THIS system and are rejected on a fleet-wide update rather than silently ignored. |
| `lan_v4` | `string or null` | no | Manual LAN IPv4 override. |
| `lan_v6` | `string or null` | no | Manual LAN IPv6 override. |
| `local_login` | `boolean or null` | no | Toggle local (loopback) operator login on THIS host. `true` (default when unset) accepts `orca sessions create`/MCP/REST login over loopback; `false` refuses it so only browser/remote signin remains. Per-instance security control — disabling it on a host with no browser signin path can lock you out, so re-enable requires an existing session. |
| `maxMb` | `number or null` | no | Size cap in megabytes. Pass to set, omit to leave unchanged. |
| `maxRows` | `integer or null` | no | Row count cap. Pass to set, omit to leave unchanged. |
| `name` | `string or null` | no | Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`). |
| `peer` | `string or null` | no | Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`. |
| `plugin_signatures` | `string or null` | no | Set the fleet plugin signature policy: `enforce` refuses a plugin release published without a `.minisig`; `warn` (the default) installs it with a warning, untrusted for privileged ops. A signature that does not verify is refused under both. |
| `reason` | `string or null` | no | Operator-visible reason for `disable_cap`. |
| `release_source` | `string or null` | no | Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `systems.update.create` to roll. |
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
| `web_owner` | `string or null` | no | `component=web`: the provider to serve `webPath`. |
| `web_path` | `string or null` | no | `component=web`: the exact route path to give an owner, e.g. `/`. |

### Output (`Mutation_for_SystemUpdateResult`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SystemUpdateResult` | no | Untagged so the default (`action` omitted) `Update` variant serializes as a bare `SystemUpdateOutput` — preserving every existing wire decoder (the mesh `peer_update_state` cache decodes `SystemUpdateOutput` straight from a `{}` call). |

## `systems_wake_create`

Record one of the wake of systems by `id`.

REST: `POST /v1/systems/{id}/wake` (`systems_wake_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_WakeSent`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WakeSent` | no |  |
