# system.certs

## `system.certs.list`

Mesh cert inventory + trust/secrets status for the host this runs on. Pure filesystem read of the PKI dir, plus the DB-backed `secure` flag layered on top.

REST: `POST /api/v1/system.certs.list` (`systemCertsList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `bootstrap` | `CertInfo or null` | no |  |
| `caPrevious` | `CertInfo or null` | no |  |
| `founder` | `boolean` | yes |  |
| `leafClient` | `CertInfo or null` | no |  |
| `leafServer` | `CertInfo or null` | no |  |
| `member` | `boolean` | yes |  |
| `meshCa` | `CertInfo or null` | no |  |
| `secure` | `boolean` | no | Tier-2 secrets-storage permission. Independent of cert trust — a fully paired host can still refuse to be a secrets sink. Left at its default by [`mesh_cert_status`]; the caller fills it from the DB policy. |
| `version` | `string` | no | Running orca version of the host this status describes. For a peer-dispatched (`--peer`) call this is the *remote* host's version, since the handler executes on that host. |
