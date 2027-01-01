# `orca mesh`

Mesh networking — bootstrap, pairing, trust, peer management

## `orca mesh accept`

Accept an inbound offer by pairing code (printed on the inviter's CLI)

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<CODE>` | `CODE` | yes |  |  |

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

## `orca mesh pending`

Show pending mesh-membership offers awaiting `orca mesh accept`

## `orca mesh token`

Issue a single-use, short-lived join token for one joiner

## Example

```sh
orca mesh accept <CODE>
```
