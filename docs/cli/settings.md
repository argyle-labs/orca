# `orca settings`

Manage settings

## `orca settings get`

Read settings.

## `orca settings patch`

Set fields of settings; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--timezone` | `TIMEZONE` | no |  | IANA timezone, e.g. `America/Chicago`. |
| `--channel` | `stable \| beta` | no |  |  |
| `--release-source` | `SOURCE...` | no |  | The full ordered list of release sources, each `gitea[=URL]` or `github[=URL]`; replaces the current list. |
| `--auto-update` | `true \| false` | no |  |  |
| `--config-repo` | `CONFIG_REPO` | no |  | The config repo to reconcile to. Setting it needs `super-admin` and a caller on this system. |
| `--allowed-refs` | `ALLOWED_REFS` | no |  | Allowed ref prefixes per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system. |
| `--vault-policies` | `VAULT_POLICIES` | no |  | Vault policies per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system. |
| `--trusted-proxies` | `TRUSTED_PROXIES` | no |  | Proxy addresses or CIDR ranges, comma-separated, each no wider than /8 (IPv4) or /32 (IPv6); replaces the list. Needs `admin`. |
| `--allow-public-proxies` | `flag` | no | `false` | Allow a trusted proxy outside private, loopback or link-local space. |
| `--second-factor-policy` | `optional \| required-for-admins \| required-for-all` | no |  | Needs `super-admin`. |
| `--webauthn-rp-id` | `WEBAUTHN_RP_ID` | no |  | The WebAuthn relying party id; empty clears it. Needs `super-admin`. |
| `--webauthn-origin` | `WEBAUTHN_ORIGIN` | no |  | Comma-separated WebAuthn origins, each https (or http on loopback) under the relying party id; empty clears it. Needs `super-admin`. |

## Example

```sh
orca settings get
```
