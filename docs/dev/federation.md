# Mesh federation

Two meshes link and show up as one combined experience, while each stays its own mesh. Code: `projects/mesh/src/federation/`.

## What a link is

- Each mesh keeps its own CA, roster, raft group and admins. A link never merges them.
- A link is mutual and explicit:
  1. An admin of mesh A makes an invite with `POST /v1/meshes/{a}/invite` (step-up). The token holds A's trust anchor (CA fingerprint, federation routes, grant-signing key) and a one-time nonce. It expires in 10 minutes.
  2. An admin of mesh B redeems it with `POST /v1/meshes {token}`. B records the link and sends A a handshake with its own anchor. A redeems the nonce once.
  3. An admin of each side approves it with `POST /v1/meshes/{id}/approve` (step-up). The approval signs that side's grant to the other. The link is `active` only when both signed grants are present.
- Either side revokes with `DELETE /v1/meshes/{id}`. The local side refuses at once; the other side is told with a `revoke` frame.

## Grants

- A grant is a list of `verb:resource` scopes: `read`, `use` or `call` on `workloads`, `titles`, `shares`, `systems` or `backups`.
- The default is `read:workloads` and `read:titles`.
- `PATCH /v1/meshes/{id}` re-signs the grant with new scopes; the old grant row is revoked.
- `GET /v1/meshes/{id}/grants` lists both directions.

## Never federated

Sign-in, sessions, tokens, users, credentials, secrets, tier, repair and `meshes` itself. `Grantable` has no variant for them, and parsing names them with `federation.ungrantable`.

## Identity

A federated call runs as `mesh:<id>/user:<id>` with role `federated`. That role ranks below every local role, so it is never admin. `can_mutate` holds only when the grant has a `call` scope, and each call is still checked against the grant's resource and verb.

## Transport

Federated peers use the same hardened mesh transport. The remote CA is an extra trust anchor for its link only: `federation::admitted_peers()` returns one entry per active link, and `federation::admits(link_id, ca_fp)` checks one link. The transport delivers frames (`handshake`, `grant`, `revoke`) through `federation::wire::set_courier` and `wire::receive`, which checks the frame arrived over that link's anchor.

## Data

Data stays where it lives. The other mesh reads it through grants, answered from `unified::CACHE`, which watch frames refresh. No request fans out live. List endpoints for grantable resources take an optional `mesh` filter (`unified::MeshFilter`) and return rows tagged with their home mesh; `unified::unify` merges local and cached rows. Writes go to the home mesh only under a `call` grant.

## Storage

Links and grants are signed replicated rows (`#[replicate(signed)]`) in `federation_links` and `federation_grants`:

- only an admin session on the granting mesh creates them;
- the member that wrote a row signs it;
- rows are immutable except `revoked_at`.

They move to the `consistent` tier once the raft-consistent store lands.

## Threat model

| Threat | Answer |
| --- | --- |
| A stolen invite | One-time nonce, 10-minute expiry, and the inviter's admin must still approve with step-up |
| A forged grant | Each grant is verified against the signing key in the link's anchor |
| One link's CA reaching another link | Trust anchors are per link; `admits` matches link id and CA fingerprint together |
| A federated caller escalating | Role `federated`, never mapped to a local user or admin; the unfederatable list is closed |
| A revoked mesh still reading | Revocation drops the anchor and the cached rows at once; reads check the registry on every call |
| A remote mesh flooding the cache | Each mesh and resource holds at most 10,000 rows |
| A remote mesh down | Lists answer from cache; health shows `pending` or `down` |
