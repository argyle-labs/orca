# `orca settings`

Manage settings

## `orca settings get`

Read settings.

## `orca settings patch`

Set fields of settings; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--timezone` | `TIMEZONE` | no |  | IANA timezone, e.g. `America/Chicago`. |
| `--channel` | `stable \| beta` | no |  |  |
| `--release-source` | `SOURCE...` | no |  | The full ordered list of release sources, each `gitea[=URL]` or `github[=URL]`; replaces the current list. |
| `--auto-update` | `true \| false` | no |  |  |
| `--config-repo` | `CONFIG_REPO` | no |  | The config repo to reconcile to. Setting it needs `super-admin` and a caller on this system. |
| `--allowed-refs` | `ALLOWED_REFS` | no |  | Allowed ref prefixes per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system. |

## Example

```sh
orca settings get
```
