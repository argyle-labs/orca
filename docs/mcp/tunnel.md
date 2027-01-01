# tunnel

## `tunnel.apply`

Apply tunnel settings (local address, peer, DNS) to `tunnel_id` on the named provider.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dns` | `string[]` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: resolves the owning provider and changes nothing. |
| `local_address` | `string` | yes | Local tunnel address in CIDR form. |
| `peer` | `PeerSpec` | yes | The remote peer a tunnel is pointed at. |
| `provider` | `string` | yes | Provider registry name that owns the tunnel. |
| `tunnel_id` | `string` | yes |  |

## `tunnel.list`

List firewall-side tunnels (device, address, peers, handshakes) across every provider; providers that failed are listed in `errors`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Restrict to a single tunnel id. |

## `tunnel.port_alias_set`

Set a firewall port alias to an exact list of ports via the named provider.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: resolves the owning provider and changes nothing. |
| `provider` | `string` | yes | Provider registry name that owns the alias. |
| `set` | `PortAliasSet` | yes | Set a firewall port alias to exactly `ports`. |
