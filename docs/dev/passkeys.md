# Passkeys (parked)

Passkeys were built on `webauthn-rs 0.6` and removed before release: that
crate pulls in 25 duplicate crate versions, and orca allows none. Add them
back once a WebAuthn crate with no duplicates is vetted.

## Design

* Discoverable credentials with user verification required. A verified
  assertion counts as both a second factor and a step-up.
* Relying party: settings `webauthnRpId` (`auth.webauthn_rp_id`) and
  `webauthnOrigin` (`auth.webauthn_origin`), super-admin only. Unset, the
  origin is `https://<Host header>` (`http` on loopback) and the id is its
  host. The dispatcher put the `Host` header on `CallerTransport.host`.
* Ceremonies are held in memory keyed by a random id, 5-minute TTL, at most
  1024 open per kind (registration, assertion, discoverable), and taken once.
  An assertion or registration is bound to the user who began it.
* Storage: the credential is serialized `webauthn_rs::Passkey` JSON, keyed by
  the base64url credential id. Each use runs `update_credential` and sets
  `last_used_at`.
* The first factor enrolled (passkey or TOTP) returns the recovery codes
  once; removing the last factor clears them.

```sql
CREATE TABLE user_passkeys (
    id           TEXT PRIMARY KEY,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    credential   TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    last_used_at TEXT
);
CREATE INDEX user_passkeys_user ON user_passkeys (user_id);
```

## API

| Call | Body | Returns |
| --- | --- | --- |
| `POST /v1/users/{id}/passkeys` | `action: register`, `phase: begin`, `name?` (≤64) | `challenge: {ceremony, options}` |
| same | `action: register`, `phase: finish`, `ceremony`, `credential` | `passkey`, and `recoveryCodes` on the first factor |
| same | `action: delete`, `passkeyId` | `deleted` |
| `GET /v1/users/{id}/passkeys` | | page of `{id, name, createdAt, lastUsedAt?}` |
| `POST /v1/sessions` | `kind: passkey`, `phase: begin` | session with `challenge`, user fields empty |
| same | `kind: passkey`, `phase: finish`, `ceremony`, `credential` | session; sets `orca_session` |
| `POST /v1/sessions/current/second_factor` | `method: passkey`, `phase: begin` / `finish` + `ceremony`, `credential` | `challenge`, then the fresh factor |

`users/{id}/passkeys` is declared `step_up(...)`. `options` is passed to
`navigator.credentials.create/get`; `credential` is the browser's reply.

## Key code

```rust
fn build(rp: &RelyingParty) -> anyhow::Result<Webauthn> {
    WebauthnBuilder::new(&rp.id, &rp.origin)
        .and_then(|b| b.rp_name("orca").build())
        .map_err(|e| OrcaError::invalid(format!("the WebAuthn relying party is invalid: {e}")).into())
}

let (mut ccr, state) = webauthn
    .start_passkey_registration(user_handle(user_id)?, username, username, Some(exclude))?;
if let Some(selection) = ccr.public_key.authenticator_selection.as_mut() {
    selection.resident_key = Some(ResidentKeyRequirement::Required);
    selection.require_resident_key = true;
}

let (handle, credential_id) = webauthn.identify_discoverable_authentication(&reply)?;
let row = Passkeys::get(&base64url(credential_id))?
    .filter(|row| Uuid::parse_str(&row.user_id).is_ok_and(|h| h == handle))
    .ok_or_else(|| OrcaError::unauthorized("that passkey is not registered"))?;
let result = webauthn.finish_discoverable_authentication_v2(&reply, state, &row.passkey()?)?;
if !result.user_verified() { /* refuse */ }
```

The user handle is the user id parsed as a UUID. Tests drove the full
register/assert flow with `webauthn-authenticator-rs`'s `SoftPasskey`.
