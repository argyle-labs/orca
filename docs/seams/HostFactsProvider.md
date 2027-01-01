# HostFactsProvider

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `HostFactsProvider` | `host_facts` | 1 | — |

## Ops

### `get_facts`

#### Args

None.

#### Output (`HostFacts`)

| Field | Type | Required | Description |
|---|---|---|---|
| `cluster` | `string or null` | no | Cluster this host belongs to, when the provider can determine it (e.g. the proxmox corosync cluster name, via the PVE API). `None` when the host is standalone or the provider can't tell. |

Errors: `anyhow::Error`
