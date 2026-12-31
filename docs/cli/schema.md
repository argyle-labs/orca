# `orca schema`

Manage schema

## `orca schema create`

Add or update a schema database in orca.db. Use container OR host/port, not both. `tls` defaults to `verify`; `disabled` sends credentials in plaintext.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NAME>` | `NAME` | yes |  |  |
| `<DATABASE>` | `DATABASE` | yes |  |  |
| `<USER>` | `USER` | yes |  |  |
| `<PASSWORD>` | `PASSWORD` | yes |  |  |
| `<CONTAINER>` | `CONTAINER` | no |  |  |
| `<HOST>` | `HOST` | no |  |  |
| `<PORT>` | `PORT` | no |  |  |
| `<DOMAINS_FILE>` | `DOMAINS_FILE` | no |  |  |
| `--tls` | `TLS` | no |  | TLS for the connection: `verify` (default) checks the server against the public root CAs; `ca_pem` trusts only the CA in the given `file`; `disabled` connects in plaintext. CLI: verify \| disabled \| file:<path>. |

## `orca schema delete`

Remove a schema database from orca.db by name.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NAME>` | `NAME` | yes |  |  |

## `orca schema detail`

Multi-tab introspection across every configured database. Result is `{ tabs, showTabs, errors?, domains }` — full schema view including the flattened domain list that the old `schema.view.list` returned separately.

## `orca schema list`

List the registered schema databases.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## Example

```sh
orca schema create <NAME> <DATABASE> <USER> <PASSWORD>
```
