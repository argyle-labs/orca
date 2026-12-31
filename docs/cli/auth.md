# `orca auth`

Manage auth

## `orca auth trusted_proxies`

Manage trusted_proxies

### `orca auth trusted_proxies detail`

Proxies whose `X-Forwarded-For` the web sign-in routes believe.

### `orca auth trusted_proxies update`

Replace the proxies whose `X-Forwarded-For` the web sign-in routes believe. Every entry must be an IP address or CIDR range no wider than /8 (IPv4) or /32 (IPv6), and public addresses need `allow_public`, or nothing is changed.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--value` | `VALUE` | yes |  | Comma-separated proxy addresses or CIDR ranges whose `X-Forwarded-For` is believed. Empty trusts no proxy. |
| `--allow-public` | `flag` | no |  | Required when any entry lies outside private, loopback or link-local space. Recorded in the audit log. |

## Example

```sh
orca auth trusted_proxies detail
```
