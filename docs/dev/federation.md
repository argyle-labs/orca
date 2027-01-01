# Mesh federation

Two meshes link and show up as one combined experience, while each stays its own mesh. Code: `projects/mesh/src/federation/`.

## What a link is

- Each mesh keeps its own CA, roster, raft group and admins. A link never merges them.
- A link is mutual and explicit:
  1. An admin of mesh A makes an invite with `POST /v1/meshes/{a}/invite {expectedCaFp, routes}` (step-up). `expectedCaFp` comes from mesh B's link code, and the invite is pinned to it. The token holds A's trust anchor (CA fingerprint, federation routes, grant-signing key), the pinned fingerprint and a one-time nonce. It expires in 10 minutes. Making it opens the federation invite listener (mesh port + 2) for that nonce and CA only, taking just the first handshake; redeeming, revoking (`{revoke: nonce}`) or expiry closes it.
  2. An admin of mesh B redeems it with `POST /v1/meshes {token}`. B records the link and sends A a handshake with its own anchor. A redeems the nonce once.
  3. An admin of each side approves it with `PATCH /v1/meshes/{id} {approve: true}`. The approval signs that side's grant to the other. The link is `active` only when both signed grants are present.
- Either side revokes with `DELETE /v1/meshes/{id}`. The local side refuses at once; the other side is told with a `revoke` frame.

## Grants

- A grant is a list of `verb:resource` scopes: `read`, `use` or `call` on `workloads`, `titles`, `shares`, `systems` or `backups`.
- The default is `read:workloads`, `read:systems` and `read:titles`.
- A `read` grant needs a resource that declares `watch`; otherwise it is refused with `federation.unwatched`. `shares` watch the `shares` and `mounts` tables and the open audits their health reads (every `db::table::Table` write is announced on the same broadcast; replication ignores unregistered tables); `titles` watch their cache, which announces every stored value (`Swr::changes`).
- `PATCH /v1/meshes/{id} {granted}` re-signs the grant with new scopes; the old grant row is revoked.
- `meshes` create, patch and delete and the invite action require step-up: `verbs(create(step_up), patch(step_up), delete(step_up))`. Any resource verb takes `step_up` and `second_factor` the same way.
- `GET /v1/meshes/{id}/grants` lists both directions.

## Never federated

Sign-in, sessions, tokens, users, credentials, secrets, tier, repair and `meshes` itself. `Grantable` has no variant for them, and parsing names them with `federation.ungrantable`.

## Identity

A federated call runs as `mesh:<id>/user:<id>` with role `federated`. That role ranks below every local role, so it is never admin. `can_mutate` holds only when the grant has a `call` scope, and each call is still checked against the grant's resource and verb.

## Transport

Once linked, federated peers use the mesh port and its mTLS transport; a linked mesh's sources get a federation acceptor and may send only `mesh/federation` frames. The remote CA is an extra trust anchor for its link only: `federation::admitted_peers()` returns one entry per active link, and `federation::admits(link_id, ca_fp)` checks one link. The transport delivers frames (`handshake`, `grant`, `revoke`) through `federation::wire::set_courier` and `wire::receive`, which checks the frame arrived over that link's anchor.

## Data

Data stays where it lives. The other mesh reads it through grants, answered from `unified::CACHE`. No request fans out live.

- **Unified lists.** `#[orca::object(..., federated)]` serves the list as `FederatedListTool`: an optional `mesh` filter, and every row tagged `mesh`. Pages walk this mesh first, then each readable linked mesh, under one cursor. `workloads`, `titles`, `shares` and `systems` are federated.
- **Cache fill.** Every 20 seconds each active link renews a `watch` frame for each granted `read:` resource. The granting side checks the grant, then subscribes to the resource's own change feed as the federated identity and forwards a resync, then each change, as `change` frames. Nothing polls. A 60-second lease ends the watch without renewal; a failed send ends it and the next renewal resyncs.
- **Bounds.** Each mesh and resource holds at most 10,000 rows. Revoking, or a link leaving `active`, drops that mesh's rows.
- **Writes.** A federated resource's create, patch and delete take an optional `mesh`. When it names another mesh, the write goes there as a `call` frame, only if this mesh holds a `call` grant. The home mesh checks the grant with `federation::authorize`, runs the write as `mesh:<id>/user:<id>` and returns the result. Local role checks are skipped there because the grant is the authorisation: the resource and verb that `authorize` admits are the same ones dispatched, the resource set is closed, and only create, patch and delete can be sent.

## Storage

Links and grants live on the consistent tier ([`raft-store.md`](../raft-store.md)) in `federation_links` and `federation_grants`:

- only an admin session on the granting mesh creates them;
- each grant carries the granting mesh's signature;
- rows are immutable except `revoked_at` and `updated_at`.

## Threat model

| Threat | Answer |
| --- | --- |
| A stolen invite | Pinned to the invited mesh's CA, one-time nonce, 10-minute expiry, and the inviter's admin must still approve with step-up |
| A forged grant | Each grant is verified against the signing key in the link's anchor |
| One link's CA reaching another link | Trust anchors are per link; `admits` matches link id and CA fingerprint together |
| A federated caller escalating | Role `federated`, never mapped to a local user or admin; the unfederatable list is closed |
| A revoked mesh still reading | Revocation drops the anchor and the cached rows at once; reads check the registry on every call |
| A remote mesh flooding the cache | Each mesh and resource holds at most 10,000 rows |
| A remote mesh down | Lists answer from cache; health shows `pending` or `down` |
