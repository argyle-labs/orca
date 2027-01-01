# API cutover gaps: auth, users and sessions

Tools removed from the auth, identities, pki, secrets and namespace crates. Recover any of them with `git show f16fb2ebb:<file>`. Every tool listed here ran through the generic CLI (`orca <domain> <verb>`), MCP and `POST /api/v1/<domain>.<verb>`. None of them needed a second factor.

The account tools share these types, all in `projects/auth/src/accounts/mod.rs` and at the same commit:
- `Account`: `id`, `unitId`, `name`, `kind` (os_user|app_user|api_key|service_token|ssh_key), `provider`, `roles[]`, `secretRef`, `managed`, `enabled`, `state` (pending|active), `tags[]`, `createdAt`, `updatedAt`, `ownerUserId?`
- `AccountHolder`: `accountId`, `consumerUnitId`, `provider`, `setting`, `createdAt`
- `AccountRotateReport`: `accountId`, `status`, `targets[]`, `failure?{step,error}`

Every account mutation writes an `audit` log line, and a failure is logged with its error scrubbed.

## account.list
- **Tool id:** `account.list`, `/api/v1/account.list`
- **Source:** `projects/auth/src/accounts/mod.rs:219`
- **Args:** `unitId: Id?`, `kind: AccountKind?`, `tag: String?`, `limit: u32?` (default 50, clamped to 1..200), `cursor: String?`. All are optional.
- **Output:** `accounts: Account[]`, `nextCursor?`, `total?`
- **Flags:** role admin. Not risky, not sensitive, no dry run, not local-only.
- **What it does:** Lists the account records in the local DB that match the filter, paged. Never returns a credential value.
- **Callers:** `views/src/overviews.rs:802,807` (the account overview, through `fetch_all("account.list")`) and `inventory-tests/tests/integration/account_gate.rs`.
- **Status:** replaced-by `accounts.list` (`GET /v1/accounts`)

## account.detail
- **Tool id:** `account.detail`, `/api/v1/account.detail`
- **Source:** `projects/auth/src/accounts/mod.rs:251`
- **Args:** `id: Id` (required)
- **Output:** `Account`
- **Flags:** role admin, read-only
- **What it does:** Loads one account record from the local DB.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `accounts.get` (`GET /v1/accounts/{id}`)

## account.create
- **Tool id:** `account.create`, `/api/v1/account.create`
- **Source:** `projects/auth/src/accounts/mod.rs:345`
- **Args:**
  - `unitId: Id` (required)
  - `name: String` (required, non-empty)
  - `kind: AccountKind` (required)
  - `provider: String` (required)
  - `secretRef: String` (required)
  - `roles: String[]` (default `[]`)
  - `managed: bool` (default false)
  - `tags: String[]` (default `[]`)
  - `ownerUserId: Id?`: "The orca user this app login belongs to. Owning it is the authority to reveal or rotate it. Only an `app_user` account can have an owner."
- **Output:** `Account`
- **Flags:** role super-admin, sensitive, local-only, core-planned, no data mutation
- **What it does:** Checks that the account provider plugin (`AccountProvider` seam) serves the kind, that the secret exists and that no other account uses it. It then inserts the record. When `managed` is set, it reads the secret value and calls the provider's `create` on the unit, which is external I/O. If that call fails, it removes the pending record.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `accounts.create` (`POST /v1/accounts`)

## account.update
- **Tool id:** `account.update`, `/api/v1/account.update`
- **Source:** `projects/auth/src/accounts/mod.rs:421`
- **Args:**
  - `id: Id` (required)
  - `roles: String[]?`
  - `enabled: bool?`
  - `tags: String[]?`
  - `ownerUserId: Id?`: "Hand this app login to another orca user."
  - `clearOwner: bool` (default false): "Take this app login away from its owner."
- **Output:** `Account`
- **Flags:** role super-admin, local-only, core-planned
- **What it does:** Updates the record. For a managed account, a change to `roles` or `enabled` is first applied on the unit through the provider's `update`. A change of owner is audited.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `accounts.patch` (`PATCH /v1/accounts/{id}`)

## account.delete
- **Tool id:** `account.delete`, `/api/v1/account.delete`
- **Source:** `projects/auth/src/accounts/mod.rs:502`
- **Args:** `id: Id` (required)
- **Output:** `deleted: bool`, `secretRef: String`, `secretExists: bool`
- **Flags:** role super-admin, local-only, core-planned
- **What it does:** Refuses while any holder bindings remain or a rotation is still running. For a managed account it first calls the provider's `delete` on the unit, then deletes the record. The secret is left in place.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `accounts.delete` (`DELETE /v1/accounts/{id}`)

## account.rotate
- **Tool id:** `account.rotate`, `/api/v1/account.rotate`
- **Source:** `projects/auth/src/accounts/mod.rs:526`
- **Args:** `id: Id` (required). There is also a hidden `preview: bool` (default false), which a dry run sets.
- **Output:** `AccountRotateReport`
- **Flags:** role super-admin, sensitive, local-only, risk high, dry-run aware (`neutralize_rotate`), not core-planned
- **What it does:** Runs `rotate::rotate` (the code is kept). It stores a new value and keeps the previous one restorable. It then applies the value through the provider on the owning unit and on every holder, and verifies each one. Any failure rolls all of them back.
- **Callers:** `inventory-tests/.../account_gate.rs` (which also asserts dry-run neutralization)
- **Status:** replaced-by `POST /v1/accounts/{id}/rotate`

## account.recover
- **Tool id:** `account.recover`, `/api/v1/account.recover`
- **Source:** `projects/auth/src/accounts/mod.rs:555`
- **Args:** `id: Id` (required)
- **Output:** `AccountRotateReport`
- **Flags:** role super-admin, sensitive, local-only, risk high, core-planned
- **What it does:** Runs `rotate::recover`. It restores the value held before an interrupted rotation and pushes it to the owner and every holder.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `POST /v1/accounts/{id}/recover`

## account.verify
- **Tool id:** `account.verify`, `/api/v1/account.verify`
- **Source:** `projects/auth/src/accounts/mod.rs:577`
- **Args:** `id: Id` (required)
- **Output:** `AccountVerifyReport` (`inSync`, a drift entry for each unit)
- **Flags:** role admin
- **What it does:** Runs `rotate::verify`. It checks the live credential on the owner and on every holder against the stored value, through the provider.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `POST /v1/accounts/{id}/verify`

## account.rotation.list
- **Tool id:** `account.rotation.list`, `/api/v1/account.rotation.list`
- **Source:** `projects/auth/src/accounts/mod.rs:599`
- **Args:** `accountId: Id` (required)
- **Output:** `rotations: Rotation[]` (newest first)
- **Flags:** role admin
- **What it does:** Reads the account's rotation journal from the local DB.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `GET /v1/accounts/{id}/rotations`

## account.holder.list
- **Tool id:** `account.holder.list`, `/api/v1/account.holder.list`
- **Source:** `projects/auth/src/accounts/mod.rs:615`
- **Args:** `accountId: Id` (required)
- **Output:** `holders: AccountHolder[]`
- **Flags:** role admin
- **What it does:** Lists the holder bindings recorded for the account.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `GET /v1/accounts/{id}/holders`

## account.holder.create
- **Tool id:** `account.holder.create`, `/api/v1/account.holder.create`
- **Source:** `projects/auth/src/accounts/mod.rs:631`
- **Args:** `accountId: Id`, `consumerUnitId: Id`, `provider: String`, `setting: String` (non-empty). All are required.
- **Output:** `AccountHolder`
- **Flags:** role super-admin, local-only, core-planned
- **What it does:** Checks that the provider exists and that the holder is not the owning unit, then records the binding.
- **Callers:** `inventory-tests/.../account_gate.rs`. The error text in `rotate.rs` named it, and that mention has been removed.
- **Status:** replaced-by `POST /v1/accounts/{id}/holders`

## account.holder.delete
- **Tool id:** `account.holder.delete`, `/api/v1/account.holder.delete`
- **Source:** `projects/auth/src/accounts/mod.rs:671`
- **Args:** the same as `account.holder.create`. `provider` is ignored.
- **Output:** `deleted: bool`
- **Flags:** role super-admin, local-only, core-planned
- **What it does:** Deletes the binding record. The unit is not touched.
- **Callers:** `inventory-tests/.../account_gate.rs`
- **Status:** replaced-by `POST /v1/accounts/{id}/unbind`

## account.credential.reveal
- **Tool id:** `account.credential.reveal`, `/api/v1/account.credential.reveal`
- **Source:** `projects/auth/src/accounts/credential.rs:126`
- **Args:** `accountId: Id` (required)
- **Output:** `accountId`, `username`, `value` (secret, exposed)
- **Flags:** role super-admin, owner scope `credential` (the owner must be signed in in person), sensitive, local-only, not core-planned
- **What it does:** Returns the secret value of an app account to the user who owns it, and audits the reveal.
- **Callers:** the ownership test in `auth/src/accounts/tests.rs`, which has been removed
- **Status:** replaced-by `POST /v1/users/{id}/credentials` with `action: reveal`; it needs a fresh step-up and second factor

## account.credential.rotate
- **Tool id:** `account.credential.rotate`, `/api/v1/account.credential.rotate`
- **Source:** `projects/auth/src/accounts/credential.rs:158`
- **Args:** `accountId: Id` (required)
- **Output:** `accountId`, `status`, `failedStep?`, `reason?` (locations are scrubbed for a non-admin), `newValue?` (a `RevealedCredential`)
- **Flags:** role admin, owner scope `credential`, sensitive, local-only, risk medium, core-planned
- **What it does:** Rotates the account the caller owns and returns the new value once.
- **Callers:** `views/src/home.rs:168` (the verb link) and the removed ownership test
- **Status:** replaced-by `POST /v1/users/{id}/credentials` with `action: rotate`

## pki.create
- **Tool id:** `pki.create`, `/api/v1/pki.create`
- **Source:** `projects/auth/src/pki.rs:82`. The whole file was removed, along with the `pki` dependency of auth.
- **Args:**
  - `kind: ca|cert` (default `ca`)
  - `pluginId: String?`: required for `cert`
  - `capability: String?` (default `general`, or `sensitive`)
- **Output:** `caPath`, `serverCertPath`, `created`, `pluginId`, `capability`, `certPath`, `keyPath`
- **Flags:** no role (default), no data mutation
- **What it does:** `ca` runs `pki::init` on `$ORCA_HOME/pki`, creating the CA and the server certificate, and is idempotent. `cert` issues a plugin certificate with `pki::issue`. Both write files.
- **Callers:** `mesh/src/wire_compat.rs:9` (the string `pki.create` in the arg-compat table, plus its tests) and `inventory-tests/tests/integration/id_args.rs:52`
- **Status:** replaced-by `certs.create` (`POST /v1/certs`, `kind` `ca` or `plugin`)

## pki.list
- **Tool id:** `pki.list`, `/api/v1/pki.list`
- **Source:** `projects/auth/src/pki.rs:130`
- **Args:** `limit: u32?`, `cursor: String?`
- **Output:** `certs: {pluginId, certPath}[]`, `nextCursor?`, `total?`
- **Flags:** no role (default), read-only
- **What it does:** Lists the plugin certificates found in the PKI directory.
- **Callers:** none
- **Status:** replaced-by `certs.list` and `certs.get` (`GET /v1/certs`, `GET /v1/certs/{id}`)

## auth.trusted_proxies.detail
- **Tool id:** `auth.trusted_proxies.detail`, `/api/v1/auth.trusted_proxies.detail`
- **Source:** `projects/auth/src/client_addr.rs:263`
- **Args:** none
- **Output:** `value: String`
- **Flags:** role admin
- **What it does:** Reads the `web.trusted_proxies` setting from the DB.
- **Callers:** none in code. It was documented in `docs/cli-reference.md`, and that row has been removed.
- **Status:** replaced-by `settings.trustedProxies` (`GET`/`PATCH /v1/settings`, with `allowPublicProxies`)

## auth.trusted_proxies.update
- **Tool id:** `auth.trusted_proxies.update`, `/api/v1/auth.trusted_proxies.update`
- **Source:** `projects/auth/src/client_addr.rs:280`
- **Args:**
  - `value: String` (required): "Comma-separated proxy addresses or CIDR ranges whose `X-Forwarded-For` is believed. Empty trusts no proxy."
  - `allowPublic: bool` (default false): "Required when any entry lies outside private, loopback or link-local space."
- **Output:** `value: String` (normalized)
- **Flags:** role admin, risk high, core-planned
- **What it does:** Validates the list with `TrustedProxies::parse` (which is kept), allowing no range wider than /8 for IPv4 or /32 for IPv6. It then writes the setting and audits the old and new values.
- **Callers:** none
- **Status:** replaced-by `settings.trustedProxies` (`GET`/`PATCH /v1/settings`, with `allowPublicProxies`)

## namespace.list
- **Tool id:** `namespace.list`, `/api/v1/namespace.list`
- **Source:** `projects/namespace/src/lib.rs:84`. `native.rs` was removed with it.
- **Args:** `limit: u32?`, `cursor: String?`
- **Output:** `namespaces: {id, name, ownerUserId, isActive}[]`, `nextCursor?`, `total?`
- **Flags:** no role (default)
- **What it does:** Lists the namespaces the local user owns or that are shared with them, and marks the active one.
- **Callers:** `docs/planned/plugin-seams.md:1069`, which is a plan row only
- **Status:** replaced-by `profiles.list` (`GET /v1/profiles`)

## namespace.detail
- **Tool id:** `namespace.detail`, `/api/v1/namespace.detail`
- **Source:** `projects/namespace/src/lib.rs:107`
- **Args:** `spec: String?`: "Namespace id or name. Omit to show the active namespace."
- **Output:** `id`, `name`, `ownerUserId`, `description?`, `root`, `access` (owner|collaborator|viewer)
- **Flags:** no role (default)
- **What it does:** Resolves the namespace through `NamespaceManager` and reports the caller's access to it.
- **Callers:** none
- **Status:** replaced-by `profiles.get`

## namespace.create
- **Tool id:** `namespace.create`, `/api/v1/namespace.create`
- **Source:** `projects/namespace/src/lib.rs:121`
- **Args:** `name: String` (required), `description: String?`
- **Output:** the same as `namespace.detail`
- **Flags:** no role (default)
- **What it does:** Creates a namespace owned by the local user, which makes its root directory.
- **Callers:** `docs/planned/plugin-seams.md:1070`, which is a plan row only
- **Status:** replaced-by `profiles.create`

## namespace.delete
- **Tool id:** `namespace.delete`, `/api/v1/namespace.delete`
- **Source:** `projects/namespace/src/lib.rs:135`
- **Args:** `spec: String` (required): "Namespace id or name."
- **Output:** `id`, `name`, `changed`
- **Flags:** no role (default). Only the owner may delete.
- **What it does:** Deletes a namespace the caller owns.
- **Callers:** none
- **Status:** replaced-by `profiles.delete`

## namespace.use
- **Tool id:** `namespace.use`, `/api/v1/namespace.use`
- **Source:** `projects/namespace/src/lib.rs:149`
- **Args:** `spec: String` (required)
- **Output:** `id`, `name`, `changed`
- **Flags:** no role (default)
- **What it does:** Sets the local user's active namespace with `profiles::set_active`.
- **Callers:** none
- **Status:** replaced-by `PATCH /v1/sessions/current` (`profile`)

## Out of this slice's crates
These are kept for the owner of the named crate.

- **`account.credential.overview`:** `views/src/home.rs:376`. Status: gap -> `users` sub-resource `credentials` list. It needs `auth::accounts::credential::owned_for`, which is kept.
- **`account` overview view:** `views/src/overviews.rs:797`. It calls the deleted `account.list` tool. Status: replaced-by `accounts.list` (`GET /v1/accounts`); the view still has to move onto it.
- **`secret` overview view:** `views/src/overviews.rs:849`. Status: gap -> `secrets.list`.
- **`identity.privilege.*`:** `system-lifecycle/src/privilege_tools.rs:426`. Status: gap -> `users` (privilege grants).
- **`/api/auth/web/*`, `/api/auth/native/token` and `/api/auth/bootstrap`:** `server/src/serve/auth_routes.rs`. Status: replaced-by `POST /v1/sessions` (`kind` web, client, native, code or host), `GET`/`PATCH`/`DELETE /v1/sessions/current`, the `step_up`, `second_factor` and `password` actions, `POST /v1/users` with no caller (first user, public sign-up or invite) and `GET /v1/signup`. See [`../../auth.md`](../../../auth.md).
- **`AuthErrorResponse`:** `server/src/serve/{auth_routes,discovery_routes,openapi}.rs`. Status: replaced-by the `Error` component (`contract::api::ApiError`). Every auth and discovery failure answers `{code, message, remediation}`; a 429 keeps its `Retry-After` header and answers `code: rate_limited`.

## Replicated credential tables
A member seals a row with its mesh identity key by signing the table, the primary key, the row's immutable fields, its member id and the seal time. Peers then verify the seal against the mesh CA and the current roster. See `replicate(signed = "true", immutable_fields = ...)` in `orca-macros-impl/src/replicated.rs`. A row with a bad seal, a signer that isn't a current member, or a change to an immutable field is refused and audited.

| Table | Replicated | Result |
| --- | --- | --- |
| `user_passkeys` | yes | Sealed. `user_id`, `user_handle`, `rp_id`, `public_key`, `aaguid` and `created_at` can't change. `suspect` is in the seal, so only the member that registered the passkey can change it, by sealing the row again. `sign_count` merges as max. A row is accepted only when its user exists on this member. Inserts, updates and deletes in the op log must be sealed too. |
| `webauthn_ceremonies` | no | Local to each member. The ceremony id names the member that opened it. A `finish` for `sessions.create` or `users.passkeys.create` is forwarded to that member over mesh exec through a `MemberRoute`. |
| TOTP secrets and state (`settings` keys `secrets.auth.totp.*`, `secrets.auth.totp_pending.*`, `auth.totp_last_step.*`) | no | Local. Not peer-writable. |
| `user_two_factor` | no | Local. Not peer-writable. |
| Recovery codes | n/a | This tree has no recovery-code table. |
| `sessions` | no | Local. Not peer-writable. |
| `api_tokens` | no | Local. Not peer-writable. |
| User roles (`users.role`) and `users.user_handle` | yes, as `users` | Locally owned: a peer can't set a role, rewrite a handle or create a user. Only `email` is peer-writable. |

Deleting a user removes that user's passkeys, `user_two_factor` row and TOTP settings through the `users_cascade_credentials` trigger.

Still open:
- **Strict credential-id uniqueness** needs the raft store. Until then, when two members register the same credential id, the earlier seal wins on every member and the other row is refused.
- **`users` rows stay owned by each member.** A peer can't create one, by design: roles and password hashes are local. So each member has its own `user_handle` for a user, and the passkey row carries the handle it was registered with. Sign-in then checks the handle against the passkey row, not against the local `users` row.
- **A forwarded passkey sign-in** creates its session on the member that opened the ceremony, and sessions are local to each member. A client has to keep talking to that member.
- **Only the registering member can set `suspect`.** Another member that sees a suspect counter can't set it; it can only refuse the sign-in.
