# Secrets

This page explains how the config repo refers to secrets, how secrets sources are declared, and how secrets are segmented, migrated and rotated.

Status: Proposal.

The config repo never holds a secret value. It holds only references.

## SecretRef

A secret is `{ source = "<source>", path = "<a>/<b>/<c>" }`. You can omit `source` to use the default source, as in `{ path = "..." }`. The path always has three segments, and the source decides what they mean:
- `vault/item/field` for onepassword
- `collection/item/field` for bitwarden
- `namespace/item/field` for local

Source-specific URI forms, such as `op://`, never appear in the config repo. The plugin builds them internally.

## Secret slots

A plugin manifest declares named secret slots, each with `required` and `generate` flags. A workload binds a slot in `[secrets]`, for example `api_key = { source = "<source>", path = "<vault>/<item>/<field>" }`. A generatable slot left unbound is created and synced by orca. A required slot that cannot be generated and is left unbound is a lint error naming the slot.

## Credentials

A `credential` field takes either a single SecretRef or `{ read = ref, admin = ref }`. A single ref serves as both. Every plugin verb is tagged read or admin. Polling and drift checks use only `read`. Switch files are an example ([`core-switch.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/switches/core-switch.toml)).

## Sources

Each `[[secrets.source]]` in [`fleet.toml`](https://github.com/argyle-labs/meerkat/blob/main/fleet.toml) is an independent instance. It declares:
- `name`
- `plugin`: any plugin implementing core's secrets-backend seam
- `url` and `credential`, where the backend needs them
- `vaults`: each with optional `grants`. A vault without `grants` is fleet-wide.
- optional `fallback`
- `default = true`, on exactly one source

Any number of sources can share one plugin. For example, `vaultwarden` (self-hosted) and `bitwarden` (cloud) both use the bitwarden plugin, each with its own name, url, account and vaults. Typical sources:

- **local**: orca's own encrypted, mesh-replicated store. It needs no external service and is always available.
- **onepassword**: through Connect or a service account ([`onepassword.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/plugins/onepassword.toml)).
- **vaultwarden** and **bitwarden**: the bitwarden plugin.

**Fallback.** `fallback = "<source>"` is tried when a source returns no value. A source that refuses the read ends it: the fallback is not tried.

**Instances.** A plugin instance's `secrets` follow these sources. A `local` path `<plugin>/<instance>/<field>` is the named secret `<plugin>.<instance>.<field>`, and its first segment must be the instance's plugin. Where no `fleet.toml` is applied, `source` names a registered secrets backend and an omitted `source` is `local`.

**Bootstrap.** A source's own credential comes from a different source. The local `bootstrap` vault holds exactly what other sources need to start: one token per host that unlocks the external store. The external store therefore never has to unlock itself.

## Vault segmentation

Each vault serves one trust zone, and each system is granted only the vaults its refs use:

| Vault | Holds | Granted to |
|---|---|---|
| `vault-network` | gateway, DNS, switches, APs, proxy, DNS provider, tailscale, wifi, VPN | the orca entry, the gateway's node |
| `vault-infra` | proxmox, PBS, NUT, home automation | the orca entry, Proxmox nodes |
| `vault-storage` | SMB accounts, object-store keys, backup repo passwords | storage hosts and their consumers |
| `vault-media` | media servers, downloaders, media apps | media container hosts |
| `vault-forge` | forge tokens, release signing, codesign | the orca entry, CI runners |
| `vault-example-app-dev`, `vault-example-app-uat` | one app environment each | the container host for that environment |
| `vault-example-app-prod` | app prod | never a fleet system |
| `vault-default` | fleet infrastructure without a narrower zone | fleet-wide |
| local `bootstrap` | the external store's token | that host only |

Each trust zone has its own service account with write access to its own vault, and its token lives in that host's local `bootstrap` vault.

## Migration

Move secrets one at a time:

```sh
migrate <name> to {source="onepassword", path="<vault>/<item>/<field>"}
```

Migration runs these steps:
1. Reads the inline value inside the broker, without ever printing it.
2. Writes the item into the source.
3. Swaps the binding to the ref.
4. Verifies that the plugin still authenticates.
5. Deletes the inline copy.

If verification fails, the binding rolls back. To move an item between vaults, move it in the source and update the ref.

## Rotation

Rotation runs these steps:
1. Generates a new value.
2. Writes it to the source.
3. Updates the service.
4. Verifies the service.
5. Revokes the old value.

For mount credentials, orca also updates the server account and remounts the consumers ([datasets.md](datasets.md#mount-credentials)). After narrowing any grant, rotate every secret that was readable fleet-wide.

## Lint rules

- Every secret is a SecretRef. Its `source` (or the default) is a declared `[[secrets.source]]`.
- The path has exactly 3 segments. The vault belongs to that source. The system using the ref is in the vault's `grants`, and a vault without `grants` is fleet-wide.
- Exactly one source sets `default = true`. Source names are unique.
- A `fallback` names a declared source, and fallback chains have no cycles.
- A source's own credentials come from a different source, and those dependencies have no cycles.
- Every string value in every file is scanned. A plain string that matches a secret pattern is an error.
- An `inline` backend is an error outside `bootstrap`.
- A ref to a vault not granted to the system using it is an error.
- A workstation granted infra, network or storage vaults is an error.
- A prod ref that can be resolved on fleet hardware is an error.
- Where a ref may need creating, its source is writable.
- A required, non-generatable secret slot of a workload's plugin is bound.
- orca's privilege audit reports any vault grant wider than its refs need.
