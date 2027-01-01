# `orca mesh`

Mesh networking — bootstrap, pairing, trust, peer management

## `orca mesh accept`

Accept an inbound offer by pairing code (printed on the inviter's CLI)

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<CODE>` | `CODE` | yes |  |  |

## `orca mesh ca-rotate`

Rotate the mesh CA. Both old (`previous`) and new (`current`) CAs are trusted during the overlap window; existing peer certs stay valid until they auto-rotate or the overlap expires.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--overlap-days` | `OVERLAP_DAYS` | no | `14` |  |

## `orca mesh cert-status`

Show days-remaining + rotation status for every cert on this host

## `orca mesh connect`

Manual fallback when mDNS doesn't see the inviter — point at a specific addr `host[:port]`. Alias for `orca mesh join`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<ADDR>` | `ADDR` | yes |  |  |
| `--token` | `TOKEN` | no |  | Join token; `-` reads it from stdin. Falls back to `ORCA_JOIN_TOKEN`. |

## `orca mesh discover`

Show orcas seen on the network (mDNS-discovered)

## `orca mesh init`

Founder bootstrap. Creates the mesh CA + this host's mesh cert. Idempotent.

## `orca mesh join`

Joiner-initiated handshake. Dials the inviter over the bootstrap channel (TOFU first contact, then signed-echo fp check) and lands a pending inbound offer ready for `orca mesh accept`. Requires a join token from `orca mesh token` on the inviter.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<ADDR>` | `ADDR` | yes |  |  |
| `--token` | `TOKEN` | no |  | Join token; `-` reads it from stdin. Falls back to `ORCA_JOIN_TOKEN`. |

## `orca mesh leave`

Leave the mesh. Notifies peers, wipes mesh PKI + mesh tables. Use `--wipe-secrets` to also truncate the secrets table; `--wipe-all` for a near-fresh-install state (also wipes plugin_data, oauth tokens, profile credentials). Bootstrap identity (host pubkey) is preserved.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--wipe-secrets` | `flag` | no | `false` |  |
| `--wipe-all` | `flag` | no | `false` |  |

## `orca mesh list`

List known peers

## `orca mesh offer`

Manually push an offer to a known address (inviter side, when mDNS doesn't see the joiner)

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<ADDR>` | `ADDR` | yes |  |  |

## `orca mesh pair`

One-shot inviter flow: push an offer to `addr`, print the pairing code, and block until the joiner accepts (or the offer expires). Wraps `orca mesh offer` + the wait the operator would otherwise do manually.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<ADDR>` | `ADDR` | yes |  |  |

## `orca mesh pending`

Show pending mesh-membership offers awaiting `orca mesh accept`

## `orca mesh token`

Issue a single-use, short-lived join token for one joiner

## Example

```sh
orca mesh accept <CODE>
```
