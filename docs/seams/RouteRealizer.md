# RouteRealizer

Registers and withdraws a route's names with the service that serves its kind.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `RouteRealizer` | `route` | 1 | `routes` |

## Ops

### `realize`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `route` | `Route` | yes | One reachable path to an addressable thing. The URL is reconstructed at resolve time as `scheme://value[:port]` — the pieces are stored separately so there is no scalar URL to drift, and so a per-plugin scheme (a websocket `ws://`, a unix socket) is data, not hardcoded logic. |
| `target` | `RealizeTarget` | yes | What a route is realized *toward* — the concrete destination a realizer points the name/address at. Kept small and generic; each realizer reads only the fields its facet needs (a DNS realizer uses `host`; a reverse proxy uses `host`+`port`+`scheme`). |

#### Output

None.

Errors: `RouteError`

### `withdraw`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean` | no | When `false`, resolvers skip this entry without probing. |
| `kind` | `string` | yes | Network-path label driving priority + operator intent: `lan_v4` \| `lan_v6` \| `tailscale_v4` \| `tailscale_v6` \| `fqdn` \| `unix`. |
| `kindLabel` | `string or null` | no | Human display label for the path, when the mesh has one. |
| `lastSeenAt` | `integer or null` | no | Epoch-millis this route was last observed reachable, when tracked. |
| `path` | `string or null` | no | Export / share path on the server, for a route that addresses a mount source rather than an HTTP endpoint. An NFS `host:/export` source folds to `value = host`, `path = "/export"`; an SMB `//server/share` to `value = server`, `path = "/share"`. `None` for endpoint/mesh routes, which have no export path. |
| `port` | `integer or null` | no | Port, when applicable. `None` for schemeless mesh entries that carry the port elsewhere, or for unix sockets. |
| `register` | `boolean` | no | Desired-state intent: when `true`, orca should *realize* this route in the world via the route-realization capability — fanning it out to every registered realizer that handles its kind (an `fqdn` to Caddy + AdGuard + Tailscale DNS; an ip/address to an OPNsense static route). A descriptive route (a learned peer/topology address) leaves this `false` and is never registered; only a route a consumer explicitly asks to register sets it. |
| `scheme` | `string or null` | no | Transport scheme: `http` \| `https` \| `ws` \| `wss` \| `unix` \| … . `None` for mesh peers (dialed by `value:port`, no URL scheme). |
| `source` | `string or null` | no | How this route was learned (`mdns`, `proxmox`, `autodetect`, …). |
| `value` | `string` | yes | The BARE host / IP (or filesystem path when `kind`/`scheme` = `unix`). Never a full URL — no scheme, no port. |

#### Output

None.

Errors: `RouteError`
