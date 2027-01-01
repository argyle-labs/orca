# storage.export

## `storage.export.delete`

Withdraw the export at `path` on `provider`; the data is left untouched. `dryRun` returns the before/after without writing.

REST: `POST /api/v1/storage.export.delete` (`storageExportDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `path` | `string` | no |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string` | no |  |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `after` | `ExportRow or null` | no |  |
| `before` | `ExportRow or null` | no |  |
| `dryRun` | `boolean` | yes |  |
| `path` | `string` | yes |  |
| `provider` | `string` | yes |  |

## `storage.export.update`

Create or replace the export at `path` on `provider`. Clients must be IP addresses or CIDRs no wider than /24 (v4) or /64 (v6) unless `allowUnsafe`; options come from an allowlist. `dryRun` returns the before/after without writing.

REST: `POST /api/v1/storage.export.update` (`storageExportUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `allowUnsafe` | `boolean` | no | DANGEROUS: permits `no_root_squash`, `insecure`, `no_all_squash`, fsid `0`/`root` and clients wider than /24 (v4) or /64 (v6). |
| `clients` | `string[]` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `fsid` | `string or null` | no |  |
| `options` | `string[]` | no |  |
| `path` | `string` | no |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string` | no |  |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `after` | `ExportRow or null` | no |  |
| `before` | `ExportRow or null` | no |  |
| `dryRun` | `boolean` | yes |  |
| `path` | `string` | yes |  |
| `provider` | `string` | yes |  |
