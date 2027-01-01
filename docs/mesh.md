# The mesh

Every systems operation is generated: see [`docs/api/`](api/) and [`docs/cli/`](cli/).

The **mesh** is a small group of orca systems that trust each other because
they are members. Members can ping each other, federate state, and share
secrets; secure members also hold the mesh CA.

This doc covers: what the mesh is, how to add a host, the secrets tiers, how to
leave, and the security model.

## Quick reference

| You want to | Run |
|---|---|
| Start a brand-new mesh (one-time, on the "first" host) | `orca mesh init` |
| See what's on the network | `orca mesh discover` |
| See incoming pairing offers on this host | `orca mesh pending` |
| Accept an offer | `orca systems accept create --id <this-id> --code <6-char-code>` |
| List mesh members | `orca systems list` |
| Promote a member to secure (run on a secure member) | `orca systems patch --id <system-id> --tier secure` |
| Verify a peer end-to-end | `orca systems get --id <system-id>` |
| Show this system's cert serial, expiry and next renewal | `orca systems get --id <system-id>` (`cert`) |
| Set the mesh leaf lifetime (1–48 h) | `orca systems patch --id <secure-id> --leaf-lifetime-hours 12` |
| Rotate the mesh CA (with overlap) | `orca systems rotate_ca create --id <secure-id> --reason <why> [--overlap-days 30]` |
| Leave the mesh (keep local data) | `orca mesh leave` |
| Leave + wipe stored secrets | `orca mesh leave --wipe-secrets` |
| Leave + factory-reset (everything but binary + bootstrap identity) | `orca mesh leave --wipe-all` |

A `<system-id>` is the system's UUID, never its hostname or address. Look one
up in the `id` column of `orca systems list`. To run a verb with no id argument on another system, address the call with the
interim selector (`--peer <system-id>` on the CLI, `peer` in MCP arguments, the
`X-Orca-Peer` header on REST) until verbs address systems by id themselves
(orca#815).

## What the mesh is

The mesh is one or more orca systems that have exchanged mesh-CA-signed client
+ server TLS certificates. Membership unlocks:

* **mTLS peer-to-peer**: every mesh-internal call (e.g. `mesh/ping`,
  federated tool calls) is mTLS-authenticated by the shared mesh CA.
* **Membership is trust**: a peer is trusted when its leaf cert chains to the
  mesh CA, is unexpired, carries the CN pinned to that member, and the member
  has not departed or been forgotten. There are no per-peer trust levels.
* **Secrets tiers**: every member is `secure` or insecure. An insecure
  member holds only its own secrets (names under a plugin installed on it);
  a secure member may also hold other members'. Joiners start insecure.

The mesh has no central server. Every member is symmetric once they hold the
mesh CA key. The first host is just the one that started the mesh.

## Joining the mesh

The fast path is fully automatic on a shared LAN.

1. **Start orca on the joiner.** On first boot it generates a per-host
   Ed25519 *bootstrap key* and begins advertising itself on mDNS
   (`_orca._tcp.local.`) as `unclaimed`.
2. **Any secure mesh member on the LAN sees the advertisement** and
   automatically pushes a `mesh/offer` over the bootstrap channel (a
   dedicated TLS SNI, `mesh-bootstrap.orca.local`, that doesn't require a
   client cert). The offer carries the mesh CA cert, the mesh id, and the
   hash of a 6-character pairing code. The inviter prints the code in its
   daemon log so the user can read it on screen.
3. **On the joiner, `orca mesh pending`** shows the offer.
4. **`orca systems accept create --id <this-id> --code <code>`** dials the inviter (TLS pinned to the
   inviter's bootstrap pubkey from the offer), sends two CSRs (client +
   server) plus the raw code, and receives signed certs back. The joiner
   installs the certs, records the inviter in `mesh` peer rows, and is now a
   full mesh member.

After this:

* `orca systems get --id <inviter-id>` should succeed both directions
  (`orca systems list` shows the inviter's `id`).
* `orca systems list` on both hosts shows the other.
* The joiner is **insecure** until a secure member promotes it with
  `orca systems patch --id <joiner-id> --tier secure`.

### Manual fallback (no mDNS)

mDNS is link-local. If the joiner is on a different subnet, blocked by a
firewall, or you just want to be explicit:

* On the inviter: `orca systems join_token create --id <inviter-id>` — issues a
  one-time token and opens the inviter's join window.
* On the joiner: `orca systems create --addr <ip[:port]> --token <token>` — pulls the
  offer from the inviter's join listener and completes pairing.

The joiner never listens: a joiner has no mesh CA and so no port, and the inviter
never pushes to it. `--addr` takes `host`, `ip`, `host:port`, `ip:port`, or
`[ipv6]:port` — the default port is the orca plugin port (12002 on
default installs).

> Cross-subnet *discovery* (gossiping offers across already-paired peers)
> is on the roadmap. v1 supports cross-subnet pairing only via the manual
> address path above.

## Secrets tiers (secure / insecure)

```
orca systems patch --id <system-id> --tier secure   # on a secure member holding the mesh CA key
orca systems patch --id <this-id> --tier insecure                     # demote this member
orca systems get --id <this-id>                        # current tier
```

* **insecure** (default for every joiner): stores and resolves only its own
  secrets — names of the form `<plugin>.<...>` where `<plugin>` is installed
  on this member (e.g. `opnsense.main.api_key` on the member running the
  opnsense plugin). Any other name is refused, and it never serves secret
  values (`secrets.reveals.create`) to mesh peers.
* **secure**: may additionally hold other members' secrets and act as a
  secret source for peers.

A member cannot promote itself. `promote` runs on a secure member holding the
mesh CA key: it signs a short-lived grant (10 min) naming the target member
with the mesh CA key, and the target verifies that signature against its own
copy of the mesh CA cert before switching to secure. Membership alone confers
no promotion rights. Leaving the mesh removes the tier entirely.

Only a secure member ever holds the mesh CA private key. After a promotion the
promoter pushes the key to the new secure member, and demoting a member
deletes its copy. An insecure member found holding the key at startup deletes
it, unless no other member proves it holds the key. The last secure member
holding the CA key cannot be demoted.

`mesh/push-ca-key` and `mesh/push-ca-state` are accepted only when:

* the sender is a verified member (known, not departed, not forgotten);
* the receiver is secure;
* the push carries a proof signed with the mesh CA key the receiver pins,
  binding the method, the receiver, the sender, a 2-minute expiry, a nonce and
  the SHA-256 of the payload, so a changed byte, a relay to another member or
  a stale push is refused;
* the nonce has not been seen before (replay).

A CA state push must also be a rotation chained from the receiver's current
CA; it is signed with that current CA key.

The CA key goes only to the member a `promote` just granted. CA state goes
only to members that sign a fresh nonce with the current CA key. A member's
own claim to be secure never decides who receives key material, and a member
becomes secure only by accepting a CA-signed promotion grant.

### Bound envelopes

Every credential-changing mesh message is a bound envelope
(`pki::BoundEnvelope`): a signature over a length-prefixed encoding of
the method, sender, receiver, nonce, expiry (at most 5 minutes) and the
SHA-256 of the payload. The receiver checks every field and records the nonce
in `mesh_seen_nonces`, which survives restarts and holds only UUID nonces that
expire within 15 minutes. Entries are pruned 5 minutes after they expire.
Running counters cap the store at 100,000 nonces in total and 10,000 per
sender. `mesh/exec` caller tokens may use at most 80,000, which leaves room for
credential methods. A caller-token nonce is recorded only after the user and
role checks pass, so a refused token does not use up store space.

| Path | Signed by | Receiver binding |
|---|---|---|
| `mesh/push-ca-key` | mesh CA key | receiver id + the promotion grant nonce the receiver consumed |
| `mesh/push-ca-state` | mesh CA key | receiver id |
| `mesh/replicate-push` | sender's pinned bootstrap key (active members only) | receiver id |
| `mesh/replicate-export` | exporter's pinned bootstrap key | requester id + the requester's nonce |
| `mesh/refresh-cert` | requester's pinned bootstrap key | signer id |
| `mesh/exec` caller tokens | caller's pinned bootstrap key | target id; payload carries user, tool and args hash |

A clock-based refusal carries the receiver's time (`[receiver_time=…]`). The
sender records the offset for that member and signs again once using the
receiver's clock, so a member whose clock is minutes off can still refresh
its certificates, push CA material, and run `mesh/exec`.

Rollout: `mesh/ping` reports `bound_envelopes: true`. A member that
advertises support, or has sent a bound envelope, is marked in
`mesh_peers.bound_envelopes`, and from then on its unbound envelopes are
refused. Unbound envelopes from members that have never advertised support
are accepted until a CA holder runs
`orca systems require_bound create --id <this-id>`. That switch is refused
while any active member has not yet advertised support. Once on, it is a
CA-signed, replicated, one-way policy, and every unbound envelope is refused.
Until then, `systems.list` still emits `local_secure`/`peer_secure` = true on
joined rows for daemons that predate membership-as-trust; once the switch is
on, it stops.

### Secure registry

`mesh_secure_registry` is a replicated, append-only list of CA-signed grants
and revocations. `mesh_policy` (the require-bound switch) works the same way.
Each row is verified against the current or previous mesh CA when it is
merged from a peer (a row that fails is dropped) and again when it is read. A
replicated copy can never change or delete an existing row.

- `promote` records a grant. A secure CA holder that the registry does not
  list yet (a founder, or a holder from before the registry) registers itself
  at startup.
- `orca systems patch --id <member> --tier insecure` (run on a CA
  holder) records a revocation. The member does not need to take part. As
  soon as a merge brings in its own revocation, it demotes itself and purges
  its CA key, with no restart needed.
- `orca mesh ca rotate` and the CA key push after a promotion go only to
  members that hold a grant with no revocation under the same or a newer CA,
  and that also prove the claim right then. For a rotation, the member must
  sign a fresh nonce with the outgoing CA key. For a key push, it must have
  consumed that promotion's grant.
- A revoked member can still sign with the CA key it kept, so it could forge
  a new grant for itself. To stop that, a revocation blocks every grant signed
  under the same CA, and only rotation lifts it. Rotation re-signs the grants
  still in force under the new CA, which the revoked member never receives.
  To promote a revoked member again, rotate the CA first.

### Recovering a locked-out member

If the mesh refuses a member (for example, it lost its bootstrap key, or a
binding change shut it out):

1. Run `orca systems forget create --id <member>`.
2. On the same holder, run `orca systems join_token create --id <holder-id>`.
3. On the locked-out member, run
   `orca systems rejoin create --id <this-id> --addr <holder> --token <token>`.

`rejoin` is local-only. It checks the token, drops this member's local mesh
membership, and joins again through the holder. Joining clears the forget
tombstone.

`systems.patch` with `tier` is super-admin,
sensitive and local-only: it needs a verified second factor (the owner's local
CLI is exempt), an admin is refused, and a remote peer can never drive it over
`mesh/exec`. The target of a `promote` receives its grant through
`systems/{id}/grant`, which is an admin,
remote-callable verb. A grant's issue time tolerates 30 s of clock skew, and a member
refuses any grant consumed within one grant lifetime (10 min) of its last
demotion.

A `mesh/exec` caller token acts with the lower of the named user's role and
the token's role. Every role-gated tool is a custody tool unless it is marked
`remote_admin = true` in `#[orca::tool]` or in its plugin manifest entry. A
custody call is refused unless the signing peer proves it holds the mesh CA key
by signing the token nonce with it. A host relaying a mesh call onward forwards
the verified caller and never attaches its own proof. A schedule saved over the
mesh without a proof never runs a custody job, and `schedule.create` refuses to
run one for a mesh caller without a proof.

A demotion or the post-startup
CA-key purge counts another member as a CA holder only when it signs a fresh
nonce with the mesh CA key; a bare "has key" reply is not enough. A grant must
be relayed by the secure member that issued it. Rotating the mesh CA
invalidates every grant still in flight, since grants are verified against the
current CA cert; re-run `promote` after a rotation.
`orca mesh init` makes the first host secure.

## Leaving the mesh

Three flavors, in increasing destructiveness:

```
orca mesh leave                  # notify peers, drop mesh PKI + mesh tables
orca mesh leave --wipe-secrets   # above + TRUNCATE secrets
orca mesh leave --wipe-all       # above + plugin_data, oauth_tokens,
                                # plugin_credentials, profile_credentials
```

All three preserve:

* The orca binary and its config (`~/.orca/orca.toml`).
* This host's **bootstrap Ed25519 key** (its long-lived identity) and
  the orca database file itself (encryption key included).
* Docs, agents, plugins (the *code*, not their stored data unless
  `--wipe-all`).

Leaving sends `mesh/peer-leaving` to each known peer; peers mark this
host as departed in their `mesh` peer rows row and refuse future mTLS until
re-paired. This is the clean exit. Network-partitioned peers will pick
it up the next time they observe the departed host failing to authenticate.

A host that has left can re-join later via the same automatic pairing
flow — the bootstrap identity is preserved, so a returning host appears
to peers as the *same* identity (their `mesh` peer rows row will exist as
`departed`, re-pairing clears the marker).

> **On names.** The mesh used to be called a "pod". That concept is gone —
> from the CLI, the crates, the wire frames (`mesh/ping`, `mesh/offer`, …), the
> TLS SNI values (`mesh.orca.local`), and the tables. Two transition
> affordances remain, both with a deletion trigger: the listener still ANSWERS
> to the old SNI, and every mesh cert is issued carrying both DNS names, so a
> system still on a pre-rename build can reach one that has upgraded. A daemon
> whose cert predates the rename reissues it on its first rotation tick, so the
> fleet converges without operator action. Once every system has started on a
> build carrying this change, `LEGACY_SERVER_SAN` / `LEGACY_BOOTSTRAP_SAN` and
> the dual-SAN issuance can go.
>
> **Rolling this release:** the wire frame names and the signed caller token
> changed together, so a new controller cannot drive a pre-rename system, and
> vice versa. Roll every system in one pass. A system that is powered off
> during the roll (dev-11) stays on the old names until it is brought up and
> rolled.

## Security model

### Identities

| Identity | Algorithm | Lifetime | Purpose |
|---|---|---|---|
| Bootstrap key | Ed25519 | host-lifetime | Pre-mesh identity; backs `mesh-bootstrap.orca.local` TLS cert and signs offer/confirm envelopes |
| Mesh CA | Ed25519, **1y** validity | per-rotation (manual) | Signs all mesh member certs |
| Peer client cert | Ed25519, **12h** default (1–48h) | renewed at half-life by a CA holder | Authenticates outbound mTLS dials |
| Peer server cert | Ed25519, **12h** default (1–48h) | renewed at half-life by a CA holder | Authenticates inbound `mesh.orca.local` SNI |

All certs are Ed25519 — modern, fast, constant-time, side-channel-resistant
by construction. SHA-512 is built into the signature; SHA-256 is used for
fingerprints and pairing-code hashes.

### TLS

* All channels are TLS 1.3 only. AEAD ciphers only. No fallback.
* mTLS on `core.orca.local` (plugin surface) and `mesh.orca.local` (mesh
  surface, mesh-CA-anchored).
* No client cert on `mesh-bootstrap.orca.local` — application-layer
  signed envelopes (Ed25519 signature over canonical JSON, embedded
  pubkey for fp lookup) authenticate the sender instead.
* Every rustls config is built with `tls::client_config` or
  `tls::server_config`, which use the one provider from
  `tls::crypto_provider` (aws-lc-rs) and an explicit protocol-version
  set. Clippy's `disallowed-methods` rejects the bare
  `ClientConfig::builder()` / `ServerConfig::builder()`, the default-provider
  verifier builders and `CryptoProvider::get_default`, so no config can fall
  back to the process default.
* Key exchange prefers the post-quantum hybrid X25519MLKEM768, then X25519,
  P-256 and P-384, so a peer without ML-KEM still connects. The server
  follows the client's group order: a client that lists X25519MLKEM768 first
  but only sent an X25519 key share is sent a HelloRetryRequest and ends up
  on X25519MLKEM768, while a client that lists X25519 first gets X25519.
* Keys are generated and used through aws-lc-rs (`pki::KeyPair`).
  Serialized private keys are returned as `Zeroizing` buffers, PEM-encoded
  into one exactly-sized allocation; parsed `PrivateKeyDer`s are zeroized on
  drop.
* `mesh/push-ca-key` and `mesh/push-ca-state` carry CA private keys. Both
  sides keep them in `Zeroizing` buffers: the sender serializes the request
  into one exactly-sized zeroized buffer, and the receiver parses those two
  methods straight from the zeroized frame bytes instead of through a JSON
  value tree.
* A peer CSR is signed only if:
  * its signature verifies over the certificationRequestInfo bytes exactly
    as received;
  * the signature algorithm is Ed25519, ECDSA P-256/SHA-256 or ECDSA
    P-384/SHA-384, and the subject public key is of that same type and
    curve;
  * its only attribute is the extension request.

  Besides the key, the only thing taken from the request is whether a server
  cert carries the host's identity name. The issued cert is always a leaf:
  no `CA:TRUE`, no keyCertSign.
* Every cert gets a random 20-byte serial with the top bit cleared, so
  re-issuing for the same key never repeats a serial.
* Signing refuses a CA key that does not match the CA certificate.

### Trust anchors at pairing time

The joiner has no CA when it accepts its first offer. Trust is anchored
on:

1. **mDNS-advertised bootstrap pubkey fingerprint.** The inviter
   publishes its bootstrap-key fingerprint as a TXT record. The joiner
   pins the inviter's bootstrap-TLS cert to that fp when dialing back
   for `mesh/join-confirm`.
2. **Signed offer envelopes.** The offer payload itself is Ed25519-signed
   by the inviter's bootstrap key. The joiner verifies the signature
   matches the same fp before recording the offer.
3. **The pairing code.** The 6-char code is the human-verification
   anchor: same code visible on both screens means the user has the
   right two hosts. The code is single-use (one accept consumes the
   pending offer) and short-lived (10 minute default TTL).

Compromise of any single one of these is not enough on its own:
* Spoofed mDNS without the bootstrap private key → cert pin fails.
* Forged offer without the bootstrap private key → signature check fails.
* Correct cert + signature but wrong code → server refuses to sign CSRs.

### Caller identity on `mesh/exec`

The recipient resolves a forwarded call's caller from the signed caller token
and its own replicated `users` table, and acts with the lower of the user's
role and the token's role. The token carries no `can_mutate` grant, so the
listener always builds that caller with `can_mutate: false`. A member who
holds `can_mutate` locally loses it over the mesh: admin-gated data-mutation
tools that the grant would allow locally are refused when forwarded to a peer.
Only an admin can run them across the mesh.

## PKI

### Leaf lifetime and renewal

Node certificates are short-lived: 12 hours by default. `systems.patch
leaf_lifetime_hours` sets the mesh-wide lifetime, bounded to 1–48 hours. It is a
CA-signed `mesh_policy` row, so it runs on a secure member and replicates.

Every node checks its leaves each minute and renews at half its lifetime,
minus a per-certificate jitter of up to 10%. Renewal goes over mTLS with the
still-valid leaf to another member (`mesh/refresh-cert`). A node never signs
its own renewal, and the signer refuses a request from itself. The one
exception is a CA holder that is the only secure member: it renews itself,
audits it, and raises the persistent `mesh.single_ca_holder` finding until a
second member is promoted. From then on a peer holder signs.

### Re-enrolment after an outage

A node whose leaf has expired (offline longer than the lifetime) rejoins on its
own, on startup or at the renewal that finds the leaf expired, with backoff.
It proves its long-lived identity key, the bootstrap key the roster pins as
`pubkey_fp`, not the expired leaf. Over the join listener it calls
`mesh/re-enroll` twice: first for a single-use nonce from a CA holder, then
with CSRs in an envelope signed by the identity key and bound to that nonce,
the holder and the method. The holder issues a fresh leaf only when:

- the key matches the fingerprint pinned for that system;
- the system is active and not forgotten, no revocation of it is newer than
  its current join, and its pinned key is not a revoked identity key, so a
  system kicked and then rejoined with a token re-enrols again;
- it was last seen within the max-offline window (`systems.patch
  max_offline_days`, default 90, 1–365, a CA-signed mesh policy).

Each re-enrolment is audited; six for one key within an hour raise the
`mesh.re_enroll_spike:<id>` finding. A refusal names its reason in the
`mesh.cert_renewal` finding. Past the window, or once its current membership is revoked or forgotten,
the node needs a human: rejoin through a CA holder with a fresh join token
(`systems.join_token` on the holder, then `systems.rejoin`).

`systems.rotate_identity` (super-admin, `step_up`, `second_factor`, audited)
replaces the identity key. The system asks every member to re-pin the new
key through `systems.repin`, which only the system itself may call, and drops
the old key only after a CA holder has re-pinned it. Kicking or forgetting a
system also revokes its identity key.

A failed renewal retries with exponential backoff (1 minute up to 30). In the
last quarter of the lifetime it raises the `mesh.cert_renewal` finding with
that remedy.

`systems.get` reports the answering system's `cert`: `serial`, `notAfter` and
`nextRenewalAt`.

The TLS resolver reloads a renewed cert when its file changes, so renewals
drop no connections. Every issued cert is backdated 5 minutes for clock skew.

**Upgrade.** Verifiers keep accepting the 30-day certificates an older release
issued. A node holding one renews onto a short-lived leaf at its first tick.

### Revocation

Deleting a system (kick or leave) or forgetting it revokes it at once. A CA
holder signs a `mesh_revocations` row that revokes every leaf issued to that
system up to now; a row can also name a single serial. A member without the
CA key forwards the revocation to a CA holder with `systems.revoke`. Rows are
immutable, replicate through `#[replicate(signed)]`, and count only when
signed by the mesh CA on behalf of a registered secure member. The table
moves to the `consistent` tier once the raft-backed store lands.

Revocations apply as soon as replication merges them, through the table's
`on_apply` hook; the minute tick is a backstop. Each node installs the
verified set in memory (`pki::revocation::is_revoked`, for client-side server
checks) and writes it to `mesh/revoked.json`. The mesh client-cert verifier
rejects a revoked leaf on every handshake and reloads the file when it
changes. A row is pruned once every leaf it covers would have expired: the
serial's `notAfter`, or 30 days for a system revocation while pre-upgrade
certs exist.

### Mesh CA rotation (with overlap)

`systems.rotate_ca` is super-admin only, declared `step_up` and
`second_factor`, and audited with its `reason`. It:

1. Slides the current CA into the **previous** slot
   (`mesh/ca.previous.{cert,key}.pem`).
2. Generates a fresh CA and writes it to the **current** slot.
3. Replicates both slots and the overlap deadline to every secure member via
   a signed `mesh/push-ca-state`.
4. Renews this host's leaves under the new CA through a peer CA holder, or
   itself when it is the only secure member.

During the overlap both CAs are trusted, so leaves from either verify. Leaves
move to the new CA at their next renewal. When the deadline passes, the
daemon drops the previous slot.

The mesh CA also rotates itself 65 days before it expires, with a 30-day
overlap. The secure member with the lowest id runs it.

## Internals

### Surfaces

- **Mesh port** (`mesh.orca.local`, the configured mesh port). mTLS is
  mandatory: a peer without a mesh-CA-signed client cert fails the
  handshake. A node without a mesh CA has no mesh port.
- **Join listener** (`mesh-bootstrap.orca.local`, mesh port + 1). Always bound
  to the mesh-facing routes, with its own per-source and global rate limit.
  Roster sources may always call `mesh/re-enroll`, so a member offline longer
  than its leaf rejoins on its own. The join exchange (`mesh/ca-attest`,
  `mesh/request-offer`, `mesh/join-confirm`) is served only while a join token
  or an outbound offer is outstanding, authenticated by the one-time token and
  the pinned inviter fingerprint; with no window open, a non-roster source is
  dropped before TLS. A joiner tries the join port first and falls back to the
  mesh port only when the join port refuses the connection (an older inviter).
- **Federation invite listener** (mesh port + 2). Open only while a
  `meshes/{id}/invite` window is outstanding, pinned to the invite's expected
  remote CA fingerprint; it takes only the first handshake and closes on redeem
  or expiry. Linked meshes then use the mesh port.
- `mesh/exec` dispatches in-process through the shared `ToolCtx` the daemon
  installs at startup. There is no loopback HTTP hop and no token
  impersonation; authorization is the caller's role, not the relaying peer's.

### Wire

Every mesh connection carries JSON-RPC `Request`, `Response` and
`Notification` messages through `wire::mesh_frame`. ALPN picks the codec:
`orca-mesh/cbor1` selects binary, and `orca-mesh/json` or no ALPN selects
JSON, so an N peer and an N+1 peer still talk.

A binary frame is a 4-byte big-endian length, a 1-byte tag (`1` request,
`2` response, `3` notification), a 1-byte version (`1`), then a CBOR payload.
The reader refuses a frame before allocating if its length is above the
global 16 MiB cap or its tag's cap: request 8 MiB, response 16 MiB,
notification 1 MiB. Decoding is strict. Unknown tags, unknown versions,
trailing bytes and nesting deeper than 64 levels are refused.

A JSON frame is a length-prefixed JSON body under the same caps and depth
limit. It lives in `wire::mesh_frame::json` and is deleted in N+2.

### Binding and admission

- The mesh port binds only to the routes marked mesh-facing by route id
  (`systems.patch` `mesh_routes`, ids such as `lan_v4:10.0.20.5` from
  `transport.dialable_routes`), and rebinds when routes change. Unmarked, it
  binds every dialable LAN and tailnet route and raises the
  `mesh-transport/mesh-routes-unnarrowed` finding suggesting the mesh VLAN or
  tailnet. With no mesh-facing route it binds nothing, never `0.0.0.0`, and
  raises `mesh-transport/no-mesh-route` with its remediation.
- Every accepted TCP connection is checked against `admission::admitted_peers()`
  (roster addresses plus linked meshes' routes) and dropped before TLS when the
  source is not in it. At most four handshakes per source run at once, each
  bounded to 10 s.
- Sources from a linked mesh get a federation acceptor that trusts only the
  CA fingerprints `federation::admitted_peers()` admits; they may send only
  `mesh/federation` frames.
- The reconcile loop keeps a firewall in step with the roster: an allow and a
  deny rule through every registered `rules` provider (the router), and the
  `inet orca_mesh` nftables table through the root helper
  `orca admin mesh-firewall-apply`, which takes a `MeshFirewallIntent`. The
  router rules rely on providers applying the allow before the deny; the
  OPNsense order is verified during its plugin cutover.
- `systems.get` on the answering system carries `transport`: listener state,
  bound routes, whether the join listener is open, the admitted-peer count,
  firewall sync state, the mDNS setting and the mesh route kinds.

**Compatibility (removed in N+2).** While
`pki::mesh_compat::ACCEPT_CERTLESS_ROSTER_PEERS` is set, a roster member may
still connect without a client cert and reach the bootstrap methods on the
mesh port; each such connection logs a deprecation warning.

### Dial targets

Dial-target selection is a pure function over the local addressing channels and
the peer's known addresses. Callers try the returned list in order:

1. `lan_v4` when both sides share a /24
2. `tailscale_v4` when both sides have Tailscale
3. `fqdn`
4. `lan_v6` when this host has any v6
5. `tailscale_v6` when both sides have Tailscale v6
6. the legacy single `peer_addr`

### mDNS

mDNS is off by default; turn it on per system with `systems.patch` `mdns`
(applies on restart). Service type `_orca._tcp.local.`, instance and host
name `orca-<first 8 of pubkey_fp>`. The TXT carries only:

| Key | Value |
| --- | --- |
| `pubkey_fp` | first 16 bytes of the bootstrap key's SHA-256, hex |
| `mesh_id` | the mesh's UUIDv7 (members only) |

Readers accept both `unjoined` and the older `unclaimed`. Discovery rows only
resolve candidates for an operator; discovery never admits a peer.

### Mesh identity

A mesh is identified by `mesh_id` and `mesh_fp` together, never by name. Two
adverts with the same `mesh_id` but different `mesh_fp` are different meshes.

* `orca mesh init` mints a UUIDv7 `mesh_id`; a joiner stores the id its
  inviter sends.
* A CA-key holder with no valid id derives one from the mesh CA (UUIDv7 from
  the CA's issue time, random bits from the CA fingerprint) and stores it.
  Inviters never send a placeholder.
* Every `systems/{id}/roster` answer carries the answering member's `mesh` identity.
  Roster sync runs every minute over mTLS; a member whose stored id is missing
  or not a UUID adopts the id from a peer whose `mesh_fp` equals its own. It
  adopts `mesh_name` the same way when it has none. After adoption the mDNS
  advert is republished.

### Reachable endpoints

`endpoints` is an ordered list. Clients try each entry in order and use the
first that answers.

1. The mesh's public FQDN from `config/_fleet/mesh.toml` (`kind=fqdn`,
   `https://<public_fqdn>`, served by the reverse proxy).
2. `web.public_url`, when set (`kind=fqdn`).
3. The host's `fqdn` route on the HTTPS port (`kind=fqdn`).
4. The Tailscale MagicDNS name (`<host>.<tailnet>.ts.net`, `kind=tailscale`).
5. IP addresses: LAN IPv4, then the tailnet `100.x` address (`kind=ip`).

Each entry has `kind`, `url`, `secure` and, for direct HTTPS on orca's own
certificate, `tls_fp`. `secure=true` means https with a publicly valid
certificate; orca's own certificate is `secure=false` and must be pinned with
`tls_fp`. `fqdn_configured=false` says no name is configured, so the list holds
only the tailnet name and IPs. The list is built from the `host_addressing`
routes that the host refresh task detects (the MagicDNS name comes from
`tailscale status --self --json` in that background task), cached in memory,
and rebuilt every minute; a change republishes the mDNS advert.

### Mesh document

`config/_fleet/mesh.toml` in the config repo holds the facts every member
shares. The server reads it; the mesh crate gets its text through
`set_mesh_document_source`. It is read from the applied commit, which must carry `admin`
authority, and validated with every other fleet document.

```toml
name = "home"
public_fqdn = "orca.example.net"
```

`name` becomes `mesh_name` (it wins over the local `mesh.name` setting).
`public_fqdn` is recorded as this host's `public_fqdn` route (source
`fleet_config`), so `systems.list` shows it, and it leads
the endpoint list. Unknown keys are refused.

### `GET /api/discovery`

Unauthenticated, read-only, rate-limited per client (120 requests per 15
minutes, keyed like sign-in throttling: trusted proxies are unwrapped and IPv6
is bucketed by /64). It answers from memory.

Who gets what:

* Loopback, LAN (RFC 1918, link-local, IPv6 ULA), tailnet (`100.64.0.0/10` and
  Tailscale's IPv6 range) and authenticated callers get the signed statement.
* Every other caller, and any request whose `Host` is a public name (the
  public FQDN or `web.public_url`), gets only `mesh` (id, fingerprint, name),
  `api_version` and the `endpoint` matching the `Host` it arrived on.

The signed statement is:

* `payload`: the exact JSON bytes that were signed, holding the facts and
  `issued_at`;
* `statement`: an advisory copy of the payload. Trust only `payload`;
* `proof`: `{"kind": "member", ...}` for a member, with `member_cert_pem` (the
  mesh server leaf), `mesh_ca_cert_pem` and `signature_b64`, an Ed25519
  signature over `payload` by the leaf key; or `{"kind": "bootstrap", ...}` for
  an unjoined instance, with `pubkey_b64` and `signature_b64` from its
  bootstrap key.

To check a member: the CA cert hashes to `mesh_fp`, the leaf chains to it with
the SAN `<peer_id>.mesh-server.orca.local`, and the signature verifies over
`payload`. To check an unjoined instance: the key's fingerprint is
`pubkey_fp` and the signature verifies. In both cases reject a statement more
than 10 minutes old or more than 1 minute in the future, and a member
statement carrying a bootstrap proof (or the reverse).

### Finding the local instance (sandboxed clients)

A sandboxed client (an App Store app, a browser extension) cannot read
`~/.orca`. It finds the orca instance on the same machine this way:

1. Browse Bonjour for `_orca._tcp`. The local instance advertises whenever its
   daemon runs (dev overlay instances do not). Resolve the service on this
   host to learn its port.
2. `GET https://127.0.0.1:<port>/api/discovery` (or `::1`). Loopback callers
   always get the signed statement. Its facts carry `peer_id` (this system's
   id), `port` (the https port), `hostname`, `signin` (`/signin`),
   `api_version`, `tls_fp` (pin the server certificate to it) and
   `endpoints`.
3. Sign in with the browser hand-off in [`auth.md`](auth.md#browser-hand-off-code--pkce).

`port` is optional: facts from an instance older than this field omit it, and
the port then comes from the Bonjour record or an `endpoints` URL.

The mDNS TXT is LAN-only and never carries tailnet names or `100.x`
addresses; `api` there is the first non-tailnet endpoint.

### Neighbours

`orca workloads list --member false` (REST `/v1/workloads`, MCP the
same tool) lists the orca instances this host sees over mDNS that are not in
its mesh:

* `unjoined` instances, with `canOfferInvite` when this host can invite and
  the instance is verified;
* `foreign_member`s of other meshes, shown only. They are never offered,
  invited or joined.

The tool needs the `admin` role. A neighbour starts `verified=false`. After
each sighting of an unverified neighbour, this host fetches its
`/api/discovery` (at most 4 times per 15 minutes per key) and marks it verified
when the signed statement matches the advert (same `pubkey_fp`, `mesh_id` and
`mesh_fp`). Any change to the advert clears the mark.

Each foreign mesh is a record in `foreign_meshes` with its own UUIDv7 `id`,
keyed by `(mesh_id, mesh_fp)`, so a later mesh-link trust edge can attach to
it. A record is `verified` once a member's signed statement chained to it;
an unverified sighting cannot rename a verified record. The table keeps the
256 most recently seen meshes, and one address may write at most 20 sightings
per 15 minutes. No discovery path changes this host's membership.

### Peer state

Observed telemetry is never synced across the mesh. Each member answers live
queries about itself; consumers fetch on demand and cache in memory with a
short per-datum TTL. Nothing is persisted, and the cache is trimmed as peers
retire. A host writes only its own `host_status` rows.

Roster sync pulls `systems/{id}/roster` membership from every known peer each tick and
merges joined entries into `mesh_peers`. It needs no CA signing: every paired
host already holds the CA cert, so any two members can mTLS-dial once they know
each other's addresses. It never re-pairs, signs certs, or replicates secrets.

### Power

A member announces `asleep` before it suspends and `awake` on resume; dials to
a sleeping member are refused locally. Work holds a keep-awake guard, and while
any guard lives one logind block inhibitor names them all. Work bound to a
sleeping member that opted in (`wakeFor`) wakes it and holds a lease until the
work ends; concurrent work for one member shares one wake.

## Troubleshooting

**`systems create --token` cannot reach the inviter.**
The inviter's join exchange is open only while a token is outstanding, on its
mesh-facing routes at the mesh port + 1. Check the inviter's `transport` on
`systems.get` for `join_open` and `bound_routes`, and issue a fresh token if the
old one expired (default TTL 10 minutes).

**pairing succeeds but `system health --id <id>` fails.**
Almost always a clock skew issue — the certs have `not_before` set to
the inviter's wall time. NTP should keep this aligned. Confirm with
`date -u` on both hosts.

**Wrong port?**
mDNS TXT carries the actual port the peer is listening on; commands
that take `<addr>` accept `host:port` so you can override the default.

**Different subnets?**
Issue a join token on the inviter and dial it from the joiner with
`systems create --addr <addr> --token <token>`.
