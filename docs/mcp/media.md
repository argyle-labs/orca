# media

## `media.detail`

The media TYPE as an entity: both halves of the served-by/downloaded-by relation at the registration level — what *can* acquire and what *can* serve it, each server with its reachable URL and, with `--user`, the orca-managed per-user credentials to set up a device. `media detail --media-type audiobooks --user skey` returns skey's username + URL for Audiobookshelf alongside the acquirers that feed it.

REST: `POST /api/v1/media.detail` (`mediaDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `mediaType` | `string` | no | Media type to resolve the relation for. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `user` | `string or null` | no | Resolve reachable URL + orca-managed credentials for this user, so a device can be set up. Omit to just list the servers. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `downloadedBy` | `MediaProvider[]` | yes | Acquirers registered for this type — capability, not fact. Empty is a legitimate answer (nothing registered yet), never an error. |
| `mediaType` | `string` | yes |  |
| `servedBy` | `ServedByEntry[]` | yes | Servers registered for this type. Multi-provider is normal (tv is served by BOTH plex and jellyfin). |

## `media.list`

Every registered media provider (app × media-type × role) and its capabilities. Empty before any media plugin has bootstrapped.

REST: `POST /api/v1/media.list` (`mediaList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `mediaType` | `string or null` | no | Filter to one media type (movies/tv/music/podcasts/audiobooks/ebooks/comics). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `role` | `string or null` | no | Filter to one role (`downloaded_by` / `served_by`). |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no |  |
| `providers` | `MediaProvider[]` | yes |  |
| `total` | `integer or null` | no |  |

## `media.overview`

Which app serves or fetches each kind of media, counted by media type.

REST: `POST /api/v1/media.overview` (`mediaOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `AllowedAction[]` | yes |  |
| `attention` | `Attention[]` | yes |  |
| `blocks` | `Block[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `subtitle` | `array or null` | no |  |
| `tiles` | `Tile[]` | yes |  |
| `title` | `Segment[]` | yes |  |
