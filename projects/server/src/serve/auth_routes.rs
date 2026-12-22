use auth::throttle::InviteThrottle;
use axum::{
    Extension, Json,
    extract::{ConnectInfo, Request},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use utoipa::ToSchema;

use crate::serve::middleware::{AuthIdentity, AuthKind, SESSION_COOKIE, SESSION_TTL};

/// Runtime-set by `serve::run` so cookie attributes can vary between dev
/// (cross-port browser ↔ API: SameSite=Lax) and production.
static DEV_MODE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub fn set_dev_mode(dev: bool) {
    _ = DEV_MODE.set(dev);
}

const fn same_site() -> &'static str {
    "Lax"
}

/// No Secure attribute: the daemon's TLS cert is self-signed and several
/// browsers silently refuse to store Secure cookies from untrusted issuers.
/// The server only speaks TLS so the cookie can never be sent over HTTP anyway.
const fn secure_attr() -> &'static str {
    ""
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SignupRequest {
    pub username: String,
    /// Required without `invite`; refused with one, since invitees get no
    /// orca-local password.
    #[serde(default)]
    pub password: Option<String>,
    /// Token from an invite link. Allows sign-up while public sign-up is closed.
    #[serde(default)]
    pub invite: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SigninRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub struct ChangePasswordOk {
    pub ok: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionOk {
    pub user_id: String,
    pub username: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provisioning: Option<InviteProvisioning>,
}

/// What accepting an invite set up beyond the orca account.
#[derive(Debug, Serialize, ToSchema)]
pub struct InviteProvisioning {
    /// Sign-in identity at the identity provider: `not_available`,
    /// `provisioned` or `failed`.
    pub identity: String,
    /// One-time passkey-setup link, when `identity` is `provisioned`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passkey_setup_url: Option<String>,
    /// Present when the invite carried device access; `not_available` until
    /// network access can be provisioned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_access: Option<String>,
}

impl InviteProvisioning {
    fn new(identity: contract::identity_provision::ProvisionOutcome, device_access: bool) -> Self {
        use contract::identity_provision::ProvisionOutcome;
        let (identity, passkey_setup_url) = match identity {
            ProvisionOutcome::NotAvailable => ("not_available", None),
            ProvisionOutcome::Provisioned { setup_url } => ("provisioned", Some(setup_url)),
            ProvisionOutcome::Failed => ("failed", None),
        };
        Self {
            identity: identity.into(),
            passkey_setup_url,
            device_access: device_access.then(|| "not_available".into()),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SignupStatus {
    pub allowed: bool,
    pub reason: String,
    /// Who sent the invite, when `reason` is `invite`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviter: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct InviteStatusRequest {
    /// Token from the invite link's `#invite=` fragment.
    pub invite: String,
}

/// The one refusal for an unknown, expired, used-up or revoked invite.
const INVITE_REFUSED: &str = "this invite cannot be used; ask the person who sent it for a new one";

#[derive(Debug, Serialize, ToSchema)]
pub struct MeOk {
    pub user_id: String,
    pub username: String,
    pub role: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuthErrorResponse {
    pub error: String,
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(ErrorBody { error: msg.into() })).into_response()
}

fn new_id() -> String {
    utils::id::new()
}

fn new_session_id() -> String {
    new_id()
}

/// Build the `Set-Cookie` header value for a freshly minted session.
fn session_cookie_value(session_id: &str) -> String {
    format!(
        "{name}={sid}; Path=/; Max-Age={ttl}; HttpOnly;{sec} SameSite={ss}",
        name = SESSION_COOKIE,
        sid = session_id,
        ttl = SESSION_TTL.as_secs(),
        sec = secure_attr(),
        ss = same_site(),
    )
}

/// `Set-Cookie` value that immediately expires the session cookie. Used by
/// `/signout` so the browser drops the cookie even if the server-side row
/// is somehow already gone.
fn clear_cookie_value() -> String {
    format!(
        "{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly;{sec} SameSite={ss}",
        sec = secure_attr(),
        ss = same_site()
    )
}

pub(crate) fn throttled_response(retry_after_secs: u64) -> Response {
    let mut resp = err(StatusCode::TOO_MANY_REQUESTS, "too many signin attempts");
    if let Ok(v) = retry_after_secs.to_string().parse() {
        resp.headers_mut().insert(header::RETRY_AFTER, v);
    }
    resp
}

pub(crate) fn public_signup_enabled(conn: &db::Conn) -> bool {
    db::feature_flags::get(conn, "auth.public_signup_enabled")
        .ok()
        .flatten()
        .unwrap_or(false)
}

#[utoipa::path(
    get,
    path = "/api/auth/web/signup_status",
    operation_id = "authSignupStatus",
    responses(
        (status = 200, description = "Whether sign-up is currently allowed", body = SignupStatus),
    ),
    tag = "auth"
)]
pub async fn signup_status() -> Response {
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.signup_status", e),
    };
    let count = identities::users::count(&conn).unwrap_or(0);
    if count == 0 {
        return Json(SignupStatus {
            allowed: true,
            reason: "first_user".into(),
            inviter: None,
        })
        .into_response();
    }
    if public_signup_enabled(&conn) {
        return Json(SignupStatus {
            allowed: true,
            reason: "public_signup_enabled".into(),
            inviter: None,
        })
        .into_response();
    }
    Json(SignupStatus {
        allowed: false,
        reason: "closed".into(),
        inviter: None,
    })
    .into_response()
}

/// Throttle key for the request's client; see `auth::client_addr::client_key`.
fn client_key(conn: &db::Conn, peer: &SocketAddr, headers: &HeaderMap) -> String {
    auth::client_addr::client_key(
        peer.ip(),
        headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok()),
        &auth::client_addr::TrustedProxies::load(conn),
    )
}

/// Count a failed invite lookup. `Some(429)` once this client or the whole
/// server is over its limit. Never called for a token that resolved.
fn invite_failure(throttle: &InviteThrottle, key: &str) -> Option<Response> {
    match throttle.failure(key) {
        auth::throttle::CheckOutcome::Throttled { retry_after_secs } => {
            Some(throttled_response(retry_after_secs))
        }
        auth::throttle::CheckOutcome::Allowed => None,
    }
}

fn internal(subject: &str, e: impl std::fmt::Display) -> Response {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        &utils::refusal::internal_error(subject, &format!("{e:#}")),
    )
}

#[utoipa::path(
    post,
    path = "/api/auth/web/signup_status",
    operation_id = "authInviteStatus",
    request_body = InviteStatusRequest,
    responses(
        (status = 200, description = "Whether the invite can be used, and who sent it", body = SignupStatus),
        (status = 429, description = "Too many attempts from this address", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn invite_status(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(throttle): Extension<Arc<InviteThrottle>>,
    Json(req): Json<InviteStatusRequest>,
) -> Response {
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.invite.status", e),
    };
    let key = client_key(&conn, &peer, &headers);
    let inviter = match auth::invites::redeemable_inviter(
        &conn,
        &req.invite,
        utils::time::now_millis_since_epoch(),
    ) {
        Ok(i) => i,
        Err(e) => return internal("auth.invite.status", e),
    };
    if inviter.is_none()
        && let Some(resp) = invite_failure(&throttle, &key)
    {
        return resp;
    }
    Json(SignupStatus {
        allowed: inviter.is_some(),
        reason: if inviter.is_some() {
            "invite"
        } else {
            "invite_invalid"
        }
        .into(),
        inviter,
    })
    .into_response()
}

#[utoipa::path(
    post,
    path = "/api/auth/web/signup",
    operation_id = "authSignup",
    request_body = SignupRequest,
    responses(
        (status = 200, description = "Account created; session cookie set", body = SessionOk),
        (status = 400, description = "Bad request (validation)", body = AuthErrorResponse),
        (status = 403, description = "Public sign-up disabled, or the invite cannot be used", body = AuthErrorResponse),
        (status = 429, description = "Too many invite attempts from this address", body = AuthErrorResponse),
        (status = 409, description = "Username already taken", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn signup(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(throttle): Extension<Arc<InviteThrottle>>,
    Json(req): Json<SignupRequest>,
) -> Response {
    let username = req.username.trim();
    if username.is_empty() {
        return err(StatusCode::BAD_REQUEST, "username required");
    }
    if username.len() > 64 {
        return err(StatusCode::BAD_REQUEST, "username too long (max 64)");
    }
    if !identities::users::is_valid_username(username) {
        return err(
            StatusCode::BAD_REQUEST,
            "username may use only letters, digits, '.', '_' and '-'",
        );
    }
    if let Some(invite) = req.invite.as_deref() {
        if req.password.is_some() {
            return err(StatusCode::BAD_REQUEST, "invite sign-up takes no password");
        }
        return signup_with_invite(peer, &headers, &throttle, username, invite).await;
    }
    let password = req.password.as_deref().unwrap_or("");
    if password.len() < 8 {
        return err(
            StatusCode::BAD_REQUEST,
            "password must be at least 8 characters",
        );
    }

    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.signup", e),
    };

    let count = identities::users::count(&conn).unwrap_or(0);
    let first_user = count == 0;
    if !first_user && !public_signup_enabled(&conn) {
        return err(
            StatusCode::FORBIDDEN,
            "public sign-up is closed; ask an admin to create your account",
        );
    }

    if identities::users::find_auth_by_username(&conn, username)
        .ok()
        .flatten()
        .is_some()
    {
        return err(StatusCode::CONFLICT, "username already taken");
    }

    let hash = match auth::password::hash_password(password) {
        Ok(h) => h,
        Err(e) => return internal("auth.signup", e),
    };
    let user_id = new_id();
    let now = utils::time::now_rfc3339();
    let role = if first_user { "admin" } else { "member" };
    if let Err(e) = identities::users::insert(
        &conn,
        &identities::users::NewUser {
            id: &user_id,
            username,
            password_hash: &hash,
            role,
            now: &now,
        },
    ) {
        return internal("auth.signup", e);
    }

    issue_session(
        &conn,
        SessionUser {
            user_id: &user_id,
            username,
            role,
        },
        peer.ip().is_loopback(),
        None,
    )
}

/// Accept an invite: the account and the consumed use commit together, then
/// the session is issued at once. Never mirrored to the CLI session file, so a
/// loopback invitee cannot take over the host operator's CLI session.
async fn signup_with_invite(
    peer: SocketAddr,
    headers: &HeaderMap,
    throttle: &InviteThrottle,
    username: &str,
    invite: &str,
) -> Response {
    let mut conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.invite.redeem", e),
    };
    let key = client_key(&conn, &peer, headers);
    let now_ms = utils::time::now_millis_since_epoch();
    let redeemed = match auth::invites::redeem(&mut conn, invite, username, now_ms) {
        Ok(r) => r,
        Err(auth::invites::RedeemError::Invalid) => {
            tracing::warn!(target: "audit", client = %key, "invite sign-up refused");
            return invite_failure(throttle, &key)
                .unwrap_or_else(|| err(StatusCode::FORBIDDEN, INVITE_REFUSED));
        }
        Err(auth::invites::RedeemError::UsernameTaken) => {
            return err(StatusCode::CONFLICT, "username already taken");
        }
        Err(auth::invites::RedeemError::InvalidUsername) => {
            return err(
                StatusCode::BAD_REQUEST,
                "username may use only letters, digits, '.', '_' and '-'",
            );
        }
        Err(auth::invites::RedeemError::Db(e)) => return internal("auth.invite.redeem", e),
    };
    let identity =
        contract::identity_provision::provision(&contract::identity_provision::ProvisionRequest {
            user_id: redeemed.user.id.clone(),
            username: redeemed.user.username.clone(),
            email: redeemed.email.clone(),
        })
        .await;
    issue_session(
        &conn,
        SessionUser {
            user_id: &redeemed.user.id,
            username: &redeemed.user.username,
            role: &redeemed.user.role,
        },
        false,
        Some(InviteProvisioning::new(
            identity,
            redeemed.device_access.is_some(),
        )),
    )
}

#[utoipa::path(
    post,
    path = "/api/auth/web/signin",
    operation_id = "authSignin",
    request_body = SigninRequest,
    responses(
        (status = 200, description = "Signed in; session cookie set", body = SessionOk),
        (status = 401, description = "Invalid credentials", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn signin(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<SigninRequest>,
) -> Response {
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.signin", e),
    };
    let ip = client_key(&conn, &peer, &headers);
    let row = match auth::login::verify_credentials(&conn, &ip, &req.username, &req.password) {
        Ok(auth::login::VerifyOutcome::Verified(row)) => row,
        Ok(auth::login::VerifyOutcome::Throttled { retry_after_secs }) => {
            tracing::warn!(
                ip = %ip,
                username = %req.username,
                retry_after_secs,
                "signin throttled"
            );
            return throttled_response(retry_after_secs);
        }
        Ok(auth::login::VerifyOutcome::Invalid) => {
            tracing::warn!(
                ip = %ip,
                username = %req.username,
                "signin failed: invalid credentials"
            );
            return err(StatusCode::UNAUTHORIZED, "invalid credentials");
        }
        Err(e) => return internal("auth.signin", e),
    };
    tracing::info!(ip = %ip, username = %row.username, user_id = %row.id, "signin ok");
    issue_session(
        &conn,
        SessionUser {
            user_id: &row.id,
            username: &row.username,
            role: &row.role,
        },
        peer.ip().is_loopback(),
        None,
    )
}

fn persist_cli_session(conn: &db::Conn, sid: &str) -> anyhow::Result<()> {
    let session_path = files::ops::orca_home()
        .map(|d| d.join("session"))
        .ok_or_else(|| anyhow::anyhow!("no ORCA_HOME/HOME"))?;
    if let Ok(prev) = std::fs::read_to_string(&session_path) {
        let prev = prev.trim();
        if !prev.is_empty() && prev != sid {
            drop(auth::sessions::revoke(
                conn,
                prev,
                &utils::time::now_rfc3339(),
            ));
        }
    }
    if let Some(parent) = session_path.parent() {
        std::fs::create_dir_all(parent)?;
        utils::path::chmod_dir_owner_only(parent).ok();
    }
    std::fs::write(&session_path, sid)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&session_path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(&session_path, perms)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct SessionUser<'a> {
    user_id: &'a str,
    username: &'a str,
    role: &'a str,
}

fn issue_session(
    conn: &db::Conn,
    user: SessionUser<'_>,
    from_loopback: bool,
    provisioning: Option<InviteProvisioning>,
) -> Response {
    let SessionUser {
        user_id,
        username,
        role,
    } = user;
    let sid = new_session_id();
    let now = utils::time::now();
    let exp = now.plus(SESSION_TTL);
    if let Err(e) =
        auth::sessions::insert(conn, &sid, user_id, &now.to_rfc3339(), &exp.to_rfc3339())
    {
        return internal("auth.session", e);
    }
    // Mirror the session to `$ORCA_HOME/session` on loopback so the CLI on
    // the same host picks it up without a second sign-in. Same single-session
    // contract as `auth.login`: revoke any prior CLI sid first. Remote
    // browsers never touch the on-disk slot.
    if from_loopback {
        if let Err(e) = persist_cli_session(conn, &sid) {
            tracing::warn!(error = %e, "cli session mirror failed (continuing)");
        } else {
            tracing::info!("mirrored session to $ORCA_HOME/session (loopback signin)");
        }
    }
    let body = Json(SessionOk {
        user_id: user_id.into(),
        username: username.into(),
        role: role.into(),
        provisioning,
    });
    let mut resp = body.into_response();
    let cookie_str = session_cookie_value(&sid);
    // Temporary: log exact Set-Cookie value so we can diagnose Firefox rejecting
    // it. Masks the session id but leaves attrs intact.
    let masked = cookie_str.replacen(&sid, "<sid>", 1);
    tracing::info!(set_cookie = %masked, "issuing session cookie");
    match cookie_str.parse() {
        Ok(cookie) => {
            resp.headers_mut().insert(header::SET_COOKIE, cookie);
            resp
        }
        Err(e) => internal("auth.session_cookie", e),
    }
}

#[utoipa::path(
    post,
    path = "/api/auth/web/signout",
    operation_id = "authSignout",
    responses(
        (status = 200, description = "Session revoked; clear-cookie sent"),
    ),
    tag = "auth"
)]
pub async fn signout(req: Request) -> Response {
    // If the request had a valid session, revoke the row server-side.
    if let Some(ident) = req.extensions().get::<AuthIdentity>()
        && let AuthKind::Session { session_id, .. } = &ident.kind
        && let Ok(conn) = db::open_default()
    {
        drop(auth::sessions::revoke(
            &conn,
            session_id,
            &utils::time::now_rfc3339(),
        ));
    }
    let mut resp = (
        StatusCode::OK,
        Json(ErrorBody {
            error: String::new(),
        }),
    )
        .into_response();
    match clear_cookie_value().parse() {
        Ok(cookie) => {
            resp.headers_mut().insert(header::SET_COOKIE, cookie);
            resp
        }
        Err(e) => internal("auth.clear_cookie", e),
    }
}

#[utoipa::path(
    post,
    path = "/api/auth/web/change_password",
    operation_id = "authChangePassword",
    request_body = ChangePasswordRequest,
    responses(
        (status = 200, description = "Password changed", body = ChangePasswordOk),
        (status = 400, description = "Bad request (validation)", body = AuthErrorResponse),
        (status = 401, description = "Not signed in or current password wrong", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn change_password(
    Extension(ident): Extension<AuthIdentity>,
    Json(body): Json<ChangePasswordRequest>,
) -> Response {
    let user_id = match &ident.kind {
        AuthKind::Session { user_id, .. } => user_id.clone(),
        AuthKind::Token { .. } | AuthKind::Bootstrap => {
            return err(StatusCode::UNAUTHORIZED, "session required");
        }
    };

    if body.new_password.len() < 8 {
        return err(
            StatusCode::BAD_REQUEST,
            "new password must be at least 8 characters",
        );
    }

    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.change_password", e),
    };

    let Ok(Some(user)) = identities::users::find_by_id(&conn, &user_id) else {
        return err(StatusCode::UNAUTHORIZED, "user no longer exists");
    };
    let Ok(Some(auth)) = identities::users::find_auth_by_username(&conn, &user.username) else {
        return err(StatusCode::UNAUTHORIZED, "user no longer exists");
    };
    let ok = auth::password::verify_password(&body.current_password, &auth.password_hash)
        .unwrap_or(false);
    if !ok {
        return err(StatusCode::UNAUTHORIZED, "current password incorrect");
    }

    let hash = match auth::password::hash_password(&body.new_password) {
        Ok(h) => h,
        Err(e) => return internal("auth.change_password", e),
    };
    let now = utils::time::now_rfc3339();
    if let Err(e) = identities::users::set_password_hash(&conn, &user_id, &hash, &now) {
        return internal("auth.change_password", e);
    }
    Json(ChangePasswordOk { ok: true }).into_response()
}

#[utoipa::path(
    get,
    path = "/api/auth/web/me",
    operation_id = "authMe",
    responses(
        (status = 200, description = "Current identity", body = MeOk),
        (status = 401, description = "Not signed in", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn me(req: Request) -> Response {
    req.extensions().get::<AuthIdentity>().map_or_else(
        || err(StatusCode::UNAUTHORIZED, "not signed in"),
        |ident| {
            // Pull username out of the identity kind. For non-session auth,
            // there's no "username" — return the token name or "loopback".
            let (user_id, username) = match &ident.kind {
                AuthKind::Session {
                    user_id, username, ..
                } => (user_id.clone(), username.clone()),
                AuthKind::Token { id, name, .. } => (id.clone(), name.clone()),
                AuthKind::Bootstrap => ("bootstrap".into(), "bootstrap".into()),
            };
            Json(MeOk {
                user_id,
                username,
                role: ident.role.clone(),
            })
            .into_response()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    fn fresh_invites() -> Extension<Arc<InviteThrottle>> {
        Extension(Arc::new(InviteThrottle::default()))
    }

    #[test]
    fn new_id_is_valid() {
        let id = new_id();
        // Canonical form: 36 chars, 8-4-4-4-12 hyphenated hex. The
        // time-ordering guarantee is covered by `utils::id`'s own tests.
        assert_eq!(id.len(), 36, "id={id}");
        assert!(utils::id::is_valid(&id), "must be a valid id: {id}");
    }

    #[test]
    fn new_session_id_is_valid() {
        let sid = new_session_id();
        assert_eq!(sid.len(), 36, "sid={sid}");
        assert!(utils::id::is_valid(&sid), "must be a valid id: {sid}");
    }

    #[test]
    fn session_cookie_value_contains_required_fields() {
        let v = session_cookie_value("mysessionid");
        assert!(v.contains("mysessionid"), "v={v}");
        assert!(v.contains("Path=/"), "v={v}");
        assert!(v.contains("Max-Age="), "v={v}");
        assert!(v.contains("HttpOnly"), "v={v}");
        assert!(v.contains("SameSite="), "v={v}");
    }

    #[test]
    fn clear_cookie_value_expires_immediately() {
        let v = clear_cookie_value();
        assert!(v.contains("Max-Age=0"), "v={v}");
        assert!(v.contains("HttpOnly"), "v={v}");
        assert!(v.contains("SameSite="), "v={v}");
    }

    #[test]
    fn same_site_returns_lax() {
        assert_eq!(same_site(), "Lax");
    }

    #[test]
    fn secure_attr_is_empty() {
        assert_eq!(secure_attr(), "");
    }

    #[test]
    fn throttled_response_has_429_and_retry_after() {
        let resp = throttled_response(900);
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        let retry = resp.headers().get(header::RETRY_AFTER);
        assert!(retry.is_some(), "Retry-After header missing");
        assert_eq!(retry.unwrap().to_str().unwrap(), "900");
    }

    #[test]
    fn set_dev_mode_is_idempotent() {
        // Call twice — second call should be a silent no-op (OnceLock)
        set_dev_mode(false);
        set_dev_mode(true);
        // After the first call wins, same_site/secure_attr are always fixed now
        assert_eq!(same_site(), "Lax");
        assert_eq!(secure_attr(), "");
    }

    fn test_conn() -> (tempfile::TempDir, db::Conn) {
        let dir = tempfile::tempdir().expect("tempdir");
        let conn = db::open_unencrypted(&dir.path().join("orca.db")).expect("open_unencrypted");
        (dir, conn)
    }

    #[test]
    fn public_signup_enabled_defaults_false() {
        let (_d, conn) = test_conn();
        assert!(!public_signup_enabled(&conn));
    }

    #[test]
    fn public_signup_enabled_reflects_feature_flag() {
        let (_d, conn) = test_conn();
        db::feature_flags::set(&conn, "auth.public_signup_enabled", true).unwrap();
        assert!(public_signup_enabled(&conn));
        db::feature_flags::set(&conn, "auth.public_signup_enabled", false).unwrap();
        assert!(!public_signup_enabled(&conn));
    }

    // ---- serde shapes -----------------------------------------------------

    #[test]
    fn signup_request_deserializes_from_json() {
        let req: SignupRequest =
            serde_json::from_str(r#"{"username":"alice","password":"hunter2!"}"#).unwrap();
        assert_eq!(req.username, "alice");
        assert_eq!(req.password.as_deref(), Some("hunter2!"));
        assert!(req.invite.is_none());
    }

    #[test]
    fn signin_request_deserializes_from_json() {
        let req: SigninRequest =
            serde_json::from_str(r#"{"username":"bob","password":"secret12"}"#).unwrap();
        assert_eq!(req.username, "bob");
        assert_eq!(req.password, "secret12");
    }

    #[test]
    fn change_password_request_deserializes_from_json() {
        let req: ChangePasswordRequest =
            serde_json::from_str(r#"{"current_password":"old","new_password":"newnewnew"}"#)
                .unwrap();
        assert_eq!(req.current_password, "old");
        assert_eq!(req.new_password, "newnewnew");
    }

    #[test]
    fn change_password_request_missing_field_fails() {
        let r: Result<ChangePasswordRequest, _> =
            serde_json::from_str(r#"{"current_password":"old"}"#);
        assert!(r.is_err(), "missing new_password must fail to deserialize");
    }

    #[test]
    fn signup_request_missing_username_fails() {
        let r: Result<SignupRequest, _> = serde_json::from_str(r#"{"password":"hunter2!"}"#);
        assert!(r.is_err(), "missing username must fail to deserialize");
    }

    #[test]
    fn session_ok_serializes_expected_shape() {
        let s = SessionOk {
            user_id: "u1".into(),
            username: "alice".into(),
            role: "admin".into(),
            provisioning: None,
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"user_id":"u1","username":"alice","role":"admin"}"#
        );
    }

    #[test]
    fn me_ok_serializes_expected_shape() {
        let m = MeOk {
            user_id: "u1".into(),
            username: "bob".into(),
            role: "member".into(),
        };
        assert_eq!(
            serde_json::to_string(&m).unwrap(),
            r#"{"user_id":"u1","username":"bob","role":"member"}"#
        );
    }

    #[test]
    fn signup_status_serializes_expected_shape() {
        let s = SignupStatus {
            allowed: true,
            reason: "first_user".into(),
            inviter: None,
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"allowed":true,"reason":"first_user"}"#
        );
    }

    #[test]
    fn change_password_ok_serializes_expected_shape() {
        let ok = ChangePasswordOk { ok: true };
        assert_eq!(serde_json::to_string(&ok).unwrap(), r#"{"ok":true}"#);
    }

    #[test]
    fn auth_error_response_serializes_expected_shape() {
        let e = AuthErrorResponse {
            error: "nope".into(),
        };
        assert_eq!(serde_json::to_string(&e).unwrap(), r#"{"error":"nope"}"#);
    }

    // ---- err() + cookie helpers -------------------------------------------

    async fn body_string(resp: Response) -> String {
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .expect("read body");
        String::from_utf8(bytes.to_vec()).expect("utf8 body")
    }

    #[test]
    fn err_sets_status_and_json_error_body() {
        let resp = err(StatusCode::CONFLICT, "username already taken");
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let ct = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(ct.contains("application/json"), "content-type={ct}");
    }

    #[tokio::test]
    async fn err_body_is_serialized_error_object() {
        let resp = err(StatusCode::BAD_REQUEST, "bad");
        assert_eq!(body_string(resp).await, r#"{"error":"bad"}"#);
    }

    #[test]
    fn throttled_response_body_and_zero_retry() {
        // retry_after_secs = 0 still parses to a valid header value.
        let resp = throttled_response(0);
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            resp.headers()
                .get(header::RETRY_AFTER)
                .unwrap()
                .to_str()
                .unwrap(),
            "0"
        );
    }

    #[test]
    fn session_cookie_value_ttl_matches_session_ttl() {
        let v = session_cookie_value("sid123");
        assert!(
            v.contains(&format!("Max-Age={}", SESSION_TTL.as_secs())),
            "v={v}"
        );
        assert!(v.starts_with(&format!("{SESSION_COOKIE}=sid123;")), "v={v}");
    }

    #[test]
    fn cookie_values_parse_as_header_values() {
        // Both cookie strings must be valid ASCII header values (the handlers
        // `.expect()` on this — guard against a regression in the format).
        session_cookie_value("abc")
            .parse::<header::HeaderValue>()
            .expect("session cookie parses");
        clear_cookie_value()
            .parse::<header::HeaderValue>()
            .expect("clear cookie parses");
    }

    // ---- handler pre-IO guard branches ------------------------------------

    fn loopback() -> ConnectInfo<SocketAddr> {
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345)))
    }

    fn session_ident(user_id: &str, username: &str, role: &str) -> AuthIdentity {
        AuthIdentity {
            kind: AuthKind::Session {
                session_id: "sess-1".into(),
                user_id: user_id.into(),
                username: username.into(),
            },
            role: role.into(),
            can_mutate: false,
        }
    }

    #[tokio::test]
    async fn signup_rejects_empty_username() {
        let invites = fresh_invites();
        let resp = signup(
            loopback(),
            HeaderMap::new(),
            invites.clone(),
            Json(SignupRequest {
                username: "   ".into(),
                password: Some("longenough".into()),
                invite: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_string(resp).await, r#"{"error":"username required"}"#);
    }

    #[tokio::test]
    async fn signup_rejects_overlong_username() {
        let invites = fresh_invites();
        let resp = signup(
            loopback(),
            HeaderMap::new(),
            invites.clone(),
            Json(SignupRequest {
                username: "a".repeat(65),
                password: Some("longenough".into()),
                invite: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body_string(resp).await,
            r#"{"error":"username too long (max 64)"}"#
        );
    }

    #[tokio::test]
    async fn signup_rejects_short_password() {
        let invites = fresh_invites();
        let resp = signup(
            loopback(),
            HeaderMap::new(),
            invites.clone(),
            Json(SignupRequest {
                username: "alice".into(),
                password: Some("short".into()),
                invite: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body_string(resp).await,
            r#"{"error":"password must be at least 8 characters"}"#
        );
    }

    #[tokio::test]
    async fn change_password_requires_session_identity() {
        let ident = AuthIdentity {
            kind: AuthKind::Token {
                id: "t1".into(),
                name: "cli".into(),
                user_id: None,
            },
            role: "admin".into(),
            can_mutate: true,
        };
        let resp = change_password(
            Extension(ident),
            Json(ChangePasswordRequest {
                current_password: "whatever".into(),
                new_password: "longenough".into(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(body_string(resp).await, r#"{"error":"session required"}"#);
    }

    #[tokio::test]
    async fn change_password_rejects_bootstrap_identity() {
        let ident = AuthIdentity {
            kind: AuthKind::Bootstrap,
            role: "admin".into(),
            can_mutate: true,
        };
        let resp = change_password(
            Extension(ident),
            Json(ChangePasswordRequest {
                current_password: "whatever".into(),
                new_password: "longenough".into(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn change_password_rejects_short_new_password() {
        let resp = change_password(
            Extension(session_ident("u1", "alice", "member")),
            Json(ChangePasswordRequest {
                current_password: "currentpw".into(),
                new_password: "short".into(),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body_string(resp).await,
            r#"{"error":"new password must be at least 8 characters"}"#
        );
    }

    #[tokio::test]
    async fn me_returns_401_without_identity() {
        let req = Request::new(axum::body::Body::empty());
        let resp = me(req).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(body_string(resp).await, r#"{"error":"not signed in"}"#);
    }

    #[tokio::test]
    async fn me_returns_session_identity() {
        let mut req = Request::new(axum::body::Body::empty());
        req.extensions_mut()
            .insert(session_ident("u1", "alice", "member"));
        let resp = me(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            body_string(resp).await,
            r#"{"user_id":"u1","username":"alice","role":"member"}"#
        );
    }

    #[tokio::test]
    async fn me_returns_token_identity_with_name_as_username() {
        let ident = AuthIdentity {
            kind: AuthKind::Token {
                id: "tok-id".into(),
                name: "ci-token".into(),
                user_id: None,
            },
            role: "read".into(),
            can_mutate: false,
        };
        let mut req = Request::new(axum::body::Body::empty());
        req.extensions_mut().insert(ident);
        let resp = me(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            body_string(resp).await,
            r#"{"user_id":"tok-id","username":"ci-token","role":"read"}"#
        );
    }

    #[tokio::test]
    async fn me_returns_bootstrap_identity() {
        let ident = AuthIdentity {
            kind: AuthKind::Bootstrap,
            role: "admin".into(),
            can_mutate: true,
        };
        let mut req = Request::new(axum::body::Body::empty());
        req.extensions_mut().insert(ident);
        let resp = me(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            body_string(resp).await,
            r#"{"user_id":"bootstrap","username":"bootstrap","role":"admin"}"#
        );
    }

    #[tokio::test]
    async fn signout_without_identity_clears_cookie_and_returns_ok() {
        // No AuthIdentity extension => skips server-side revoke (no DB) and
        // still emits the clear-cookie header with a 200.
        let req = Request::new(axum::body::Body::empty());
        let resp = signout(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let set_cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(set_cookie.contains("Max-Age=0"), "set_cookie={set_cookie}");
        assert!(
            set_cookie.starts_with(&format!("{SESSION_COOKIE}=;")),
            "set_cookie={set_cookie}"
        );
    }

    // ---- DB-backed handler flows ------------------------------------------
    // These drive the full handler bodies (db::open_default → users/sessions
    // tables) under an ephemeral task-local DB. `with_db_path` materializes a
    // fresh encrypted-default-free schema so counts/inserts are deterministic.
    // A non-loopback peer is used for the success paths so `issue_session`
    // skips the `$ORCA_HOME/session` disk mirror (that branch is process-global
    // and would race parallel tests); the loopback mirror is exercised
    // separately with an isolated ORCA_HOME.

    fn scratch_db_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "orca-authroutes-{tag}-{}-{:?}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn remote() -> ConnectInfo<SocketAddr> {
        // Documentation-range address (RFC 5737) — never loopback.
        ConnectInfo(SocketAddr::from(([203, 0, 113, 9], 40000)))
    }

    fn seed_user(conn: &db::Conn, username: &str, password: &str, role: &str) -> String {
        let hash = auth::password::hash_password(password).expect("hash");
        let id = new_id();
        let now = utils::time::now_rfc3339();
        identities::users::insert(
            conn,
            &identities::users::NewUser {
                id: &id,
                username,
                password_hash: &hash,
                role,
                now: &now,
            },
        )
        .expect("insert user");
        id
    }

    #[tokio::test]
    async fn signup_status_first_user_when_db_empty() {
        let db_path = scratch_db_path("status-first");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move { signup_status().await }).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            body_string(resp).await,
            r#"{"allowed":true,"reason":"first_user"}"#
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signup_status_closed_when_user_exists_and_public_disabled() {
        let db_path = scratch_db_path("status-closed");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "alice", "password1", "admin");
            signup_status().await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            body_string(resp).await,
            r#"{"allowed":false,"reason":"closed"}"#
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signup_status_public_enabled_when_flag_set() {
        let db_path = scratch_db_path("status-public");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "alice", "password1", "admin");
            db::feature_flags::set(&conn, "auth.public_signup_enabled", true).unwrap();
            signup_status().await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            body_string(resp).await,
            r#"{"allowed":true,"reason":"public_signup_enabled"}"#
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signup_first_user_becomes_admin_and_sets_cookie() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("signup-first");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            signup(
                remote(),
                HeaderMap::new(),
                invites.clone(),
                Json(SignupRequest {
                    username: "alice".into(),
                    password: Some("password1".into()),
                    invite: None,
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        // First account is minted admin; a session cookie is issued.
        let set_cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        assert!(
            set_cookie.starts_with(&format!("{SESSION_COOKIE}=")),
            "cookie missing: {set_cookie}"
        );
        let body = body_string(resp).await;
        assert!(body.contains(r#""username":"alice""#), "body={body}");
        assert!(body.contains(r#""role":"admin""#), "body={body}");
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signup_conflict_when_username_taken() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("signup-conflict");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "alice", "password1", "admin");
            // Public signup must be on, else a second user is rejected as 403
            // before the conflict check is reached.
            db::feature_flags::set(&conn, "auth.public_signup_enabled", true).unwrap();
            drop(conn);
            signup(
                remote(),
                HeaderMap::new(),
                invites.clone(),
                Json(SignupRequest {
                    username: "alice".into(),
                    password: Some("password2".into()),
                    invite: None,
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_string(resp).await,
            r#"{"error":"username already taken"}"#
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signup_forbidden_when_closed_and_not_first_user() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("signup-forbidden");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "alice", "password1", "admin");
            drop(conn);
            signup(
                remote(),
                HeaderMap::new(),
                invites.clone(),
                Json(SignupRequest {
                    username: "bob".into(),
                    password: Some("password2".into()),
                    invite: None,
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signin_invalid_credentials_when_no_user() {
        let db_path = scratch_db_path("signin-invalid");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            signin(
                remote(),
                HeaderMap::new(),
                Json(SigninRequest {
                    username: "ghost".into(),
                    password: "password1".into(),
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            body_string(resp).await,
            r#"{"error":"invalid credentials"}"#
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signin_success_sets_session_cookie() {
        let db_path = scratch_db_path("signin-ok");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "carol", "password1", "member");
            drop(conn);
            signin(
                remote(),
                HeaderMap::new(),
                Json(SigninRequest {
                    username: "carol".into(),
                    password: "password1".into(),
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let set_cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        assert!(
            set_cookie.starts_with(&format!("{SESSION_COOKIE}=")),
            "cookie missing: {set_cookie}"
        );
        let body = body_string(resp).await;
        assert!(body.contains(r#""username":"carol""#), "body={body}");
        assert!(body.contains(r#""role":"member""#), "body={body}");
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn change_password_succeeds_with_correct_current() {
        let db_path = scratch_db_path("chpw-ok");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let uid = seed_user(&conn, "dave", "oldpassword", "member");
            drop(conn);
            change_password(
                Extension(session_ident(&uid, "dave", "member")),
                Json(ChangePasswordRequest {
                    current_password: "oldpassword".into(),
                    new_password: "newpassword".into(),
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_string(resp).await, r#"{"ok":true}"#);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn change_password_rejects_wrong_current() {
        let db_path = scratch_db_path("chpw-wrong");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let uid = seed_user(&conn, "erin", "oldpassword", "member");
            drop(conn);
            change_password(
                Extension(session_ident(&uid, "erin", "member")),
                Json(ChangePasswordRequest {
                    current_password: "wrongpassword".into(),
                    new_password: "newpassword".into(),
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            body_string(resp).await,
            r#"{"error":"current password incorrect"}"#
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn change_password_rejects_unknown_user() {
        let db_path = scratch_db_path("chpw-nouser");
        let cleanup = db_path.clone();
        // Session identity references a user id that was never inserted.
        let resp = db::with_db_path(db_path, async move {
            change_password(
                Extension(session_ident("does-not-exist", "ghost", "member")),
                Json(ChangePasswordRequest {
                    current_password: "oldpassword".into(),
                    new_password: "newpassword".into(),
                }),
            )
            .await
        })
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            body_string(resp).await,
            r#"{"error":"user no longer exists"}"#
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn issue_session_inserts_row_and_sets_cookie() {
        // Drive issue_session directly (non-loopback → no disk mirror). The
        // returned cookie's session id must correspond to a live row.
        let db_path = scratch_db_path("issue-session");
        let cleanup = db_path.clone();
        let resp = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let uid = seed_user(&conn, "frank", "password1", "admin");
            let resp = issue_session(
                &conn,
                SessionUser {
                    user_id: &uid,
                    username: "frank",
                    role: "admin",
                },
                false,
                None,
            );
            // Extract the session id from the Set-Cookie and confirm it's active.
            let cookie = resp
                .headers()
                .get(header::SET_COOKIE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            let sid = cookie
                .strip_prefix(&format!("{SESSION_COOKIE}="))
                .and_then(|rest| rest.split(';').next())
                .unwrap_or("")
                .to_owned();
            let active = auth::sessions::find_active(&conn, &sid).unwrap().is_some();
            (resp, sid, active)
        })
        .await;
        let (resp, sid, active) = resp;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!sid.is_empty(), "session id missing from cookie");
        assert!(active, "issued session must be a live row");
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signout_with_session_identity_revokes_row() {
        // The revoke branch requires an AuthIdentity::Session extension AND a
        // reachable DB. Seed a session, then confirm signout revokes it.
        let db_path = scratch_db_path("signout-revoke");
        let cleanup = db_path.clone();
        let still_active = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let uid = seed_user(&conn, "gina", "password1", "member");
            let sid = new_session_id();
            let now = utils::time::now();
            let exp = now.plus(SESSION_TTL);
            auth::sessions::insert(&conn, &sid, &uid, &now.to_rfc3339(), &exp.to_rfc3339())
                .unwrap();
            let mut req = Request::new(axum::body::Body::empty());
            req.extensions_mut().insert(AuthIdentity {
                kind: AuthKind::Session {
                    session_id: sid.clone(),
                    user_id: uid.clone(),
                    username: "gina".into(),
                },
                role: "member".into(),
                can_mutate: false,
            });
            let resp = signout(req).await;
            assert_eq!(resp.status(), StatusCode::OK);
            auth::sessions::find_active(&conn, &sid).unwrap().is_some()
        })
        .await;
        assert!(!still_active, "signout must revoke the session row");
        std::fs::remove_file(cleanup).ok();
    }

    // ---- invites ----------------------------------------------------------

    fn seed_invite(conn: &db::Conn, token: &str, max_uses: u32, expires_at_ms: i64) -> String {
        let id = new_id();
        auth::invites::insert(
            conn,
            &auth::invites::NewInvite {
                id: &id,
                token_hash: &auth::invites::token_hash(token),
                created_by: &identities::users::find_auth_by_username(conn, "root-admin")
                    .unwrap()
                    .unwrap()
                    .id,
                created_by_name: "root-admin",
                note: None,
                grants: &["role:user".to_owned()],
                send_to: None,
                device_access: Some(&auth::invites::DeviceAccess {
                    provider: "tailscale".into(),
                    tags: vec![],
                }),
                max_uses,
                created_at_ms: 0,
                expires_at_ms,
            },
        )
        .unwrap();
        id
    }

    fn in_an_hour() -> i64 {
        utils::time::now_millis_since_epoch() + 3_600_000
    }

    fn invite_signup(username: &str, invite: &str) -> Json<SignupRequest> {
        Json(SignupRequest {
            username: username.into(),
            password: None,
            invite: Some(invite.into()),
        })
    }

    #[tokio::test]
    async fn invite_signup_works_while_public_signup_is_closed() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("invite-ok");
        let cleanup = db_path.clone();
        let (resp, role, hash) = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "root-admin", "password1", "admin");
            seed_invite(&conn, "tok-ok", 1, in_an_hour());
            drop(conn);
            let resp = signup(
                loopback(),
                HeaderMap::new(),
                invites.clone(),
                invite_signup("hank", "tok-ok"),
            )
            .await;
            let conn = db::open_default().unwrap();
            let row = identities::users::find_auth_by_username(&conn, "hank")
                .unwrap()
                .unwrap();
            (resp, row.role, row.password_hash)
        })
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(header::SET_COOKIE).is_some());
        assert_eq!(role, "user");
        assert_eq!(hash, identities::users::NO_LOCAL_PASSWORD);
        let body = body_string(resp).await;
        assert!(body.contains(r#""role":"user""#), "body={body}");
        assert!(
            body.contains(
                r#""provisioning":{"identity":"not_available","device_access":"not_available"}"#
            ),
            "body={body}"
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn every_unusable_invite_gets_the_same_refusal() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("invite-refused");
        let cleanup = db_path.clone();
        let bodies = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "root-admin", "password1", "admin");
            seed_invite(&conn, "tok-expired", 1, 1);
            let revoked = seed_invite(&conn, "tok-revoked", 1, in_an_hour());
            auth::invites::revoke(&conn, &revoked, 2).unwrap();
            seed_invite(&conn, "tok-used", 1, in_an_hour());
            drop(conn);
            assert_eq!(
                signup(
                    remote(),
                    HeaderMap::new(),
                    invites.clone(),
                    invite_signup("first", "tok-used")
                )
                .await
                .status(),
                StatusCode::OK
            );
            let mut out = Vec::new();
            for (user, tok) in [
                ("u1", "tok-expired"),
                ("u2", "tok-revoked"),
                ("u3", "tok-used"),
                ("u4", "tok-unknown"),
            ] {
                let resp = signup(
                    remote(),
                    HeaderMap::new(),
                    invites.clone(),
                    invite_signup(user, tok),
                )
                .await;
                out.push((resp.status(), body_string(resp).await));
            }
            out
        })
        .await;
        let expected = format!(r#"{{"error":"{INVITE_REFUSED}"}}"#);
        for (status, body) in bodies {
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(body, expected);
        }
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn invite_signup_refuses_a_password() {
        let invites = fresh_invites();
        let resp = signup(
            loopback(),
            HeaderMap::new(),
            invites.clone(),
            Json(SignupRequest {
                username: "ivy".into(),
                password: Some("password1".into()),
                invite: Some("tok".into()),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn signup_status_names_only_the_inviter_for_an_open_invite() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("invite-status");
        let cleanup = db_path.clone();
        let (open, bad) = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "root-admin", "password1", "admin");
            seed_invite(&conn, "tok-status", 1, in_an_hour());
            drop(conn);
            let open = invite_status(
                remote(),
                HeaderMap::new(),
                invites.clone(),
                Json(InviteStatusRequest {
                    invite: "tok-status".into(),
                }),
            )
            .await;
            let bad = invite_status(
                remote(),
                HeaderMap::new(),
                invites.clone(),
                Json(InviteStatusRequest {
                    invite: "tok-nope".into(),
                }),
            )
            .await;
            (body_string(open).await, body_string(bad).await)
        })
        .await;
        assert_eq!(
            open,
            r#"{"allowed":true,"reason":"invite","inviter":"root-admin"}"#
        );
        assert_eq!(bad, r#"{"allowed":false,"reason":"invite_invalid"}"#);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn signup_refuses_control_and_lookalike_usernames_on_both_paths() {
        let invites = fresh_invites();
        for name in ["al ice", "al\u{7}ice", "\u{430}lice", "alice\u{200b}"] {
            for invite in [None, Some("tok".to_owned())] {
                let resp = signup(
                    loopback(),
                    HeaderMap::new(),
                    invites.clone(),
                    Json(SignupRequest {
                        username: name.into(),
                        password: invite.is_none().then(|| "password1".into()),
                        invite,
                    }),
                )
                .await;
                assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{name:?}");
            }
        }
    }

    #[tokio::test]
    async fn repeated_bad_invites_from_one_address_are_throttled() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("invite-throttle");
        let cleanup = db_path.clone();
        let statuses = db::with_db_path(db_path, async move {
            let peer = ConnectInfo(SocketAddr::from(([198, 51, 100, 77], 40000)));
            let mut out = Vec::new();
            for _ in 0..12 {
                let resp = invite_status(
                    peer,
                    HeaderMap::new(),
                    invites.clone(),
                    Json(InviteStatusRequest {
                        invite: "tok-guess".into(),
                    }),
                )
                .await;
                out.push(resp.status());
            }
            let signup_resp = signup(
                peer,
                HeaderMap::new(),
                invites.clone(),
                invite_signup("guesser", "tok-guess"),
            )
            .await;
            (out, signup_resp.status())
        })
        .await;
        let (status_codes, signup_status_code) = statuses;
        assert_eq!(status_codes[0], StatusCode::OK);
        assert_eq!(
            status_codes.last(),
            Some(&StatusCode::TOO_MANY_REQUESTS),
            "{status_codes:?}"
        );
        assert_eq!(signup_status_code, StatusCode::TOO_MANY_REQUESTS);
        std::fs::remove_file(cleanup).ok();
    }

    fn xff(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", v.parse().unwrap());
        h
    }

    #[tokio::test]
    async fn spoofed_forwarded_for_cannot_dodge_the_invite_throttle() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("invite-xff");
        let cleanup = db_path.clone();
        let last = db::with_db_path(db_path, async move {
            let peer = ConnectInfo(SocketAddr::from(([198, 51, 100, 88], 40000)));
            let mut last = StatusCode::OK;
            for i in 0..12 {
                last = invite_status(
                    peer,
                    xff(&format!("192.0.2.{i}")),
                    invites.clone(),
                    Json(InviteStatusRequest {
                        invite: "tok-spoof".into(),
                    }),
                )
                .await
                .status();
            }
            last
        })
        .await;
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn invite_failures_do_not_lock_out_password_signin() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("invite-vs-signin");
        let cleanup = db_path.clone();
        let (invite_last, signin_status) = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            seed_user(&conn, "nora", "password1", "member");
            drop(conn);
            let peer = ConnectInfo(SocketAddr::from(([198, 51, 100, 99], 40000)));
            let mut last = StatusCode::OK;
            for _ in 0..12 {
                last = invite_status(
                    peer,
                    HeaderMap::new(),
                    invites.clone(),
                    Json(InviteStatusRequest {
                        invite: "tok-bad".into(),
                    }),
                )
                .await
                .status();
            }
            let resp = signin(
                peer,
                HeaderMap::new(),
                Json(SigninRequest {
                    username: "nora".into(),
                    password: "password1".into(),
                }),
            )
            .await;
            (last, resp.status())
        })
        .await;
        assert_eq!(invite_last, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(signin_status, StatusCode::OK);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn unauthenticated_server_faults_return_a_fixed_error() {
        let invites = fresh_invites();
        let dir = tempfile::tempdir().unwrap();
        let unopenable = dir.path().to_path_buf();
        let resps = db::with_db_path(unopenable, async move {
            vec![
                signup_status().await,
                invite_status(
                    remote(),
                    HeaderMap::new(),
                    invites.clone(),
                    Json(InviteStatusRequest {
                        invite: "tok".into(),
                    }),
                )
                .await,
                signup(
                    remote(),
                    HeaderMap::new(),
                    invites.clone(),
                    invite_signup("olga", "tok"),
                )
                .await,
                signin(
                    remote(),
                    HeaderMap::new(),
                    Json(SigninRequest {
                        username: "olga".into(),
                        password: "password1".into(),
                    }),
                )
                .await,
            ]
        })
        .await;
        for resp in resps {
            assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let body = body_string(resp).await;
            assert!(body.contains("internal error (ref "), "{body}");
            assert!(
                !body.contains("db:") && !body.contains(dir.path().to_str().unwrap()),
                "{body}"
            );
        }
    }

    #[tokio::test]
    async fn rotating_addresses_inside_one_ipv6_64_share_a_bucket() {
        let invites = fresh_invites();
        let db_path = scratch_db_path("invite-v6");
        let cleanup = db_path.clone();
        let last = db::with_db_path(db_path, async move {
            let mut last = StatusCode::OK;
            for i in 0..12u16 {
                let ip = std::net::Ipv6Addr::new(0x2001, 0xdb8, 0x77, 0x1, i, 0, 0, 1);
                last = invite_status(
                    ConnectInfo(SocketAddr::from((ip, 40000))),
                    HeaderMap::new(),
                    invites.clone(),
                    Json(InviteStatusRequest {
                        invite: "tok-v6".into(),
                    }),
                )
                .await
                .status();
            }
            last
        })
        .await;
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
        std::fs::remove_file(cleanup).ok();
    }
}
