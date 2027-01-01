# `orca pki`

Manage pki

## `orca pki create`

Initialize orca PKI (CA + server cert) or issue a plugin cert. `kind=ca` is safe to re-run; `kind=cert` requires `plugin_id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--kind` | `ca \| cert` | no | `ca` | `ca` (default) initializes the orca CA + server cert; `cert` issues a plugin cert. |
| `--plugin-id` | `PLUGIN_ID` | no |  | (cert) Plugin id to issue for. |
| `--capability` | `CAPABILITY` | no | `general` | (cert) `general` (default) or `sensitive`. |

## `orca pki list`

List all issued plugin certs.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## Example

```sh
orca pki create
```
