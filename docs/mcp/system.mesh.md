# system.mesh

## `system.mesh.delete`

Remove mesh membership. `action` selects the target: - `kick` — evict a paired peer: best-effort notify, then drop its `mesh_peers` rows (needs `id`). Default. - `leave` — voluntary self exit: notify every paired peer, then drop all `mesh_peers` rows on this host. LOCAL-ONLY: rejected for remote callers by the mesh listener. - `forget` — hard-delete a stale/orphan `peer_id` here AND fan a one-way forget notice to every live member (needs `id`).

REST: `POST /api/v1/system.mesh.delete` (`systemMeshDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `MeshDeleteAction` | no | `kick` (default), `leave`, or `forget`. One of: `kick`, `leave`, `forget`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | (kick/forget) System to remove. Accepts an id of any UUID version so rows from before UUIDv7 can still be removed. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `storedId` | `string or null` | no | (forget) A stored id spelled exactly as its row holds it — uppercase, braced, or URN — for a row whose id is not canonical. Use instead of `id`. |

### Output (`MeshLeaveOutput or MeshLeaveSelfOutput or MeshForgetOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `notified` | `MeshForgetNotice[]` | no | Per-member fan-out result. |
| `notifyResult` | `string` | no |  |
| `peerId` | `string` | no |  |
| `peers` | `MeshLeaveSelfResult[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `rowsRemoved` | `integer (uint32)` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.mesh.neighbour.list`

orca instances this host sees over mDNS that are not in its mesh: unjoined instances (offer an invite) and members of foreign meshes (shown only, never joined). Foreign meshes are keyed by mesh_id + mesh_fp, never by name.

REST: `POST /api/v1/system.mesh.neighbour.list` (`systemMeshNeighbourList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `foreignMeshes` | `ForeignMeshRecord[]` | yes |  |
| `neighbours` | `Neighbour[]` | yes |  |

## `system.mesh.tier.update`

Change the member tier on this host. `action` selects the operation: - `promote` — promote member `id` to secure with a mesh-CA-signed grant; run on a secure member that holds the mesh CA key. Default. - `demote` — demote this member to insecure; with `id`, revoke member `id` in the secure registry so it is excluded from CA rotations.

REST: `POST /api/v1/system.mesh.tier.update` (`systemMeshTierUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `MeshTierAction` | no | `promote` (default) or `demote`. One of: `promote`, `demote`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string or null` | no | (promote, demote) Target system. Omit to demote this member. |

### Output (`MeshSettingsOutput or ExecutionPlan`)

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
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `secure` | `boolean` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `system.mesh.update`

Mutate mesh membership state on this host (or a `--peer` target). `action` selects the operation: - `settings` — read this member's tier, or accept a promotion grant (`secure=true` + `grant`). Default. - `sync` — force a one-shot replication tick (optional `peer` source filter). - `recover` — clear a stale `departed_at` flag on THIS host (needs `peer_id`). LOCAL-ONLY: rejected for remote callers by the mesh listener. - `cancel_offer` — clear stuck outbound pairing offer(s) for `addr` or `id`. - `unpin` — drop this host's identity pin for `peer_id`, so it is accepted again with a cert that carries no identity name. - `join_token` — issue a single-use, short-lived join token.

REST: `POST /api/v1/system.mesh.update` (`systemMeshUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `MeshUpdateAction` | no | `settings` (default), `sync`, `recover`, `cancel_offer`, `unpin`, `join_token`, `rejoin`, or `require_bound`. One of: `settings`, `sync`, `recover`, `cancel_offer`, `unpin`, `join_token`, `rejoin`, `require_bound`. |
| `addr` | `string or null` | no | (cancel_offer) Joiner address whose outbound offer(s) to clear; use `id` when several joiners share it. (rejoin) Address of the CA holder that issued `token`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `grant` | `PromotionGrant or null` | no | (settings) Single-use mesh-CA-signed grant authorising promotion. |
| `id` | `string or null` | no | (recover/unpin/cancel_offer) Target system. |
| `peer` | `string or null` | no | (sync) Optional source-peer filter (hostname / peer_id / addr). |
| `secure` | `boolean or null` | no | (settings) `true` accepts a mesh-CA-signed `grant` and makes this member secure (see `system.mesh.tier.update --action promote`); `None` reads the current tier. Demote with `system.mesh.tier.update --action demote`. |
| `token` | `string or null` | no | (rejoin) Join token from `action=join_token` on a CA holder. |

### Output (`MeshSettingsOutput or MeshSyncOutput or MeshRecoverOutput or MeshCancelOfferOutput or MeshUnpinOutput or MeshJoinTokenOutput or MeshAcceptOutput or MeshRequireBoundOutput or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `addr` | `string` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `cleared` | `boolean` | no | `true` if a `departed_at` flag was actually cleared. `false` means the peer either wasn't departed or doesn't exist locally. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAt` | `integer (int64)` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string` | no |  |
| `inputs` | `any` | no |  |
| `inviterAddr` | `string` | no |  |
| `inviterHostname` | `string` | no |  |
| `inviterPeerId` | `string` | no |  |
| `inviterPort` | `integer (uint16)` | no |  |
| `meshId` | `string` | no |  |
| `peer_id` | `string` | no |  |
| `peers` | `PeerSyncReport[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `require_bound` | `boolean` | no |  |
| `risk` | `any` | no |  |
| `rowsRemoved` | `integer (uint32)` | no | Rows removed from `mesh_pending_offers`. |
| `secure` | `boolean` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `token` | `string` | no | Single-use token a joiner passes to `system.join --action join --token`. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
