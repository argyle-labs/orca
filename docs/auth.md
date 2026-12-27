# Authentication

How callers prove who they are to an orca daemon. Authorization (roles) is
enforced only in core, by `require_auth` and `require_tool_role` in
`projects/server/src/serve/middleware.rs`.

## Credentials

| Credential | Sent as | Row |
| --- | --- | --- |
| Browser session | `orca_session` cookie | `sessions` |
| Client session | `Authorization: Bearer <session_token>` | `sessions`, with `client` set |
| API token | `Authorization: Bearer <token>` | `api_tokens` |

A Bearer value is tried as an API token first, then as a session. Only a
client session (one with `client` set) is valid as Bearer; a browser cookie's
session id is refused there. Sessions slide: each use extends them by 30 days,
or by 12 hours for a session flagged `insecure`.

Client sessions count as in-person, like browser sessions: both come from a
person signing in with their password.

Each client gets its own session row. Signing out (`POST
/api/auth/web/signout`, with the cookie or the Bearer session) revokes only
that row. The CLI's session lives in `$ORCA_HOME/session` and is written only
by a browser sign-in from loopback; client sign-ins never write or revoke it.

## Native client login

A native app signs in with username and password through the existing login
endpoint and receives a session bound to the app.

```
POST /api/auth/web/signin
{"username": "...", "password": "...", "client": "Keelhaven"}

200 {"session_token": "...", "token_type": "Bearer", "expires_at": "...",
     "client": "Keelhaven", "client_verified": false,
     "client_label": "Keelhaven (unverified)", "insecure": false,
     "user_id": "...", "username": "...", "role": "..."}
```

* `client` is 1-64 characters of `[A-Za-z0-9._-]` and is recorded on the
  session row. It is informational: anyone can send any name. A name that
  came through the code + PKCE hand-off is `client_verified`; any other shows
  as `<name> (unverified)`. No cookie is set.
* Failed attempts are throttled per address, per username and per pair (8 in
  15 minutes). A throttled attempt gets `429` with `Retry-After`.
* https and loopback are always accepted. Over plain http from any other
  address, sign-in is refused (`403`) unless the request carries
  `"insecure_ok": true` or an admin has set `auth.insecure_login_enabled=true`.
  A client sends `insecure_ok` only after the person acknowledges a warning
  that the password and session cross the network unencrypted.
* A session minted over plain http is flagged `insecure` and lives 12 hours
  (cookie `Max-Age` included) instead of 30 days.

## Browser hand-off (code + PKCE)

For a sign-in in the system browser (`ASWebAuthenticationSession`), the client
opens:

```
GET /signin?client=native&code_challenge=<S256>&code_challenge_method=S256&state=<state>&redirect_uri=keelhaven://signin
```

* Parameters that fail the checks below answer `400` and redirect nowhere.
* A browser already signed in (session cookie) gets a confirmation page,
  "Sign in to <client> as <user>?", naming the client and `redirect_uri`. This
  GET never issues a code. Its Allow and Deny buttons post the parameters and
  a CSRF token, bound to the session and to every parameter, to `POST /signin`.
  That POST must carry `Sec-Fetch-Site: same-origin` or `none` and a session.
  Allow answers `303` to `redirect_uri?code=<code>&state=<state>`; Deny
  answers `303` to `redirect_uri?error=access_denied&state=<state>`. A missing
  or wrong token is refused with `403`.
* Otherwise the sign-in page is served. It posts the credentials with those
  parameters and follows the `redirect` it gets back:

```
POST /api/auth/web/signin
{"username": "...", "password": "...",
 "native": {"redirect_uri": "keelhaven://signin", "state": "...",
            "code_challenge": "...", "code_challenge_method": "S256"}}

200 {..., "redirect": "keelhaven://signin?code=<code>&state=<state>"}
```

* `redirect_uri` must match the allowlist exactly. The default is
  `keelhaven://signin`; set `auth.native_redirect_uris` to a comma-separated
  list to change it. The client name defaults to `Keelhaven` for the default
  URI, otherwise to the URI's scheme, unless `native.client` names one.
* `state` is 1-256 URL-unreserved characters; `code_challenge` is the
  43-character base64url S256 digest. Only `S256` is accepted.
* `redirect_uri` may never use the `http`, `https`, `javascript` or `data`
  schemes, even when listed.
* No browser session is created. The code is valid for 60 seconds and once;
  one user holds at most 5 pending codes.
* The token exchange takes `insecure_ok` the same way. The session is
  `insecure` if either the sign-in or the exchange crossed plain http.

The client then exchanges the code:

```
POST /api/auth/native/token
{"code": "...", "code_verifier": "...", "redirect_uri": "keelhaven://signin"}

200 the same body as a native client login
```

A wrong verifier burns the code. Failed exchanges are throttled per address.

## Discovery

`GET /api/discovery` is unauthenticated; see [`mesh.md`](mesh.md#get-apidiscovery).
