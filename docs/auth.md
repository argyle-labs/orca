# Authentication

How callers prove who they are to an orca daemon. Authorization (roles) is
enforced only in core: `require_auth` in
`projects/server/src/serve/middleware.rs` and each resource's declared roles.

## Credentials

| Credential | Sent as | Row |
| --- | --- | --- |
| Browser session | `orca_session` cookie | `sessions` |
| Client session | `Authorization: Bearer <session_token>` | `sessions`, with `client` set |
| API token | `Authorization: Bearer <token>` | `api_tokens` |

A Bearer value is tried as an API token first, then as a session. Only a
client session (one with `client` set) is valid as Bearer; a browser cookie's
session id is refused there. Sessions slide: each use extends them by 30 days,
or by 12 hours for a session flagged `insecure`. A `host` session starts at
24 hours.

Client sessions count as in-person, like browser sessions: both come from a
person signing in with their password.

Each client gets its own session row. Signing out (`DELETE
/v1/sessions/current`, with the cookie or the Bearer session) revokes only
that row and clears the cookie. The CLI's session lives in
`$ORCA_HOME/session`. Only a `host` sign-in writes it, and it revokes the
`host` session it replaces. A `web` sign-in, from loopback too, touches neither,
so browsers and the CLI on one machine stay signed in side by side. Signing up
the first user does not sign in the CLI.

Every request and reply shape is in the generated reference, [`api/`](api/).

## Signing in

Every sign-in is `POST /v1/sessions`, chosen by `kind`:

| `kind` | Takes | Returns |
| --- | --- | --- |
| `web` | `username`, `password` | the session; sets the `orca_session` cookie |
| `client` | `username`, `password`, `client` | the session with its Bearer `token`; no cookie |
| `native` | `username`, `password` and the PKCE request | the `redirect` with a one-time code |
| `code` | `code`, `codeVerifier`, `redirectUri` | the session with its Bearer `token` |
| `host` | `username`, `password` | the session; writes `$ORCA_HOME/session`. Loopback only, unless `auth.local_login_enabled=false` |
| `passkey` | `phase: begin`, then `phase: finish`, `ceremony`, `credential` | `begin`: the `challenge`, user fields empty; `finish`: the session, and sets the cookie |

`GET /v1/sessions/current` reads the caller's session. `PATCH
/v1/sessions/current` sets the active `profile`.

* The cookie is `HttpOnly; SameSite=Lax; Path=/`. It lives 30 days, or 12
  hours for a session flagged `insecure`.
* `client` is 1-64 characters of `[A-Za-z0-9._-]` and is informational. A
  name that came through the code + PKCE hand-off is `clientVerified`.
* Failed attempts are throttled per address, per username and per pair (8 in
  15 minutes). A throttled attempt gets `429` with `Retry-After` and the
  `rate_limited` error code.
* https and loopback are always accepted. Over plain http from any other
  address, sign-in is refused (`403`) unless the request carries
  `"insecureOk": true` or an admin has set `auth.insecure_login_enabled=true`.
  A session minted over plain http is flagged `insecure`.
* The client address is the peer, or the `X-Forwarded-For` hop a proxy in
  `settings.trustedProxies` reports.

## Signing up

`POST /v1/users` with no signed-in caller signs up and sets the session
cookie:

* While no user exists, it is refused; the first user signs up through
  `users.bootstrap`.
* With `invite`, it redeems the invite; the reply carries `provisioning`.
  Unusable invites all get the same `403`, and failures are throttled per
  address.
* Otherwise it needs `auth.public_signup_enabled`, and makes a `member`.

`GET /v1/signup` (with `?invite=` to check one) says whether sign-up is open.

### First user

`users.bootstrap` (role `any`) takes `token`, `username`, `password` and an
optional `email`, makes the first user a `super-admin`, and sets the session
cookie. It needs the bootstrap token, from loopback too.

While no user exists, each daemon start issues a new one-time bootstrap token,
prints it once on stderr (the service journal), and stores only its hash.
Checking the token and spending it happen in one local transaction, so exactly
one caller goes on to create the first user through the
[consistent store](raft-store.md). If that write fails, the token is given
back. A used token is refused. Restart the daemon to replace a lost token.

On a system in no mesh, a valid token first founds a one-system mesh and starts
the consistent store in the running daemon; nothing has to be restarted. A wrong
or used token founds nothing. A system already in a mesh founds nothing. The
daemon has to be running: it is what runs the store.

A new user whose session cannot be started is still signed up: the reply has no
session cookie and they sign in next.

`GET /v1/signup` reports `bootstrap` while no user exists.

## Step-up and second factor

`POST /v1/sessions/current/step_up` re-proves the password.
`POST /v1/sessions/current/second_factor` proves a second factor, by
`method`:

| `method` | Takes |
| --- | --- |
| `totp` | `code` from an authenticator app |
| `recovery_code` | one recovery `code`; it is spent |
| `passkey` | a [passkey](#passkeys) ceremony: `phase: begin`, then `phase: finish` with `ceremony` and `credential`; it also counts as a step-up |

Each proof stays fresh on that session for 5 minutes. A sub-resource
declared `step_up(...)` or `second_factor(...)` refuses with `403` without
it; `users/{id}/credentials` needs both. After 8 failed proofs in 15 minutes
a user's second factor refuses with `429` before any code is checked.

A user manages their own factors after a step-up:

* `POST /v1/users/{id}/second_factor`: `enroll` returns the `otpauth://` URI
  once (SHA-1, 6 digits, 30 seconds, which every authenticator app reads),
  `confirm` finishes it with a code, and `delete` removes it with a code. A
  code is accepted one step either side of now, and never twice.
* The first factor enrolled returns 10 recovery codes, once. They are stored
  as argon2 hashes and each works once. `POST /v1/users/{id}/recovery_codes`
  replaces the whole set at once.

`settings.secondFactorPolicy` (super-admin) says who must hold a second
factor: `optional`, `required_for_admins` (the default) or
`required_for_all`. A covered user with a factor enrolled needs a fresh
second factor for every step-up; a covered user without one sees
`secondFactorEnrollment: "required"` on `GET /v1/sessions/current`.
`POST /v1/sessions/current/password` changes the password.

## Passkeys

Passkeys (WebAuthn) are discoverable credentials with user verification
required. orca runs the WebAuthn L3 §7.1/§7.2 relying-party checks itself:
client data `type`, the one-time challenge (constant time), an allowed
origin and no `crossOrigin`; the rpIdHash, UP and UV flags, BE/BS; a
signature over authData‖SHA-256(clientDataJSON) with an ES256 or EdDSA key;
and a signature counter that must grow unless both counts are 0. Attestation
is `none` or `packed` self-attestation; `x5c` is refused.

| Call | Body |
| --- | --- |
| `GET /v1/users/{id}/passkeys` | the caller's own passkeys |
| `POST /v1/users/{id}/passkeys` | `action: register`, `phase: begin` (`name?`, at most 64) then `phase: finish`, `ceremony`, `credential`; or `action: delete`, `passkeyId` |
| `POST /v1/sessions` | `kind: passkey`: a passwordless sign-in |
| `POST /v1/sessions/current/second_factor` | `method: passkey`, `phase: begin` / `finish` |

* `begin` returns `challenge: {ceremony, options}`; pass `options` as
  `publicKey` to `navigator.credentials.create/get` and send
  `credential.toJSON()` back with `finish`.
* Ceremonies are replicated rows (`webauthn_ceremonies`), so any member can
  finish one. Each lives 5 minutes, is taken once, is bound to the user who
  began it, and at most 1024 are open.
* Passkeys live on the consistent tier in `user_passkeys`, keyed by credential
  id, unique across users. The user handle is the user id. Sessions live on
  the same tier in `sessions`, so a revocation reaches every system in one
  commit. Without a quorum, sign-in and revocation fail closed; existing
  sessions and passkey sign-in still verify from the local copy.
* `users/{id}/passkeys` is only for its own user, after a step-up. A passkey
  second factor also counts as a step-up.
* The relying party is `settings.webauthnRpId` and `settings.webauthnOrigin`
  (comma-separated), set together by a `super-admin`; every patch validates
  the merged pair and refuses a public-suffix id. Unset, passkeys work only
  when the client (after `trustedProxies`) is loopback and `Host` is a
  loopback literal; the id is that host.
* An assertion needs the passkey's `rpId` to be the ceremony's. Every failed
  assertion, including an unknown credential id, gets the same refusal.
* `begin` is capped per client, per user for register and second factor,
  and by a smaller per-client quota for sign-in. Passkey failures are counted
  per client (and per user for a second factor), and the throttle is checked
  before verifying.
* A signature counter that does not grow marks the passkey `suspect` and is
  audited; it stays refused, and its owner deletes it and registers a new one.
  A suspect passkey never becomes trusted again.
* Step-up and second-factor freshness is held in memory on the member that
  verified it (at most 4096 sessions, least recently marked evicted), so a
  request on another member needs a fresh proof.

## Browser hand-off (code + PKCE)

For a sign-in in the system browser (`ASWebAuthenticationSession`), the client
opens:

```
GET /signin?client=native&code_challenge=<S256>&code_challenge_method=S256&state=<state>&redirect_uri=keelhaven://signin
```

* Parameters that fail the checks below answer `400` and redirect nowhere.
* A browser already signed in gets a confirmation page, "Sign in to <client>
  as <user>?". This GET never issues a code. Its Allow and Deny buttons post
  the parameters and a CSRF token, bound to the session and to every
  parameter, to `POST /signin`. That POST must carry `Sec-Fetch-Site:
  same-origin` or `none` and a session. Allow answers `303` to
  `redirect_uri?code=<code>&state=<state>`; Deny answers `303` to
  `redirect_uri?error=access_denied&state=<state>`. A missing or wrong token
  is refused with `403`.
* Otherwise the sign-in page signs in with `kind: native` and follows the
  `redirect` it gets back.
* `redirect_uri` must match the allowlist exactly. The default is
  `keelhaven://signin`; set `auth.native_redirect_uris` to change it. It may
  never use the `http`, `https`, `javascript` or `data` schemes.
* `state` is 1-256 URL-unreserved characters; `code_challenge` is the
  43-character base64url S256 digest. Only `S256` is accepted.
* The code is valid for 60 seconds and once; one user holds at most 5 pending
  codes. The client redeems it with `kind: code`. A wrong verifier burns the
  code, and failed exchanges are throttled per address. The session is
  `insecure` if either the sign-in or the exchange crossed plain http.

## Certificates

`GET /v1/certs` lists the CA and the plugin certificates in this host's PKI
directory (admin). `POST /v1/certs` with `kind: ca` initializes the CA, and
with `kind: plugin` and `pluginId` issues a plugin certificate (super-admin).

## Discovery

`GET /api/discovery` is unauthenticated; see [`mesh.md`](mesh.md#get-apidiscovery).
