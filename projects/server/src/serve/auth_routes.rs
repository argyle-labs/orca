use auth::throttle::InviteThrottle;
use axum::{
    Extension, Json,
    extract::{ConnectInfo, Request},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::net::SocketAddr;
use std::sync::Arc;
use utoipa::ToSchema;

use crate::serve::middleware::{AuthIdentity, AuthKind, SESSION_COOKIE, TlsTransport, session_ttl};

pub const INSECURE_LOGIN_SETTING: &str = "auth.insecure_login_enabled";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginTransport {
    Loopback,
    Tls,
    PlainHttp,
}

impl LoginTransport {
    const fn of(tls: Option<&Extension<TlsTransport>>, peer: &SocketAddr) -> Self {
        if peer.ip().is_loopback() {
            Self::Loopback
        } else if tls.is_some() {
            Self::Tls
        } else {
            Self::PlainHttp
        }
    }

    const fn insecure(self) -> bool {
        matches!(self, Self::PlainHttp)
    }
}

fn insecure_logins_enabled(conn: &db::Conn) -> bool {
    db::settings::get(conn, INSECURE_LOGIN_SETTING)
        .ok()
        .flatten()
        .is_some_and(|v| v == "true")
}

fn login_transport(
    conn: &db::Conn,
    tls: Option<&Extension<TlsTransport>>,
    peer: &SocketAddr,
    insecure_ok: bool,
) -> Result<LoginTransport, Response> {
    let transport = LoginTransport::of(tls, peer);
    if transport.insecure() && !insecure_ok && !insecure_logins_enabled(conn) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "sign-in over plain http needs `insecure_ok: true` after the user accepts the warning",
        ));
    }
    Ok(transport)
}

const fn same_site() -> &'static str {
    "Lax"
}

const fn secure_attr() -> &'static str {
    ""
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct SignupRequest {
    pub username: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub invite: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct SigninRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub native: Option<NativeSigninParams>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub insecure_ok: bool,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct NativeSigninParams {
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
    #[serde(default)]
    pub code_challenge_method: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct NativeTokenRequest {
    pub code: String,
    pub code_verifier: String,
    pub redirect_uri: String,
    #[serde(default)]
    pub insecure_ok: bool,
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct NativeTokenOk {
    pub session_token: String,
    pub token_type: String,
    pub expires_at: String,
    pub client: String,
    pub client_verified: bool,
    pub client_label: String,
    pub insecure: bool,
    pub user_id: String,
    pub username: String,
    pub role: String,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive::orca_struct(serialize_only, no_schema, copy, verbatim)]
#[derive(ToSchema)]
pub struct ChangePasswordOk {
    pub ok: bool,
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct SessionOk {
    pub user_id: String,
    pub username: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provisioning: Option<InviteProvisioning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct InviteProvisioning {
    pub identity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passkey_setup_url: Option<String>,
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

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct SignupStatus {
    pub allowed: bool,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviter: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct InviteStatusRequest {
    pub invite: String,
}

const INVITE_REFUSED: &str = "this invite cannot be used; ask the person who sent it for a new one";

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct MeOk {
    pub user_id: String,
    pub username: String,
    pub role: String,
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
#[derive(ToSchema)]
pub struct AuthErrorResponse {
    pub error: String,
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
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

fn session_cookie_value(session_id: &str, ttl: std::time::Duration) -> String {
    format!(
        "{name}={sid}; Path=/; Max-Age={ttl}; HttpOnly;{sec} SameSite={ss}",
        name = SESSION_COOKIE,
        sid = session_id,
        ttl = ttl.as_secs(),
        sec = secure_attr(),
        ss = same_site(),
    )
}

fn clear_cookie_value() -> String {
    format!(
        "{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly;{sec} SameSite={ss}",
        sec = secure_attr(),
        ss = same_site()
    )
}

pub(crate) fn throttled_response(retry_after_secs: u64) -> Response {
    too_many_requests("too many signin attempts", retry_after_secs)
}

pub(crate) fn too_many_requests(msg: &str, retry_after_secs: u64) -> Response {
    let mut resp = err(StatusCode::TOO_MANY_REQUESTS, msg);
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
    drop(conn);
    Json(SignupStatus {
        allowed: false,
        reason: "closed".into(),
        inviter: None,
    })
    .into_response()
}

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
        &contract::refusal::internal_error(subject, &format!("{e:#}")),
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
    drop(conn);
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
    tls: Option<Extension<TlsTransport>>,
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
        return signup_with_invite(peer, tls.as_ref(), &headers, &throttle, (username, invite))
            .await;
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

    let result = issue_session(
        &conn,
        SessionUser {
            user_id: &user_id,
            username,
            role,
        },
        LoginTransport::of(tls.as_ref(), &peer),
        None,
    );
    drop(conn);
    result
}

async fn signup_with_invite(
    peer: SocketAddr,
    tls: Option<&Extension<TlsTransport>>,
    headers: &HeaderMap,
    throttle: &InviteThrottle,
    (username, invite): (&str, &str),
) -> Response {
    let redeemed = {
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
        drop(conn);
        redeemed
    };
    let identity =
        contract::identity_provision::provision(&contract::identity_provision::ProvisionRequest {
            user_id: redeemed.user.id.clone(),
            username: redeemed.user.username.clone(),
            email: redeemed.email.clone(),
        })
        .await;
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.invite.redeem", e),
    };
    let result = issue_session(
        &conn,
        SessionUser {
            user_id: &redeemed.user.id,
            username: &redeemed.user.username,
            role: &redeemed.user.role,
        },
        match LoginTransport::of(tls, &peer) {
            LoginTransport::Loopback | LoginTransport::Tls => LoginTransport::Tls,
            LoginTransport::PlainHttp => LoginTransport::PlainHttp,
        },
        Some(InviteProvisioning::new(
            identity,
            redeemed.device_access.is_some(),
        )),
    );
    drop(conn);
    result
}

#[utoipa::path(
    post,
    path = "/api/auth/web/signin",
    operation_id = "authSignin",
    request_body = SigninRequest,
    responses(
        (status = 200, description = "Signed in. Browser: session cookie set. `native`: the `redirect` carrying a one-time code and the state. `client`: the body is a `NativeTokenOk` with a Bearer session bound to that client, and no cookie", body = SessionOk),
        (status = 400, description = "Native sign-in parameters refused", body = AuthErrorResponse),
        (status = 401, description = "Invalid credentials", body = AuthErrorResponse),
        (status = 403, description = "Plain-http sign-in is disabled", body = AuthErrorResponse),
        (status = 429, description = "Too many failed attempts", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn signin(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    tls: Option<Extension<TlsTransport>>,
    headers: HeaderMap,
    Json(req): Json<SigninRequest>,
) -> Response {
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.signin", e),
    };
    let (transport, native) = match signin_preflight(&conn, tls.as_ref(), &peer, &req) {
        Ok(checked) => checked,
        Err(refused) => return refused,
    };
    let ip = client_key(&conn, &peer, &headers);
    let row = match verified_user(&conn, &ip, &req) {
        Ok(row) => row,
        Err(refused) => return refused,
    };
    tracing::info!(ip = %ip, username = %row.username, user_id = %row.id, "signin ok");
    let user = SessionUser {
        user_id: &row.id,
        username: &row.username,
        role: &row.role,
    };
    if let Some(native) = native {
        return native_redirect(native, user, transport);
    }
    if let Some(client) = req.client.as_deref() {
        return issue_client_session(
            &conn,
            user,
            ClientSession {
                client,
                verified: false,
                insecure: transport.insecure(),
            },
        );
    }
    let result = issue_session(&conn, user, transport, None);
    drop(conn);
    result
}

fn signin_preflight(
    conn: &db::Conn,
    tls: Option<&Extension<TlsTransport>>,
    peer: &SocketAddr,
    req: &SigninRequest,
) -> Result<(LoginTransport, Option<auth::native_signin::NativeAuthorize>), Response> {
    let transport = login_transport(conn, tls, peer, req.insecure_ok)?;
    if req
        .client
        .as_deref()
        .is_some_and(|c| !auth::native_signin::valid_client(c))
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            &auth::native_signin::NativeSigninError::InvalidClient.to_string(),
        ));
    }
    let native = req
        .native
        .as_ref()
        .map(|n| native_authorize(conn, n))
        .transpose()
        .map_err(|e| err(StatusCode::BAD_REQUEST, &e.to_string()))?;
    Ok((transport, native))
}

fn verified_user(
    conn: &db::Conn,
    ip: &str,
    req: &SigninRequest,
) -> Result<identities::users::UserAuth, Response> {
    match auth::login::verify_credentials(conn, ip, &req.username, &req.password) {
        Ok(auth::login::VerifyOutcome::Verified(row)) => Ok(row),
        Ok(auth::login::VerifyOutcome::Throttled { retry_after_secs }) => {
            tracing::warn!(
                ip = %ip,
                username = %req.username,
                retry_after_secs,
                "signin throttled"
            );
            Err(throttled_response(retry_after_secs))
        }
        Ok(auth::login::VerifyOutcome::Invalid) => {
            tracing::warn!(
                ip = %ip,
                username = %req.username,
                "signin failed: invalid credentials"
            );
            Err(err(StatusCode::UNAUTHORIZED, "invalid credentials"))
        }
        Err(e) => Err(internal("auth.signin", e)),
    }
}

fn native_redirect(
    native: auth::native_signin::NativeAuthorize,
    user: SessionUser<'_>,
    transport: LoginTransport,
) -> Response {
    match native.issue_code(user.user_id, transport.insecure()) {
        Ok(location) => Json(SessionOk {
            user_id: user.user_id.to_owned(),
            username: user.username.to_owned(),
            role: user.role.to_owned(),
            provisioning: None,
            redirect: Some(location),
        })
        .into_response(),
        Err(e) => too_many_requests(&e.to_string(), 60),
    }
}

fn native_authorize(
    conn: &db::Conn,
    params: &NativeSigninParams,
) -> Result<auth::native_signin::NativeAuthorize, auth::native_signin::NativeSigninError> {
    auth::native_signin::NativeAuthorize::validate(
        &auth::native_signin::allowed_redirect_uris(conn),
        auth::native_signin::AuthorizeParams {
            redirect_uri: &params.redirect_uri,
            state: &params.state,
            code_challenge: &params.code_challenge,
            code_challenge_method: params.code_challenge_method.as_deref(),
            client: params.client.as_deref(),
        },
    )
}

pub const NATIVE_CLIENT_MARKER: &str = "native";

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
pub struct NativeSigninStartQuery {
    pub client: String,
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
    #[serde(default)]
    pub code_challenge_method: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
pub struct NativeSigninDecision {
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
    #[serde(default)]
    pub code_challenge_method: Option<String>,
    pub csrf: String,
    pub decision: String,
}

const ALLOW: &str = "allow";
const DENY: &str = "deny";
const MAX_DECISION_BYTES: usize = 4096;

fn html_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn hidden(name: &str, value: &str) -> String {
    format!(
        r#"<input type="hidden" name="{name}" value="{}">"#,
        html_escape(value)
    )
}

#[derive(Debug, Clone, Copy)]
struct Consent<'a> {
    native: &'a auth::native_signin::NativeAuthorize,
    params: &'a NativeSigninParams,
    username: &'a str,
    csrf: &'a str,
}

fn consent_page(c: Consent<'_>) -> String {
    let client = html_escape(c.native.client());
    let fields = [
        hidden("redirect_uri", &c.params.redirect_uri),
        hidden("state", &c.params.state),
        hidden("code_challenge", &c.params.code_challenge),
        hidden(
            "code_challenge_method",
            c.params.code_challenge_method.as_deref().unwrap_or("S256"),
        ),
        hidden("csrf", c.csrf),
    ]
    .concat();
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Sign in to {client}</title></head><body><h1>Sign in to {client} as {user}?</h1><p>{client} asks for a session as {user}. Allowing returns to <code>{redirect}</code>.</p><form method="post" action="{path}">{fields}<button type="submit" name="decision" value="{ALLOW}">Allow</button> <button type="submit" name="decision" value="{DENY}">Deny</button></form></body></html>"#,
        user = html_escape(c.username),
        redirect = html_escape(c.native.redirect_uri()),
        path = mesh::discovery::SIGNIN_PATH,
    )
}

fn session_of(req: &Request) -> Option<(String, String, String)> {
    match req.extensions().get::<AuthIdentity>().map(|i| &i.kind) {
        Some(AuthKind::Session {
            session_id,
            user_id,
            username,
        }) => Some((session_id.clone(), user_id.clone(), username.clone())),
        _ => None,
    }
}

fn redirect_to(location: String) -> Response {
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
    )
        .into_response()
}

#[utoipa::path(
    get,
    path = "/signin",
    operation_id = "authNativeSigninStart",
    params(
        ("client" = String, Query, description = "Always `native`; any other value serves the browser sign-in page"),
        ("redirect_uri" = String, Query, description = "A native redirect on the allowlist (`auth.native_redirect_uris`, default `keelhaven://signin`)"),
        ("state" = String, Query, description = "1-256 URL-unreserved characters, echoed back on the redirect"),
        ("code_challenge" = String, Query, description = "base64url SHA-256 of the PKCE verifier (43 characters)"),
        ("code_challenge_method" = Option<String>, Query, description = "`S256`, the only supported method"),
    ),
    responses(
        (status = 200, description = "Signed in by session cookie: a confirmation page, \"Sign in to <client> as <user>?\", naming the client and `redirect_uri`, whose Allow and Deny buttons post to `POST /signin`. No code is ever issued by this GET. Without a session: the sign-in page, which signs in through `POST /api/auth/web/signin` with these parameters as `native` and follows the returned `redirect`"),
        (status = 400, description = "Native sign-in parameters refused; nothing is redirected", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub fn native_signin_start(req: &Request) -> Option<Response> {
    let axum::extract::Query(query) =
        axum::extract::Query::<NativeSigninStartQuery>::try_from_uri(req.uri()).ok()?;
    if query.client != NATIVE_CLIENT_MARKER {
        return None;
    }
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return Some(internal("auth.native_signin_start", e)),
    };
    let params = NativeSigninParams {
        redirect_uri: query.redirect_uri,
        state: query.state,
        code_challenge: query.code_challenge,
        code_challenge_method: query.code_challenge_method,
        client: None,
    };
    let native = match native_authorize(&conn, &params) {
        Ok(native) => native,
        Err(e) => return Some(err(StatusCode::BAD_REQUEST, &e.to_string())),
    };
    drop(conn);
    let (session_id, _, username) = session_of(req)?;
    let csrf = native.consent_token(&session_id);
    let page = consent_page(Consent {
        native: &native,
        params: &params,
        username: &username,
        csrf: &csrf,
    });
    let mut resp = (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        page,
    )
        .into_response();
    resp.extensions_mut()
        .insert(crate::serve::middleware::CspAdditions(vec![(
            "form-action",
            format!("{}:", native.redirect_scheme()),
        )]));
    Some(resp)
}

fn same_origin_post(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| matches!(v, "same-origin" | "none"))
}

#[utoipa::path(
    post,
    path = "/signin",
    operation_id = "authNativeSigninDecide",
    responses(
        (status = 303, description = "`decision=allow`: `Location` is `redirect_uri` with a one-time `code` and the `state`; redeem it at `POST /api/auth/native/token` with the PKCE verifier within one minute. `decision=deny`: `Location` is `redirect_uri` with `error=access_denied` and the `state`"),
        (status = 400, description = "Native sign-in parameters or decision refused; nothing is redirected", body = AuthErrorResponse),
        (status = 403, description = "No session, a `Sec-Fetch-Site` other than `same-origin` or `none`, or a CSRF token not minted for this session and these parameters", body = AuthErrorResponse),
        (status = 429, description = "Too many pending sign-in codes", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn native_signin_decide(req: Request) -> Response {
    use axum::extract::FromRequest as _;
    if !same_origin_post(req.headers()) {
        return err(
            StatusCode::FORBIDDEN,
            "the sign-in decision must come from this server's own page",
        );
    }
    let Some((session_id, user_id, _)) = session_of(&req) else {
        return err(
            StatusCode::FORBIDDEN,
            "sign in before allowing a native client",
        );
    };
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().copied();
    let tls = req
        .extensions()
        .get::<TlsTransport>()
        .copied()
        .map(Extension);
    let req =
        req.map(|b| axum::body::Body::new(http_body_util::Limited::new(b, MAX_DECISION_BYTES)));
    let Ok(axum::Form(form)) = axum::Form::<NativeSigninDecision>::from_request(req, &()).await
    else {
        return err(StatusCode::BAD_REQUEST, "the sign-in decision is malformed");
    };
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.native_signin_decide", e),
    };
    let params = NativeSigninParams {
        redirect_uri: form.redirect_uri,
        state: form.state,
        code_challenge: form.code_challenge,
        code_challenge_method: form.code_challenge_method,
        client: None,
    };
    let native = match native_authorize(&conn, &params) {
        Ok(native) => native,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    drop(conn);
    if !native.consent_matches(&session_id, &form.csrf) {
        return err(
            StatusCode::FORBIDDEN,
            "the sign-in confirmation expired or belongs to another session; start again",
        );
    }
    match form.decision.as_str() {
        DENY => redirect_to(native.denied_location()),
        ALLOW => {
            let insecure =
                peer.is_some_and(|ConnectInfo(p)| LoginTransport::of(tls.as_ref(), &p).insecure());
            match native.issue_code(&user_id, insecure) {
                Ok(location) => redirect_to(location),
                Err(e) => too_many_requests(&e.to_string(), 60),
            }
        }
        _ => err(
            StatusCode::BAD_REQUEST,
            "decision must be `allow` or `deny`",
        ),
    }
}

static NATIVE_TOKEN_FAILURES: std::sync::LazyLock<InviteThrottle> =
    std::sync::LazyLock::new(InviteThrottle::default);

#[utoipa::path(
    post,
    path = "/api/auth/native/token",
    operation_id = "authNativeToken",
    request_body = NativeTokenRequest,
    responses(
        (status = 200, description = "A session bound to the native client; send it as `Authorization: Bearer <session_token>`", body = NativeTokenOk),
        (status = 400, description = "Unknown, expired or reused code, or a verifier that does not match", body = AuthErrorResponse),
        (status = 429, description = "Too many failed exchanges", body = AuthErrorResponse),
    ),
    tag = "auth"
)]
pub async fn native_token(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    tls: Option<Extension<TlsTransport>>,
    headers: HeaderMap,
    Json(req): Json<NativeTokenRequest>,
) -> Response {
    let conn = match db::open_default() {
        Ok(c) => c,
        Err(e) => return internal("auth.native_token", e),
    };
    let transport = match login_transport(&conn, tls.as_ref(), &peer, req.insecure_ok) {
        Ok(t) => t,
        Err(refused) => return refused,
    };
    let grant = match auth::native_signin::redeem(&req.code, &req.code_verifier, &req.redirect_uri)
    {
        Ok(grant) => grant,
        Err(e) => {
            let key = client_key(&conn, &peer, &headers);
            if let Some(throttled) = invite_failure(&NATIVE_TOKEN_FAILURES, &key) {
                return throttled;
            }
            return err(StatusCode::BAD_REQUEST, &e.to_string());
        }
    };
    let Ok(Some(user)) = identities::users::find_by_id(&conn, &grant.user_id) else {
        return err(StatusCode::BAD_REQUEST, "user no longer exists");
    };
    let result = issue_client_session(
        &conn,
        SessionUser {
            user_id: &user.id,
            username: &user.username,
            role: &user.role,
        },
        ClientSession {
            client: &grant.client,
            verified: true,
            insecure: grant.insecure || transport.insecure(),
        },
    );
    drop(conn);
    result
}

#[derive(Debug, Clone, Copy)]
struct ClientSession<'a> {
    client: &'a str,
    verified: bool,
    insecure: bool,
}

fn client_label(client: &str, verified: bool) -> String {
    if verified {
        client.to_owned()
    } else {
        format!("{client} (unverified)")
    }
}

fn issue_client_session(conn: &db::Conn, user: SessionUser<'_>, cs: ClientSession<'_>) -> Response {
    let ClientSession {
        client,
        verified,
        insecure,
    } = cs;
    let sid = new_session_id();
    let now = utils::time::now();
    let expires_at = now.plus(session_ttl(insecure)).to_rfc3339();
    if let Err(e) = auth::sessions::insert_for_client(
        conn,
        &auth::sessions::NewSession {
            id: &sid,
            user_id: user.user_id,
            client: Some(client),
            client_verified: verified,
            insecure,
            now: &now.to_rfc3339(),
            expires_at: &expires_at,
        },
    ) {
        return internal("auth.client_session", e);
    }
    tracing::info!(user_id = %user.user_id, client = %client, "client session issued");
    Json(NativeTokenOk {
        session_token: sid,
        token_type: "Bearer".into(),
        expires_at,
        client: client.to_owned(),
        client_verified: verified,
        client_label: client_label(client, verified),
        insecure,
        user_id: user.user_id.to_owned(),
        username: user.username.to_owned(),
        role: user.role.to_owned(),
    })
    .into_response()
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
    transport: LoginTransport,
    provisioning: Option<InviteProvisioning>,
) -> Response {
    let SessionUser {
        user_id,
        username,
        role,
    } = user;
    let sid = new_session_id();
    let now = utils::time::now();
    let ttl = session_ttl(transport.insecure());
    let exp = now.plus(ttl);
    if let Err(e) = auth::sessions::insert_for_client(
        conn,
        &auth::sessions::NewSession {
            id: &sid,
            user_id,
            client: None,
            client_verified: false,
            insecure: transport.insecure(),
            now: &now.to_rfc3339(),
            expires_at: &exp.to_rfc3339(),
        },
    ) {
        return internal("auth.session", e);
    }
    if transport == LoginTransport::Loopback {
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
        redirect: None,
    });
    let mut resp = body.into_response();
    let cookie_str = session_cookie_value(&sid, ttl);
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
    use crate::serve::middleware::{INSECURE_SESSION_TTL, SESSION_TTL};
    use axum::http::StatusCode;

    fn fresh_invites() -> Extension<Arc<InviteThrottle>> {
        Extension(Arc::new(InviteThrottle::default()))
    }

    #[test]
    fn new_id_is_valid() {
        let id = new_id();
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
        let v = session_cookie_value("mysessionid", SESSION_TTL);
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
    fn cookie_attributes_are_fixed() {
        assert_eq!(same_site(), "Lax");
        assert_eq!(secure_attr(), "");
    }

    fn test_conn() -> (tempfile::TempDir, db::pool::PooledConnection) {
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
            redirect: None,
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

    async fn assert_session_issued(resp: Response, username: &str, role: &str) {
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
        assert!(
            body.contains(&format!(r#""username":"{username}""#)),
            "body={body}"
        );
        assert!(body.contains(&format!(r#""role":"{role}""#)), "body={body}");
    }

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
        let v = session_cookie_value("sid123", SESSION_TTL);
        assert!(
            v.contains(&format!("Max-Age={}", SESSION_TTL.as_secs())),
            "v={v}"
        );
        assert!(v.starts_with(&format!("{SESSION_COOKIE}=sid123;")), "v={v}");
    }

    #[test]
    fn cookie_values_parse_as_header_values() {
        session_cookie_value("abc", SESSION_TTL)
            .parse::<header::HeaderValue>()
            .expect("session cookie parses");
        clear_cookie_value()
            .parse::<header::HeaderValue>()
            .expect("clear cookie parses");
    }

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
            TLS,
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
            TLS,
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
            TLS,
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

    const TLS: Option<Extension<TlsTransport>> = Some(Extension(TlsTransport));

    fn remote() -> ConnectInfo<SocketAddr> {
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
            seed_user(&db::open_default().unwrap(), "alice", "password1", "admin");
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
            seed_user(&db::open_default().unwrap(), "alice", "password1", "admin");
            db::feature_flags::set(
                &db::open_default().unwrap(),
                "auth.public_signup_enabled",
                true,
            )
            .unwrap();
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
                TLS,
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
        assert_session_issued(resp, "alice", "admin").await;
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
            db::feature_flags::set(&conn, "auth.public_signup_enabled", true).unwrap();
            drop(conn);
            signup(
                remote(),
                TLS,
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
                TLS,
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
                TLS,
                HeaderMap::new(),
                Json(SigninRequest {
                    username: "ghost".into(),
                    password: "password1".into(),
                    native: None,
                    client: None,
                    insecure_ok: false,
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
                TLS,
                HeaderMap::new(),
                Json(SigninRequest {
                    username: "carol".into(),
                    password: "password1".into(),
                    native: None,
                    client: None,
                    insecure_ok: false,
                }),
            )
            .await
        })
        .await;
        assert_session_issued(resp, "carol", "member").await;
        std::fs::remove_file(cleanup).ok();
    }

    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
    struct TokenBody {
        session_token: String,
    }

    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
    struct RedirectBody {
        redirect: String,
    }

    fn client_signin(
        client: Option<&str>,
        native: Option<NativeSigninParams>,
    ) -> Json<SigninRequest> {
        Json(SigninRequest {
            username: "carol".into(),
            password: "password1".into(),
            native,
            client: client.map(str::to_owned),
            insecure_ok: false,
        })
    }

    #[tokio::test]
    async fn signin_with_a_client_returns_a_bearer_session_for_that_client() {
        let db_path = scratch_db_path("signin-client");
        let cleanup = db_path.clone();
        let (status, cookie, row) = db::with_db_path(db_path, async move {
            seed_user(&db::open_default().unwrap(), "carol", "password1", "member");
            let resp = signin(
                remote(),
                TLS,
                HeaderMap::new(),
                client_signin(Some("Keelhaven"), None),
            )
            .await;
            let status = resp.status();
            let cookie = resp.headers().get(header::SET_COOKIE).is_some();
            let body: TokenBody = serde_json::from_str(&body_string(resp).await).unwrap();
            let token = body.session_token;
            (
                status,
                cookie,
                auth::sessions::find_active(&db::open_default().unwrap(), &token).unwrap(),
            )
        })
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!cookie, "a client session is never a cookie");
        assert_eq!(row.unwrap().client.as_deref(), Some("Keelhaven"));
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn native_signin_redirects_with_a_code_that_exchanges_once() {
        let db_path = scratch_db_path("signin-native");
        let cleanup = db_path.clone();
        let (redirect, first, second) = db::with_db_path(db_path, async move {
            seed_user(&db::open_default().unwrap(), "carol", "password1", "member");
            let native = NativeSigninParams {
                redirect_uri: auth::native_signin::DEFAULT_REDIRECT_URI.into(),
                state: "st8".into(),
                code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
                code_challenge_method: Some("S256".into()),
                client: None,
            };
            let resp = signin(
                remote(),
                TLS,
                HeaderMap::new(),
                client_signin(None, Some(native)),
            )
            .await;
            let body: RedirectBody = serde_json::from_str(&body_string(resp).await).unwrap();
            let redirect = body.redirect;
            let code = redirect
                .split_once("code=")
                .and_then(|(_, r)| r.split('&').next())
                .unwrap()
                .to_owned();
            let exchange = || {
                Json(NativeTokenRequest {
                    code: code.clone(),
                    code_verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into(),
                    redirect_uri: auth::native_signin::DEFAULT_REDIRECT_URI.into(),
                    insecure_ok: false,
                })
            };
            let first = native_token(remote(), TLS, HeaderMap::new(), exchange()).await;
            let second = native_token(remote(), TLS, HeaderMap::new(), exchange()).await;
            (redirect, first.status(), second.status())
        })
        .await;
        assert!(
            redirect.starts_with("keelhaven://signin?code="),
            "{redirect}"
        );
        assert!(redirect.ends_with("&state=st8"), "{redirect}");
        assert_eq!(first, StatusCode::OK);
        assert_eq!(second, StatusCode::BAD_REQUEST);
        std::fs::remove_file(cleanup).ok();
    }

    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const KEELHAVEN: &str = "keelhaven%3A%2F%2Fsignin";

    fn with_session(mut req: Request, user_id: Option<&str>) -> Request {
        req.extensions_mut().insert(remote());
        req.extensions_mut().insert(TlsTransport);
        if let Some(user_id) = user_id {
            req.extensions_mut().insert(AuthIdentity {
                kind: AuthKind::Session {
                    session_id: "s1".into(),
                    user_id: user_id.into(),
                    username: "carol".into(),
                },
                role: "member".into(),
                can_mutate: true,
            });
        }
        req
    }

    fn start_request(query: &str, user_id: Option<&str>) -> Request {
        with_session(
            Request::builder()
                .uri(format!("/signin?{query}"))
                .body(axum::body::Body::empty())
                .unwrap(),
            user_id,
        )
    }

    fn decide_request(form: &str, fetch_site: Option<&str>, user_id: Option<&str>) -> Request {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/signin")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(site) = fetch_site {
            builder = builder.header("sec-fetch-site", site);
        }
        with_session(
            builder
                .body(axum::body::Body::from(form.to_owned()))
                .unwrap(),
            user_id,
        )
    }

    fn native_query(redirect_uri: &str) -> String {
        format!(
            "client=native&code_challenge={CHALLENGE}&code_challenge_method=S256&state=st8&redirect_uri={redirect_uri}"
        )
    }

    fn decision(csrf: &str, decision: &str) -> String {
        format!(
            "redirect_uri={KEELHAVEN}&state=st8&code_challenge={CHALLENGE}&code_challenge_method=S256&csrf={csrf}&decision={decision}"
        )
    }

    async fn consent_csrf(user_id: &str) -> String {
        let page =
            native_signin_start(&start_request(&native_query(KEELHAVEN), Some(user_id))).unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let html = body_string(page).await;
        assert!(html.contains("Sign in to Keelhaven as carol?"), "{html}");
        assert!(html.contains("keelhaven://signin"), "{html}");
        assert!(
            !html.contains("code="),
            "a GET never carries a code: {html}"
        );
        html.split_once(r#"name="csrf" value=""#)
            .and_then(|(_, rest)| rest.split('"').next())
            .unwrap()
            .to_owned()
    }

    #[tokio::test]
    async fn a_get_never_issues_a_code_and_only_an_allowed_post_does() {
        let db_path = scratch_db_path("signin-consent");
        let cleanup = db_path.clone();
        let (allowed, denied, exchanged) = db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let user = seed_user(&conn, "carol", "password1", "member");
            drop(conn);
            let csrf = consent_csrf(&user).await;
            let denied = native_signin_decide(decide_request(
                &decision(&csrf, "deny"),
                Some("same-origin"),
                Some(&user),
            ))
            .await;
            assert_eq!(denied.status(), StatusCode::SEE_OTHER);
            let denied = denied.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .to_owned();
            let allowed = native_signin_decide(decide_request(
                &decision(&csrf, "allow"),
                Some("same-origin"),
                Some(&user),
            ))
            .await;
            assert_eq!(allowed.status(), StatusCode::SEE_OTHER);
            let allowed = allowed.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .to_owned();
            let code = allowed
                .split_once("code=")
                .and_then(|(_, r)| r.split('&').next())
                .unwrap()
                .to_owned();
            let exchanged = native_token(
                remote(),
                TLS,
                HeaderMap::new(),
                Json(NativeTokenRequest {
                    code,
                    code_verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into(),
                    redirect_uri: auth::native_signin::DEFAULT_REDIRECT_URI.into(),
                    insecure_ok: false,
                }),
            )
            .await
            .status();
            (allowed, denied, exchanged)
        })
        .await;
        assert!(allowed.starts_with("keelhaven://signin?code="), "{allowed}");
        assert!(allowed.ends_with("&state=st8"), "{allowed}");
        assert_eq!(denied, "keelhaven://signin?error=access_denied&state=st8");
        assert_eq!(exchanged, StatusCode::OK);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn a_decision_without_a_valid_csrf_token_or_from_another_site_is_refused() {
        let db_path = scratch_db_path("signin-consent-refuse");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let user = seed_user(&conn, "carol", "password1", "member");
            drop(conn);
            let csrf = consent_csrf(&user).await;
            let refused = |form: String, site: Option<&'static str>, who: Option<String>| async move {
                native_signin_decide(decide_request(&form, site, who.as_deref()))
                    .await
                    .status()
            };
            let me = || Some(user.clone());
            assert_eq!(
                refused(decision("", "allow"), Some("same-origin"), me()).await,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                refused(decision(&"0".repeat(64), "allow"), Some("same-origin"), me()).await,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                refused(decision(&csrf, "allow"), Some("cross-site"), me()).await,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                refused(decision(&csrf, "allow"), None, me()).await,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                refused(decision(&csrf, "allow"), Some("same-origin"), None).await,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                refused(
                    decision(&csrf, "allow").replace("state=st8", "state=other"),
                    Some("same-origin"),
                    me()
                )
                .await,
                StatusCode::FORBIDDEN
            );
        })
        .await;
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn native_signin_start_refuses_bad_params_and_serves_the_page_otherwise() {
        let db_path = scratch_db_path("signin-start-refuse");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let refused = native_signin_start(&start_request(
                &native_query("https%3A%2F%2Fevil.example%2Fcb"),
                Some("u1"),
            ))
            .unwrap();
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
            let unlisted = native_signin_start(&start_request(
                &native_query("other%3A%2F%2Fsignin"),
                Some("u1"),
            ))
            .unwrap();
            assert_eq!(unlisted.status(), StatusCode::BAD_REQUEST);
            assert!(
                native_signin_start(&start_request(&native_query(KEELHAVEN), None)).is_none(),
                "no session: the sign-in page"
            );
            assert!(native_signin_start(&start_request("", Some("u1"))).is_none());
            assert!(
                native_signin_start(&start_request(
                    &native_query(KEELHAVEN).replace("client=native", "client=web"),
                    Some("u1")
                ))
                .is_none()
            );
        })
        .await;
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn plain_http_signin_needs_consent_and_gets_a_short_flagged_session() {
        let db_path = scratch_db_path("signin-plain");
        let cleanup = db_path.clone();
        let (refused, consented, row, by_setting) = db::with_db_path(db_path, async move {
            seed_user(&db::open_default().unwrap(), "carol", "password1", "member");
            let refused = signin(
                remote(),
                None,
                HeaderMap::new(),
                client_signin(Some("Keelhaven"), None),
            )
            .await
            .status();
            let mut req = client_signin(Some("Keelhaven"), None);
            req.insecure_ok = true;
            let resp = signin(remote(), None, HeaderMap::new(), req).await;
            let consented = resp.status();
            let body: TokenBody = serde_json::from_str(&body_string(resp).await).unwrap();
            let row =
                auth::sessions::find_active(&db::open_default().unwrap(), &body.session_token)
                    .unwrap()
                    .unwrap();
            db::settings::set(&db::open_default().unwrap(), INSECURE_LOGIN_SETTING, "true")
                .unwrap();
            let by_setting =
                signin(remote(), None, HeaderMap::new(), client_signin(None, None)).await;
            let cookie = by_setting
                .headers()
                .get(header::SET_COOKIE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            (refused, consented, row, (by_setting.status(), cookie))
        })
        .await;
        assert_eq!(refused, StatusCode::FORBIDDEN);
        assert_eq!(consented, StatusCode::OK);
        assert!(row.flags.insecure);
        let expires = utils::time::Timestamp::parse_rfc3339(&row.expires_at).unwrap();
        assert!(expires <= utils::time::now().plus(INSECURE_SESSION_TTL));
        assert_eq!(by_setting.0, StatusCode::OK);
        assert!(
            by_setting
                .1
                .contains(&format!("Max-Age={}", INSECURE_SESSION_TTL.as_secs())),
            "{}",
            by_setting.1
        );
        std::fs::remove_file(cleanup).ok();
    }

    #[test]
    fn an_unverified_client_is_labelled_so() {
        assert_eq!(client_label("Keelhaven", true), "Keelhaven");
        assert_eq!(client_label("Keelhaven", false), "Keelhaven (unverified)");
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
                LoginTransport::Tls,
                None,
            );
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
            drop(conn);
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
        let db_path = scratch_db_path("signout-revoke");
        let cleanup = db_path.clone();
        let still_active = db::with_db_path(db_path, async move {
            let uid = seed_user(&db::open_default().unwrap(), "gina", "password1", "member");
            let sid = new_session_id();
            let now = utils::time::now();
            let exp = now.plus(SESSION_TTL);
            auth::sessions::insert(
                &db::open_default().unwrap(),
                &sid,
                &uid,
                &now.to_rfc3339(),
                &exp.to_rfc3339(),
            )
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
            auth::sessions::find_active(&db::open_default().unwrap(), &sid)
                .unwrap()
                .is_some()
        })
        .await;
        assert!(!still_active, "signout must revoke the session row");
        std::fs::remove_file(cleanup).ok();
    }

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
                TLS,
                HeaderMap::new(),
                invites.clone(),
                invite_signup("hank", "tok-ok"),
            )
            .await;
            let conn = db::open_default().unwrap();
            let row = identities::users::find_auth_by_username(&conn, "hank")
                .unwrap()
                .unwrap();
            drop(conn);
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
                    TLS,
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
                    TLS,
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
            TLS,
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
                    TLS,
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
                TLS,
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
                TLS,
                HeaderMap::new(),
                Json(SigninRequest {
                    username: "nora".into(),
                    password: "password1".into(),
                    native: None,
                    client: None,
                    insecure_ok: false,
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
                    TLS,
                    HeaderMap::new(),
                    invites.clone(),
                    invite_signup("olga", "tok"),
                )
                .await,
                signin(
                    remote(),
                    TLS,
                    HeaderMap::new(),
                    Json(SigninRequest {
                        username: "olga".into(),
                        password: "password1".into(),
                        native: None,
                        client: None,
                        insecure_ok: false,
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
