# systems

A row tagged with the mesh it lives in.

## Operations

### `systems_list`

List systems: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems` | `systems_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which systems a list returns. |
| `sort` | query | `Sort_for_SystemSortKey or null` | no |  |
| `mesh` | query | `string or null` | no | Only rows whose home is this mesh. |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_Tagged_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Tagged_for_MeshInstance[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_MeshInstance` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_create`

Create systems; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems` | `systems_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`Homed_for_SystemJoin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | yes | The inviter to dial: host or `host:port`. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `port` | `integer or null` | no |  |
| `token` | `string` | yes | A single-use token from the inviter's `systems/{id}/join_token`. |

#### Response 200 (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_bulk_patch`

Plan a PATCH of every systems a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/systems` | `systems_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_SystemFilter_and_SystemChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `SystemChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_SystemFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_MeshInstance` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_get`

Read systems.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems/{id}` | `systems_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`MeshInstance`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_MeshInstance` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_patch`

Set fields of systems; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/systems/{id}` | `systems_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`Homed_for_PatchArgs_for_SystemKey_and_SystemChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `leafLifetimeHours` | `integer or null` | no | Mesh-wide lifetime of node certificates in hours, 1 to 48 (default 12). Signed by a CA holder and replicated, so it runs on a secure member. |
| `maxOfflineDays` | `integer or null` | no | Mesh-wide days a system may stay offline and still re-enrol on its own, 1 to 365 (default 90). Runs on a secure member. |
| `mdns` | `boolean or null` | no | Whether this system advertises a mesh id and fingerprint over mDNS. Off unless set; applies on restart. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `meshRoutes` | `array or null` | no | The ids of the routes the mesh port binds, from `transport.dialable_routes`, e.g. `tailscale_v4:100.64.0.9`. |
| `power` | `PowerConfig or null` | no | This system's power policy: idle sleep and wake-on-LAN. It layers over the mesh-wide policy. |
| `remediation` | `RemediationPolicy or null` | no | Whether this system's repairs ask first (`notify`, the default) or run on their own (`auto_fix`, `auto_fix_notify`). One of: `auto_fix`, `auto_fix_notify`, `notify`, `disabled`. |
| `tier` | `SystemTier or null` | no | `secure` promotes the system with a mesh-CA-signed grant; `insecure` demotes it. Runs on a secure member. One of: `secure`, `insecure`. |

#### Response 200 (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_delete`

Delete systems; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/systems/{id}` | `systems_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `wipe` | query | `LeaveWipe or null` | no | `secrets` also wipes the secrets; `all` also wipes every plugin and credential table. |
| `mesh` | query | `string or null` | no | The row's home mesh; this mesh when absent. |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_accept_create`

Record one of the accept of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/accept` | `systems_accept_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_AcceptBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `code` | `string` | yes | The 6-character pairing code printed on the inviter. |
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshCreateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshCreateOutput` | no | Result of `system.join`: the membership accept payload. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_arm_create`

Record one of the arm of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/arm` | `systems_arm_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_ArmBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `iface` | `string or null` | no | Only this interface; every wired interface when omitted. |

#### Response 200 (`Mutation_for_Array_of_ArmReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ArmReport[]` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_cancel_offer_create`

Record one of the cancel_offer of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/cancel_offer` | `systems_cancel_offer_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_CancelOfferBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string or null` | no | The joiner's address; the id picks one when several share it. |
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_cron_create`

Record one of the cron of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/cron` | `systems_cron_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_CronEditArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `CronAction or null` | no | Edit to make: `enable`, `disable`, `add` or `remove`. One of: `enable`, `disable`, `add`, `remove`. |
| `command` | `string or null` | no | `enable`/`disable`/`remove`: select the job whose command is exactly this. `add`: the command to run. |
| `expectedCurrent` | `string or null` | no | hash from `systems/{id}/crontab` or a `dryRun` edit; the edit is refused if the live crontab no longer matches it. |
| `id` | `string (uuid)` | yes |  |
| `line` | `integer or null` | no | `enable`/`disable`/`remove`: select the job on this 1-based line. |
| `marker` | `string or null` | no | `disable`: comment line written above the disabled job. |
| `schedule` | `string or null` | no | `add`: five time fields or an `@keyword`. |
| `user` | `string` | no | Login name whose crontab to edit. |

#### Response 200 (`Mutation_for_CronChangeOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CronChangeOutput` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_crontab_create`

Record one of the crontab of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/crontab` | `systems_crontab_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_SystemCronListArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `user` | `string` | no | Login name whose crontab to read. |

#### Response 200 (`Mutation_for_SystemCronListOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SystemCronListOutput` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_discovered_list`

List the discovered of one of systems by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems/{id}/discovered` | `systems_discovered_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_MeshDiscoveryRowDto`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshDiscoveryRowDto[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_forget_create`

Record one of the forget of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/forget` | `systems_forget_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshForgetOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshForgetOutput` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_forget_asleep_create`

Record one of the forget_asleep of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/forget_asleep` | `systems_forget_asleep_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Singleton` | no | The address of a singleton resource: there is only one, so nothing names it. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_grant_create`

Record one of the grant of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/grant` | `systems_grant_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_GrantBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `grant` | `PromotionGrant or null` | no |  |
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_init_create`

Record one of the init of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/init` | `systems_init_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshFounding`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshFounding` | no | A mesh founded on this system: its id, and this system as the first secure member. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_join_token_create`

Record one of the join_token of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/join_token` | `systems_join_token_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_migrate-runtime_create`

Record one of the migrate-runtime of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/migrate-runtime` | `systems_migrate-runtime_create` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_MigrateRuntimeArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `runtime` | `RuntimeKind` | yes | Which container runtime backs an adapter / container row. `RuntimeKind` is the single discriminator the reconciler keys on when it picks a remediation primitive (e.g. `docker start` vs `pct start` vs `machinectl start`). Adding a new runtime in the future means adding a variant here, implementing [`RuntimeAdapter`] for it, and teaching [`detect_available_runtimes`] to probe for it. One of: `docker`, `lxc`, `podman`, `nspawn`. |

#### Response 200 (`Mutation_for_HardeningApplied`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `HardeningApplied` | no | What an approved hardening change did on each step. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_offers_list`

List the offers of one of systems by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems/{id}/offers` | `systems_offers_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_MeshPendingOfferDto`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshPendingOfferDto[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_pin_create`

Record one of the pin of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/pin` | `systems_pin_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_PinBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `version` | `string or null` | no | The version to hold the system at; omit to clear the pin. |

#### Response 200 (`Mutation_for_PinBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PinBody` | no | Hold a system at one version, or release it. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_power_list`

List the power of one of systems by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems/{id}/power` | `systems_power_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_PowerReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `PowerReport[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_recover_create`

Record one of the recover of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/recover` | `systems_recover_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_rejoin_create`

Record one of the rejoin of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/rejoin` | `systems_rejoin_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RejoinBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | yes | The CA holder that issued `token`. |
| `id` | `string (uuid)` | yes |  |
| `token` | `string` | yes |  |

#### Response 200 (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_release_create`

Record one of the release of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/release` | `systems_release_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_FetchReleaseAssetArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `channel` | `string or null` | no | Channel the requester wants the latest of (`stable` \| `rc`). Required when `version` is omitted; ignored when `version` is present. |
| `id` | `string (uuid)` | yes |  |
| `target` | `string` | yes | Rust target triple of the requester (e.g. `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`). The holder may be on a different arch, so the caller MUST specify the asset they need. |
| `version` | `string or null` | no | Release tag to fetch, with or without `v` prefix (e.g. `0.0.6-rc.15` or `v0.0.6-rc.15`). Optional — when omitted the holder resolves the channel's latest tag using its own GitHub token. |

#### Response 200 (`Mutation_for_FetchReleaseAssetOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `FetchReleaseAssetOutput` | no | Result of [`system_fetch_release_asset`]. `asset_b64` is base64-STANDARD of the raw binary bytes; `sha256` is the hex digest the holder verified against the release `.sha256` blob (callers MUST re-verify after decode before swapping). |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_repair_create`

Record one of the repair of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/repair` | `systems_repair_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RepairBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `LogAction[]` | no | The exact repairs a dry run pinned. Without actions the verb audits and plans every repair the findings name; `activities.patch` replays them. |
| `classes` | `CleanupClass[]` | no | Which classes to plan; repeatable. Empty means every class except `worktrees`, which is planned only when named. One of: `rust-targets`, `ci-cache`, `sccache`, `go-cache`, `package-caches`, `worktrees`. |
| `id` | `string (uuid)` | yes |  |
| `items` | `PinnedItem[]` | no | The exact items a dry run pinned. The plan fills these in and `activities.patch` replays them; without items the verb only plans. |
| `kind` | `RepairKind` | no | What a repair fixes. One of: `privilege`, `disk_cleanup`, `log_repair`. |
| `reason` | `string` | yes | Why the repair runs; kept in the audit log. |
| `serviceUser` | `string or null` | no | `privilege`: the service user; defaults to the one the sudoers drop-in names. |

#### Response 200 (`Mutation_for_RepairOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `RepairOutput` | no | What a repair did, by kind. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_repin_create`

Record one of the repin of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/repin` | `systems_repin_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RepinBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `identityFp` | `string` | yes |  |
| `subject` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_require_bound_create`

Record one of the require_bound of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/require_bound` | `systems_require_bound_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_restart_create`

Record one of the restart of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/restart` | `systems_restart_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RestartBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `service` | `string` | yes | The service as the init system spells it, e.g. `act_runner`. |

#### Response 200 (`Mutation_for_ServiceRestart`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ServiceRestart` | no | What a service restart ran and whether it worked. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_revoke_create`

Record one of the revoke of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/revoke` | `systems_revoke_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RevokeBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `subject` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_roll_create`

Record one of the roll of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/roll` | `systems_roll_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_SystemUpdateArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SystemUpdateAction or null` | no | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry; `set_retention` writes retention knobs. One of: `enable_cap`, `disable_cap`, `recheck_cap`, `set_retention`. |
| `channel` | `string or null` | no | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `component` | `UpdateComponent or null` | no | What to update; the orca binary and host when omitted. One of: `orca`, `web`. |
| `daemon` | `string or null` | no | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). |
| `days` | `number or null` | no | Age cap in days. Pass to set, omit to leave unchanged. |
| `dev_source` | `string or null` | no | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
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

#### Response 200 (`Mutation_for_SystemUpdateResult`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SystemUpdateResult` | no | Untagged so the default (`action` omitted) `Update` variant serializes as a bare `SystemUpdateOutput` — preserving every existing wire decoder (the mesh `peer_update_state` cache decodes `SystemUpdateOutput` straight from a `{}` call). |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_roster_list`

List the roster of one of systems by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems/{id}/roster` | `systems_roster_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_MeshRosterEntry`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshRosterEntry[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_rotate_ca_create`

Record one of the rotate_ca of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/rotate_ca` | `systems_rotate_ca_create` | step-up and second factor |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RotateCaBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `overlapDays` | `integer or null` | no | Days the old CA stays trusted, 1 to 90 (default 30). |
| `reason` | `string` | yes | Why the CA is rotated; kept in the audit log. |

#### Response 200 (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_rotate_identity_create`

Record one of the rotate_identity of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/rotate_identity` | `systems_rotate_identity_create` | step-up and second factor |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RotateIdentityBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `reason` | `string` | yes | Why the identity key is rotated; kept in the audit log. |

#### Response 200 (`Mutation_for_MeshInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshInstance` | no | An orca system in this mesh, answered from the mesh cache: identity, version, update state, health and routes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_run_schedule_create`

Record one of the run_schedule of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/run_schedule` | `systems_run_schedule_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_RunScheduleBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes | The schedule's name, from `systems/{id}/schedules`. |

#### Response 200 (`Mutation_for_ScheduleRun`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ScheduleRun` | no | What an out-of-band schedule run did. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_schedules_list`

List the schedules of one of systems by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems/{id}/schedules` | `systems_schedules_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_SystemSchedule`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `SystemSchedule[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_sleep_create`

Record one of the sleep of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/sleep` | `systems_sleep_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_SleepBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `force` | `boolean` | yes | Sleep even when no member could wake this system. |
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_PowerSleepOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PowerSleepOutput` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_status_list`

List the status of one of systems by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/systems/{id}/status` | `systems_status_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_SystemDetailOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `SystemDetailOutput[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_unpin_create`

Record one of the unpin of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/unpin` | `systems_unpin_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_MeshUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshUpdateOutput` | no | Tagged result of `system.mesh.update`, one variant per action. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_update_create`

Record one of the update of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/update` | `systems_update_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_SystemUpdateArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SystemUpdateAction or null` | no | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry; `set_retention` writes retention knobs. One of: `enable_cap`, `disable_cap`, `recheck_cap`, `set_retention`. |
| `channel` | `string or null` | no | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `component` | `UpdateComponent or null` | no | What to update; the orca binary and host when omitted. One of: `orca`, `web`. |
| `daemon` | `string or null` | no | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). |
| `days` | `number or null` | no | Age cap in days. Pass to set, omit to leave unchanged. |
| `dev_source` | `string or null` | no | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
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

#### Response 200 (`Mutation_for_SystemUpdateResult`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SystemUpdateResult` | no | Untagged so the default (`action` omitted) `Update` variant serializes as a bare `SystemUpdateOutput` — preserving every existing wire decoder (the mesh `peer_update_state` cache decodes `SystemUpdateOutput` straight from a `{}` call). |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `systems_wake_create`

Record one of the wake of systems by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/systems/{id}/wake` | `systems_wake_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SystemKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_WakeSent`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WakeSent` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `ArmReport`

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `string or null` | no | The mode now in effect, read back from the kernel; null when unreadable. |
| `iface` | `string` | yes |  |
| `liveError` | `string or null` | no |  |
| `mac` | `string` | yes |  |
| `persistError` | `string or null` | no |  |
| `persistedBy` | `string or null` | no | `systemd-link` once the `.link` file names this NIC. |
| `readError` | `string or null` | no | Why the mode could not be read back. |

### `AssetDigest`

The sha256 a release asset was verified with before it was rolled out. A pinned apply refuses any downloaded bytes that match none of the pinned digests.

| Field | Type | Required | Description |
|---|---|---|---|
| `asset` | `string` | yes |  |
| `sha256` | `string` | yes |  |

### `BulkFilter_for_SystemFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `health` | `string or null` | no |  |
| `state` | `SystemState or null` | no | One of: `up`, `asleep`, `busy`, `unreachable`, `stale`. |

### `BulkResult_for_MeshInstance`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_MeshInstance[]` | yes |  |

### `CronChangeOutput`

| Field | Type | Required | Description |
|---|---|---|---|
| `after` | `string` | yes |  |
| `applied` | `boolean` | yes | True only when the new crontab was installed and read back identical. |
| `before` | `string` | yes |  |
| `changed` | `boolean` | yes | False when the edit was a no-op. |
| `diff` | `string[]` | yes | Changed lines, `-` removed / `+` added. |
| `expectedCurrent` | `string` | yes | sha256 of `before`. |
| `user` | `string` | yes |  |

### `DiskPressure`

The fullest volume on a system.

| Field | Type | Required | Description |
|---|---|---|---|
| `avail_gb` | `integer or null` | no | Free space on that volume, whole GB. |
| `path` | `string` | yes | Mount point of the fullest volume. |
| `tone` | `DiskTone` | yes | Disk pressure tone: `ok` above the warn free-space floor, `warn` below it, `critical` below the critical floor. One of: `ok`, `warn`, `critical`. |
| `used_pct` | `integer (uint8)` | yes |  |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAt` | `Timestamp or null` | no | When `activities.patch` starts answering `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revision` | `string or null` | no | Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `FetchReleaseAssetOutput`

Result of [`system_fetch_release_asset`]. `asset_b64` is base64-STANDARD of the raw binary bytes; `sha256` is the hex digest the holder verified against the release `.sha256` blob (callers MUST re-verify after decode before swapping).

| Field | Type | Required | Description |
|---|---|---|---|
| `asset_b64` | `string` | yes |  |
| `sha256` | `string` | yes |  |
| `version` | `string` | yes |  |

### `Finding`

One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `detail` | `string` | no |  |
| `kind` | `FindingKind` | yes | What is wrong; one of the kinds its source declared. |
| `remediation` | `Remediation[]` | no | The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`. |
| `severity` | `DiagnosticSeverity` | yes | How serious a [`Finding`] is. Ordered least→most severe. One of: `ok`, `info`, `warn`, `crit`. |
| `source` | `string` | no |  |
| `subject` | `string` | yes |  |

### `HardeningApplied`

What an approved hardening change did on each step.

| Field | Type | Required | Description |
|---|---|---|---|
| `steps` | `HardenOutcome[]` | no |  |

### `LeafCertState`

This system's mesh leaf certificate: which one it is and when it renews.

| Field | Type | Required | Description |
|---|---|---|---|
| `next_renewal_at` | `Timestamp` | yes | When this system next asks a CA holder to renew it. |
| `not_after` | `Timestamp` | yes | When the certificate expires. |
| `serial` | `string` | yes |  |

### `LogAction`

One repair a plan pinned; executing re-checks it first.

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `"set-engine-log-defaults"` | no |  |
| `app` | `string` | no |  |
| `bytes` | `integer (uint64)` | no |  |
| `dir` | `string` | no |  |
| `id` | `string` | no |  |
| `level` | `string` | no |  |
| `maxAgeHours` | `integer (uint64)` | no |  |
| `maxFiles` | `integer (uint64)` | no |  |
| `maxSizeMb` | `integer (uint64)` | no |  |
| `maxUseMb` | `integer (uint64)` | no |  |
| `name` | `string` | no |  |
| `path` | `string` | no |  |
| `paths` | `string[]` | no |  |
| `provider` | `string` | no |  |
| `runtime` | `RuntimeKind` | no | Which container runtime backs an adapter / container row. `RuntimeKind` is the single discriminator the reconciler keys on when it picks a remediation primitive (e.g. `docker start` vs `pct start` vs `machinectl start`). Adding a new runtime in the future means adding a variant here, implementing [`RuntimeAdapter`] for it, and teaching [`detect_available_runtimes`] to probe for it. One of: `docker`, `lxc`, `podman`, `nspawn`. |
| `unit` | `string` | no |  |

### `MeshCreateOutput`

Result of `system.join`: the membership accept payload.

| Field | Type | Required | Description |
|---|---|---|---|
| `inviterAddr` | `string` | no |  |
| `inviterHostname` | `string` | no |  |
| `inviterPeerId` | `string` | no |  |
| `inviterPort` | `integer (uint16)` | no |  |
| `meshId` | `string` | no |  |
| `secure` | `boolean` | no |  |

### `MeshDiscoveryRowDto`

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | yes |  |
| `can_invite` | `boolean` | yes |  |
| `candidate_id` | `string or null` | no | The UUIDv7 this host minted for the discovered candidate when it first saw it; the id to join it by when it advertises none. Absent from a daemon that predates candidate ids. |
| `discovery_state` | `string` | yes | mDNS-advertised membership: `"unclaimed"` or `"mesh:<mesh_id>"`. Named `discovery_state` (not `state`) so it doesn't collide with the `#[serde(tag = "state")]` discriminant on [`MeshMember`], which would otherwise clobber the `"discovered"` tag and break state filtering. |
| `first_seen_at` | `integer (int64)` | yes |  |
| `hostname` | `string` | yes |  |
| `id` | `string or null` | no | The discovered system's id, when it advertises one. |
| `last_seen_at` | `integer (int64)` | yes |  |
| `port` | `integer (uint16)` | yes |  |
| `pubkey_fp` | `string` | yes |  |

### `MeshForgetOutput`

| Field | Type | Required | Description |
|---|---|---|---|
| `notified` | `MeshForgetNotice[]` | yes | Per-member fan-out result. |
| `peerId` | `string` | yes |  |
| `rowsRemoved` | `integer (uint32)` | yes | Rows deleted on THIS host across mesh_peers/mesh_discovery/offers. |

### `MeshFounding`

A mesh founded on this system: its id, and this system as the first secure member.

| Field | Type | Required | Description |
|---|---|---|---|
| `founder` | `string` | yes |  |
| `hostname` | `string` | yes |  |
| `meshId` | `string` | yes |  |

### `MeshInstanceAddress`

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `string` | yes |  |
| `kind_label` | `string` | yes |  |
| `value` | `string` | yes |  |

### `MeshPendingOfferDto`

| Field | Type | Required | Description |
|---|---|---|---|
| `created_at` | `integer (int64)` | yes |  |
| `direction` | `string` | yes |  |
| `expires_at` | `integer (int64)` | yes |  |
| `inviter_peer_id` | `string or null` | no |  |
| `mesh_id` | `string or null` | no |  |
| `offer_id` | `string` | yes |  |
| `peer_addr` | `string` | yes |  |
| `peer_hostname` | `string` | yes |  |
| `peer_port` | `integer (uint16)` | yes |  |
| `peer_pubkey_fp` | `string` | yes |  |
| `ttl_secs` | `integer (int64)` | yes |  |

### `MeshPortStatus`

This system's mesh port: where it listens, whom it admits and whether the firewall agrees.

| Field | Type | Required | Description |
|---|---|---|---|
| `admittedPeers` | `integer (uint32)` | yes |  |
| `boundRoutes` | `MeshRoute[]` | yes | The mesh-facing routes the mesh port is bound to. |
| `dialableRoutes` | `MeshRoute[]` | yes | Every dialable route of this system, by the id `mesh_routes` takes. |
| `firewall` | `FirewallSync` | yes | Whether the firewall admits only the admitted peers to the mesh port. One of: `pending`, `synced`, `failed`, `unsupported`. |
| `joinOpen` | `boolean` | yes | Whether the join listener is open for an outstanding join token. |
| `listener` | `ListenerState` | yes | Whether the mesh port is open, and why not. One of: `stopped`, `listening`, `no_mesh_ca`, `no_mesh_route`. |
| `mdns` | `boolean` | yes | Whether this system advertises itself over mDNS. |
| `meshRoutes` | `array or null` | no | The route ids marked mesh-facing; unset binds every dialable route. |

### `MeshRosterEntry`

A joined member as the answering system holds it. The answering system's own row carries its `mesh` identity.

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | no | Legacy single dial address. No longer serialized — every address now lives in `addresses` as an equal channel (there is no privileged "primary" address). Kept as a `serde(default)` inbound field so rosters from pre-collapse peers (which still send `addr`) still deserialize, and as an internal fallback until every peer advertises a full `addresses` snapshot. The shaping layer folds this value into `addresses` so nothing is lost when it stops being serialized. |
| `asleep` | `boolean` | no | The system announced it is asleep. Nothing contacts it until it wakes, so `reachable` is left unset rather than reported as a failure. |
| `channel` | `string or null` | no | Peer-reported release channel. |
| `frontend` | `string or null` | no | Peer-reported "embedded" / "disabled" UI flag. |
| `hostname` | `string` | yes |  |
| `id` | `string` | yes | Aliases decode rosters from peers that still emit `peer_id`. |
| `last_seen_at` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `latency_ms` | `integer or null` | no | Round-trip latency of the `mesh/ping` probe, milliseconds. |
| `local` | `boolean` | no | True for the synthetic local-host row prepended to `system.list`. Remote peers are always false. Lets UIs flag "this is me" without string matching the hostname. |
| `mesh` | `MeshIdentity or null` | no |  |
| `mode` | `string or null` | no | Peer-reported daemon mode: "daemon" \| "parked" \| "dev". |
| `pinned_to` | `string or null` | no | Peer-reported version pin if set. |
| `plugin_tools` | `PeerPluginTool[]` | no | Plugin tools loaded on this system. Only the responder's own row carries them; peers cache them so every member lists and routes them. |
| `port` | `integer (uint16)` | yes |  |
| `probe_error` | `string or null` | no | Error string from the probe path (ping / runtime-spec / update-check). First failure wins so the UI has one line to surface. |
| `pubkey_fp` | `string or null` | no | Bootstrap-pubkey fingerprint of this peer, as known to the responder. Propagated through roster sync so peers learned via intermediary can transitively pin the fp instead of arriving with `None` — without this, mesh/exec from a roster-synced peer is refused with "no pinned bootstrap key" forever after. |
| `reachable` | `boolean or null` | no | `mesh/ping` succeeded inside the fanout budget. `None` when probing was skipped (e.g. departed peers); `Some(false)` when the dial errored. |
| `routes` | `Routes` | no | Multi-channel routes (LAN v4/v6, Tailscale, FQDN, …) as shared [`Route`]s. May be empty for peers paired before slice 4 of the host-addressing plan landed. |
| `status` | `string` | yes | "active" \| "departed". |
| `system` | `TopologyFacts or null` | no | Lean topology facts (hostname/type/cluster/virt/macs/claims/primary IPs) projected from the peer's `system.detail`. Drives parent-inference, cluster grouping, and host-card rendering. `None` when the probe failed. |
| `target` | `string or null` | no | Peer-reported build target triple. |
| `update_available` | `boolean or null` | no | True when an update is available for the peer (and not blocked by `pinned_to`). |
| `update_checked_at` | `Timestamp or null` | no | When the last successful `systems.update.create` dry-run probe against this peer ran. `None` until the periodic probe has succeeded at least once (or for the synthetic local-host row). |
| `update_latest` | `string or null` | no | Latest release tag visible to the peer on its channel. Pulled from the peer's `systems.update.create` dry run; `None` when the probe failed or timed out. |
| `version` | `string or null` | no | Peer-reported `system.runtime-spec.version`. |

### `MeshUpdateOutput`

Tagged result of `system.mesh.update`, one variant per action.

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | no |  |
| `cleared` | `boolean` | no | `true` if a `departed_at` flag was actually cleared. `false` means the peer either wasn't departed or doesn't exist locally. |
| `expiresAt` | `Timestamp` | no | UTC instant as an RFC 3339 string. |
| `id` | `string` | no |  |
| `inviterAddr` | `string` | no |  |
| `inviterHostname` | `string` | no |  |
| `inviterPeerId` | `string` | no |  |
| `inviterPort` | `integer (uint16)` | no |  |
| `meshId` | `string` | no |  |
| `peer_id` | `string` | no |  |
| `require_bound` | `boolean` | no |  |
| `rowsRemoved` | `integer (uint32)` | no | Rows removed from `mesh_pending_offers`. |
| `secure` | `boolean` | no |  |
| `token` | `string` | no | Single-use token a joiner passes to `system.join --action join --token`. |

### `PinBody`

Hold a system at one version, or release it.

| Field | Type | Required | Description |
|---|---|---|---|
| `version` | `string or null` | no | The version to hold the system at; omit to clear the pin. |

### `PinnedItem`

One removal a dry run pinned; executing re-checks it first.

| Field | Type | Required | Description |
|---|---|---|---|
| `branch` | `string or null` | no |  |
| `bytes` | `integer (uint64)` | yes |  |
| `class` | `CleanupClass` | yes | One of: `rust-targets`, `ci-cache`, `sccache`, `go-cache`, `package-caches`, `worktrees`. |
| `detail` | `string` | yes |  |
| `head` | `string or null` | no | The worktree branch head the plan saw. |
| `kind` | `ItemKind` | yes | One of: `build-output`, `go-cache`, `npm-cache`, `pnpm-store`, `worktree`. |
| `lastUsedUnix` | `integer (uint64)` | yes |  |
| `path` | `string` | yes |  |
| `repo` | `string or null` | no |  |

### `PowerConfig`

| Field | Type | Required | Description |
|---|---|---|---|
| `modelPorts` | `array or null` | no | Ports this system serves models on. Other members send model requests only to these. Absent inherits the broader scope. Default: none. |
| `sleepAfterIdleSecs` | `integer or null` | no | Suspend this system once its user and orca have both been idle this long. Absent inherits the broader scope; 0 never sleeps. Default: never. |
| `wakeFor` | `array or null` | no | Work another member may wake this system for while it sleeps, e.g. `model`. Absent inherits the broader scope; empty wakes for nothing. Default: nothing. |
| `wakeWaitSecs` | `integer or null` | no | How long this member waits for a system it woke to say it is awake. Default: 90. |

### `PowerReport`

A system's power: wake-on-LAN modes, its policy and what it can inspect.

| Field | Type | Required | Description |
|---|---|---|---|
| `inspect` | `PowerInspectOutput` | yes |  |
| `policy` | `ResolvedPolicy` | yes |  |
| `supported` | `boolean` | yes |  |
| `wol` | `NicWol[]` | yes |  |
| `wolUnreadableReason` | `string or null` | no | Interfaces whose mode is unknown; `null` when every mode was read. |

### `PowerSleepOutput`

| Field | Type | Required | Description |
|---|---|---|---|
| `announcedTo` | `AnnounceResult[]` | yes |  |
| `noWakePath` | `string or null` | no | Why no member can wake this system; set only when `force` slept anyway. |
| `unreadableNics` | `string or null` | no | NICs left out of the wake target because their mode is unreadable. |

### `PromotionGrant`

Single-use promotion grant signed by the mesh CA over `<target>:<issued_at>:<expires_at>:<nonce>`.

| Field | Type | Required | Description |
|---|---|---|---|
| `expiresAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `issuedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `nonce` | `string` | yes |  |
| `signature` | `string` | yes |  |

### `RepairOutput`

What a repair did, by kind.

| Field | Type | Required | Description |
|---|---|---|---|
| `freedBytes` | `integer (uint64)` | no |  |
| `granted` | `string[]` | no |  |
| `items` | `CleanupItem[]` | no |  |
| `notGranted` | `string[]` | no |  |
| `sudoers` | `SudoersRepairPlan` | no |  |

### `RollStatus`

The last fleet roll this system ran, read from its run record.

| Field | Type | Required | Description |
|---|---|---|---|
| `ageSecs` | `integer (uint64)` | yes | Seconds since the record was last written; a roll rewrites it after every host, so a small age means one is probably still running. |
| `dryRun` | `boolean` | yes |  |
| `failed` | `integer (uint32)` | yes |  |
| `record` | `string` | yes | Absolute path of the run record. |
| `skipped` | `integer (uint32)` | yes | Systems the roll left alone because they are pinned or asleep. |
| `updated` | `integer (uint32)` | yes |  |

### `ScheduleRun`

What an out-of-band schedule run did.

| Field | Type | Required | Description |
|---|---|---|---|
| `durationMs` | `integer (int64)` | yes |  |
| `error` | `string or null` | no |  |
| `job` | `string` | yes |  |
| `ok` | `boolean` | yes |  |

### `ServiceRestart`

What a service restart ran and whether it worked.

| Field | Type | Required | Description |
|---|---|---|---|
| `error` | `string or null` | no | Why not, when `restarted` is false. |
| `init` | `string` | yes | The service manager that ran it. |
| `restarted` | `boolean` | yes |  |
| `service` | `string` | yes |  |
| `steps` | `string[]` | yes | The commands run, in order. |

### `SystemChanges`

The system fields to set; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `leafLifetimeHours` | `integer or null` | no | Mesh-wide lifetime of node certificates in hours, 1 to 48 (default 12). Signed by a CA holder and replicated, so it runs on a secure member. |
| `maxOfflineDays` | `integer or null` | no | Mesh-wide days a system may stay offline and still re-enrol on its own, 1 to 365 (default 90). Runs on a secure member. |
| `mdns` | `boolean or null` | no | Whether this system advertises a mesh id and fingerprint over mDNS. Off unless set; applies on restart. |
| `meshRoutes` | `array or null` | no | The ids of the routes the mesh port binds, from `transport.dialable_routes`, e.g. `tailscale_v4:100.64.0.9`. |
| `power` | `PowerConfig or null` | no | This system's power policy: idle sleep and wake-on-LAN. It layers over the mesh-wide policy. |
| `remediation` | `RemediationPolicy or null` | no | Whether this system's repairs ask first (`notify`, the default) or run on their own (`auto_fix`, `auto_fix_notify`). One of: `auto_fix`, `auto_fix_notify`, `notify`, `disabled`. |
| `tier` | `SystemTier or null` | no | `secure` promotes the system with a mesh-CA-signed grant; `insecure` demotes it. Runs on a secure member. One of: `secure`, `insecure`. |

### `SystemCronListOutput`

| Field | Type | Required | Description |
|---|---|---|---|
| `entries` | `CronEntry[]` | yes | Job lines, enabled and commented out. Env, comment and blank lines are only in `raw`. |
| `hash` | `string` | yes | sha256 of `raw`; pass as `expectedCurrent` to `systems/{id}/cron`. |
| `raw` | `string` | yes |  |
| `user` | `string` | yes |  |

### `SystemDetailOutput`

What this system is running and how it is doing now.

| Field | Type | Required | Description |
|---|---|---|---|
| `age_ms` | `integer or null` | no | Milliseconds since this report was collected. |
| `agent_hosts` | `AgentHostStatus[]` | no |  |
| `alerts` | `integer (uint32)` | no | Active user-audience notifications on this system. |
| `binary` | `BinaryStatus` | no |  |
| `capabilities` | `CapabilityRow[]` | no |  |
| `channel` | `string or null` | no | Release channel marker (`stable` \| `beta`). `None` when no channel marker has been written. (Legacy `rc`/`prerelease` markers read as `beta`; a legacy `dev` marker reads as `stable`.) |
| `channels` | `HostChannel[]` | no | Every addressing channel for this host (LAN, Tailscale, manual overrides, etc.). Was `system.host.detail.channels`. |
| `daemon` | `DaemonRuntimeStatus` | no | Runtime snapshot of the orca daemon: running / pid / port / uptime_seconds. The `mode` and `version` of the running daemon are sourced into the parent fields above. |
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
| `storage` | `StorageReport` | no | orca.db + logs dir footprint. Used by UI host drawer + alerts. |
| `target` | `string` | no | Build target triple of this binary (e.g. `aarch64-apple-darwin`). |
| `topology` | `TopologyFacts` | no | Lean topology facts for roster/inference/host-card rendering. It stays small enough to traverse the mesh and never dials on a read path. |
| `vault` | `VaultStatus` | no |  |
| `version` | `string` | no | Orca version from `utils::build_info::version()`. |

### `SystemSchedule`

A job this system runs on a cron schedule, with its next and last run.

| Field | Type | Required | Description |
|---|---|---|---|
| `cron` | `string` | yes |  |
| `job` | `string` | yes | The tool the schedule runs. |
| `lastRunError` | `string or null` | no |  |
| `lastRunOk` | `boolean or null` | no |  |
| `lastRunStarted` | `string or null` | no |  |
| `name` | `string` | yes |  |
| `nextRun` | `string or null` | no | Next run (RFC 3339, UTC); `null` when the cron does not parse. |
| `ownerless` | `string or null` | no | Why the scheduler refuses to run it; re-save it to take ownership. |

### `SystemUpdateResult`

Untagged so the default (`action` omitted) `Update` variant serializes as a bare `SystemUpdateOutput` — preserving every existing wire decoder (the mesh `peer_update_state` cache decodes `SystemUpdateOutput` straight from a `{}` call).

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
| `routes` | `WebRouteStatus[]` | no | Every registered exact path and its active owner + contenders. |
| `runRecord` | `string or null` | no | Absolute path of the run record this fan-out writes after every host. Surfaced as a field, not only as a note, because it is the ONLY way a caller recovers the outcome of an applying roll: the last act of the roll restarts the local daemon and severs the caller's connection (#625). `None` when no orca home was resolvable. |
| `selected` | `WebRouteStatus or null` | no | Set when this call assigned an owner (`path` was provided). |
| `state` | `string` | no | `available` \| `absent` \| `disabled`. |
| `systems` | `FleetSystemResult[]` | no | Per-host daemon update plan/results, in apply order (local last). |
| `update_available` | `boolean or null` | no | True when `latest` is strictly newer than `current_version` under semver. Always false for a dev build (`-dev+g<sha>`, `-dev+local`). Computed server-side so REST/MCP/CLI callers and the web UI all agree without re-implementing the comparator. `None` when either side is missing or unparseable. |
| `versions_page` | `integer (uint)` | no | Zero-based page index echoed back (defaults resolved server-side). |
| `versions_per_page` | `integer (uint)` | no | Page size echoed back (defaults resolved server-side). |
| `versions_total` | `integer (uint)` | no | Total number of releases visible on this channel (the full list length, not the returned page) — drives a pager alongside `available_versions`. |

### `Tagged_for_MeshInstance`

A row tagged with the mesh it lives in.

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
| `mesh` | `string` | yes | The row's home mesh; writes go there. |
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

### `TopologyFacts`

Lean topology facts surfaced on the roster's `system.detail` and carried through the mesh roster (`MeshPeerDto`/`MeshInstance`) so parent-inference, cluster grouping, and host-card rendering work without fetching the fat `SystemInfoReport`. Every field here is one the roster/topology consumers actually read. Projected from a collected `SystemInfoReport` via `From`.

| Field | Type | Required | Description |
|---|---|---|---|
| `claims` | `array or null` | no | Things this host claims to run (VMs/containers/LXCs). Each claim's `macs` is matched against peers' `macs` to build the topology tree. Absent when the answering verb does not report claims (`system.list`); an empty list means the host reported none. |
| `cluster` | `string or null` | no | Cluster membership (self-reported, mesh-propagated). |
| `fqdn` | `string or null` | no |  |
| `hostname` | `string or null` | no | OS hostname (`System::host_name`). |
| `macs` | `string[]` | no | This host's interface MACs — the join key inference matches against other peers' claims. |
| `parent_kind` | `string or null` | no | Kind of parent edge (`hypervisor` / `host`). |
| `parent_peer_id` | `string or null` | no | Inferred parent peer id (mac-match on claims). Written by the mesh inference pass. |
| `primary_ipv4` | `string or null` | no |  |
| `primary_ipv6` | `string or null` | no |  |
| `system_type` | `string or null` | no | Canonical system-type tag (`proxmox-ve`, `unraid`, `macos`, ...). |
| `system_type_label` | `string or null` | no | Human label for `system_type` (server-owned). |
| `virtualization` | `string or null` | no | Hypervisor / container kind (`kvm`, `lxc`, `docker`, `none`, ...). |

### `VersionEntry`

Single entry in the version-picker list. Tag is the GitHub release tag (with or without `v` prefix as returned by GitHub). Callers compare `tag` against the response's `current_version` to mark the running build — the entry no longer carries a redundant `is_current` flag.

| Field | Type | Required | Description |
|---|---|---|---|
| `prerelease` | `boolean` | no |  |
| `published_at` | `Timestamp or null` | no |  |
| `tag` | `string` | no |  |

### `WakeSent`

| Field | Type | Required | Description |
|---|---|---|---|
| `macs` | `string[]` | yes |  |
| `sentTo` | `string[]` | yes |  |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/systems"
```
