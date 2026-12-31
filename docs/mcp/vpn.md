# vpn

## `vpn.port_forward`

Request a forwarded port on a session's server via the named provider.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the request without making it: resolves the named provider and does not call it. |
| `port_forward` | `PortForwardReq` | yes | Request a forwarded port on the server a [`Session`] landed on. |
| `provider` | `string` | yes |  |

## `vpn.session`

Open a VPN tunnel session for a client public key via the named provider; returns endpoint, server key and addresses.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the request without making it: resolves the named provider and does not call it. |
| `provider` | `string` | yes |  |
| `session` | `SessionReq` | yes | Request a tunnel session for `client_pubkey`. |
