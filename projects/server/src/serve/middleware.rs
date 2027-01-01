use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderValue, StatusCode, header::HeaderName},
    middleware::Next,
    response::{IntoResponse, Response},
};
use http_body_util::BodyExt;
use tracing::Instrument;
use utils::json::UpstreamJson;
#[cfg(test)]
use utils::sync::LockExt;

pub const CORRELATION_ID_HEADER: &str = "x-correlation-id";

#[derive(Debug, Clone)]
pub struct CorrelationId(pub String);

const SKIP_BODY_PREFIXES: &[&str] = &["/docs.json", "/api/specs"];

const SKIP_LOG_PREFIXES: &[&str] = &["/api/health", "/assets/", "/favicon"];

fn skip_body(path: &str) -> bool {
    SKIP_BODY_PREFIXES.iter().any(|p| path.starts_with(p))
}

fn skip_log(path: &str) -> bool {
    SKIP_LOG_PREFIXES.iter().any(|p| path.starts_with(p))
}

fn new_correlation_id() -> String {
    utils::id::new()
}

pub async fn log_requests(req: Request, next: Next) -> Response {
    let cid = req
        .headers()
        .get(CORRELATION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map_or_else(new_correlation_id, String::from);

    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    let at_trace = tracing::enabled!(tracing::Level::TRACE);
    let no_body = skip_body(&path);
    let no_log = skip_log(&path);

    let mut req = if at_trace && !no_log {
        let (parts, body) = req.into_parts();
        let bytes = collect_body(body).await;
        if no_body {
            tracing::trace!(
                correlation_id = %cid,
                method = %method,
                path = %path,
                "→ request"
            );
        } else {
            tracing::trace!(
                correlation_id = %cid,
                method = %method,
                path = %path,
                body = %format_body(&bytes),
                "→ request"
            );
        }
        Request::from_parts(parts, Body::from(bytes))
    } else {
        if !no_log {
            tracing::debug!(correlation_id = %cid, method = %method, path = %path, "→ request");
        }
        req
    };

    req.extensions_mut().insert(CorrelationId(cid.clone()));

    let span = tracing::info_span!("request", correlation_id = %cid);
    let started = std::time::Instant::now();
    let response = next.run(req).instrument(span).await;
    utils::latency::record(utils::latency::Probe::Request, started.elapsed());
    let status = response.status().as_u16();

    let (mut parts, body) = response.into_parts();
    if let Ok(val) = HeaderValue::from_str(&cid) {
        parts
            .headers
            .insert(HeaderName::from_static(CORRELATION_ID_HEADER), val);
    }

    if at_trace && !no_log {
        let bytes = collect_body(body).await;
        if no_body {
            tracing::trace!(
                correlation_id = %cid,
                status = %status,
                "← response (body omitted)"
            );
        } else {
            tracing::trace!(
                correlation_id = %cid,
                status = %status,
                body = %format_body(&bytes),
                "← response"
            );
        }
        Response::from_parts(parts, Body::from(bytes))
    } else {
        if !no_log {
            tracing::debug!(correlation_id = %cid, status = %status, "← response");
        }
        Response::from_parts(parts, body)
    }
}

async fn collect_body(body: Body) -> Bytes {
    body.collect()
        .await
        .map(http_body_util::Collected::to_bytes)
        .unwrap_or_default()
}

fn truncated(s: &str, max: usize) -> &str {
    s.get(..s.floor_char_boundary(max)).unwrap_or(s)
}

fn format_body(bytes: &Bytes) -> String {
    const MAX_RAW: usize = 4096;
    if bytes.is_empty() {
        return String::new();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        if let Ok(val) = serde_json::from_str::<UpstreamJson>(s) {
            let compact = serde_json::to_string(&val).unwrap_or_else(|_| s.to_owned());
            if compact.len() > MAX_RAW {
                return format!("{}…[{} bytes]", truncated(&compact, MAX_RAW), bytes.len());
            }
            return compact;
        }
        if s.len() > MAX_RAW {
            return format!("{}…[{} bytes total]", truncated(s, MAX_RAW), bytes.len());
        }
        return s.to_owned();
    }
    format!("[{} bytes binary]", bytes.len())
}

#[derive(Clone, Debug)]
pub struct AuthIdentity {
    pub kind: AuthKind,
    pub role: String,
    pub can_mutate: bool,
}

#[derive(Clone)]
pub enum AuthKind {
    Token {
        id: String,
        name: String,
        user_id: Option<String>,
    },
    Session {
        session_id: String,
        user_id: String,
        username: String,
    },
}

impl std::fmt::Debug for AuthKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Token { id, name, user_id } => f
                .debug_struct("Token")
                .field("id", id)
                .field("name", name)
                .field("user_id", user_id)
                .finish(),
            Self::Session {
                user_id, username, ..
            } => f
                .debug_struct("Session")
                .field("session_id", &"<redacted>")
                .field("user_id", user_id)
                .field("username", username)
                .finish(),
        }
    }
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct CspAdditions(pub Vec<(&'static str, String)>);

#[derive(Debug, Clone)]
pub struct CspPolicies {
    pub default: std::sync::Arc<str>,
    pub docs: std::sync::Arc<str>,
    pub relax: std::sync::Arc<system_lifecycle::csp::Relaxations>,
}

fn compose_with(add: &CspAdditions, relax: &system_lifecycle::csp::Relaxations) -> String {
    let mut grouped: Vec<(&str, Vec<&str>)> = Vec::new();
    for (d, s) in &add.0 {
        match grouped.iter_mut().find(|(k, _)| k == d) {
            Some((_, v)) => v.push(s),
            None => grouped.push((d, vec![s])),
        }
    }
    let extra: Vec<(&str, &[&str])> = grouped.iter().map(|(d, v)| (*d, v.as_slice())).collect();
    system_lifecycle::csp::compose(&extra, relax)
}

pub async fn security_headers(
    axum::extract::State(csp): axum::extract::State<CspPolicies>,
    req: Request,
    next: Next,
) -> Response {
    let is_docs = req.uri().path() == "/docs";
    let mut resp = next.run(req).await;
    let policy = match resp.extensions().get::<CspAdditions>() {
        Some(add) => compose_with(add, &csp.relax),
        None if is_docs => csp.docs.to_string(),
        None => csp.default.to_string(),
    };
    let value = HeaderValue::from_str(&policy)
        .or_else(|e| {
            tracing::warn!("csp: composed policy is not a valid header ({e}); using strict policy");
            HeaderValue::from_str(&system_lifecycle::csp::strict())
        })
        .unwrap_or_else(|_| HeaderValue::from_static("default-src 'none'"));
    let h = resp.headers_mut();
    h.insert(axum::http::header::CONTENT_SECURITY_POLICY, value);
    h.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        axum::http::header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

pub use auth::signin::{INSECURE_SESSION_TTL, SESSION_COOKIE, SESSION_TTL, session_ttl};
pub use contract::transport::TlsTransport;

const OPTIONAL_AUTH_PATHS: &[&str] = &["/api/discovery", "/signin"];

const OPTIONAL_AUTH_REQUESTS: &[(&str, &str)] = &[
    ("POST", "/v1/sessions"),
    ("DELETE", "/v1/sessions/current"),
    ("GET", "/v1/signup"),
    ("POST", "/v1/users"),
];

fn optional_auth(method: &axum::http::Method, path: &str) -> bool {
    OPTIONAL_AUTH_PATHS.contains(&path)
        || OPTIONAL_AUTH_REQUESTS
            .iter()
            .any(|(verb, open)| *open == path && method.as_str() == *verb)
}

fn declared_auth(path: &str) -> Option<RouteAuth> {
    dispatch::routes::declared(path).map(|entry| entry.auth)
}

fn is_open_path(path: &str) -> bool {
    declared_auth(path) == Some(RouteAuth::Public)
}

fn is_api_path(path: &str) -> bool {
    path.starts_with("/api/")
        || path.starts_with("/v1/")
        || declared_auth(path).is_some_and(|auth| auth != RouteAuth::Public)
}

use dispatch::routes::RouteAuth;
use utils::hash::sha256_hex;

fn extract_cookie<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    for hv in req.headers().get_all(axum::http::header::COOKIE) {
        let Ok(header) = hv.to_str() else { continue };
        for kv in header.split(';') {
            let kv = kv.trim();
            if let Some((k, v)) = kv.split_once('=')
                && k == name
            {
                return Some(v);
            }
        }
    }
    None
}

#[derive(Clone)]
struct ResolvedCredential {
    ident: AuthIdentity,
    caller: Option<contract::CallerIdentity>,
    expires_at: Option<utils::time::Timestamp>,
    session: SessionTraits,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SessionTraits {
    client_bound: bool,
    insecure: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionCarrier {
    Cookie,
    Bearer,
}

impl ResolvedCredential {
    fn expired(&self, now: utils::time::Timestamp) -> bool {
        self.expires_at.is_some_and(|when| now >= when)
    }
}

#[derive(Clone)]
struct CachedCredential {
    generation: i64,
    resolved: ResolvedCredential,
}

const CREDENTIAL_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30);
const TOUCH_INTERVAL: std::time::Duration = std::time::Duration::from_mins(1);

static CREDENTIALS: std::sync::LazyLock<moka::sync::Cache<String, CachedCredential>> =
    std::sync::LazyLock::new(|| {
        moka::sync::Cache::builder()
            .max_capacity(10_000)
            .time_to_live(CREDENTIAL_CACHE_TTL)
            .build()
    });

static RECENTLY_TOUCHED: std::sync::LazyLock<moka::sync::Cache<String, ()>> =
    std::sync::LazyLock::new(|| {
        moka::sync::Cache::builder()
            .max_capacity(10_000)
            .time_to_live(TOUCH_INTERVAL)
            .build()
    });

#[cfg(test)]
static CREDENTIAL_LOOKUPS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, usize>>,
> = std::sync::LazyLock::new(std::sync::Mutex::default);

#[cfg(test)]
fn record_lookup(key: String) {
    *CREDENTIAL_LOOKUPS.locked().entry(key).or_default() += 1;
}

async fn resolve_credential<F>(
    key: String,
    now: utils::time::Timestamp,
    lookup: F,
) -> Option<ResolvedCredential>
where
    F: FnOnce(&db::Conn, utils::time::Timestamp) -> Option<ResolvedCredential> + Send + 'static,
{
    let cached = CREDENTIALS
        .get(&key)
        .filter(|hit| !hit.resolved.expired(now));
    #[cfg(test)]
    let counted_key = key.clone();
    let (generation, resolved, fresh) = db::pool::Db::process()
        .read_async(move |conn| {
            let generation = auth::credential_generation::current(conn)?;
            if let Some(hit) = cached
                && hit.generation == generation
            {
                return Ok((generation, Some(hit.resolved), false));
            }
            #[cfg(test)]
            record_lookup(counted_key);
            Ok((generation, lookup(conn, now), true))
        })
        .await
        .ok()?;
    match &resolved {
        Some(r) if fresh => CREDENTIALS.insert(
            key,
            CachedCredential {
                generation,
                resolved: r.clone(),
            },
        ),
        Some(_) => {}
        None => CREDENTIALS.invalidate(&key),
    }
    resolved
}

fn touch_due(key: String) -> bool {
    RECENTLY_TOUCHED.entry(key).or_insert(()).is_fresh()
}

fn touch_in_background<F>(key: String, write: F)
where
    F: FnOnce(&db::Conn) -> anyhow::Result<()> + Send + 'static,
{
    if !touch_due(key) {
        return;
    }
    tokio::spawn(async move {
        if let Err(e) = db::pool::Db::process().write_async(write).await {
            tracing::debug!("credential last-used touch failed: {e:#}");
        }
    });
}

async fn try_session_auth(session_id: &str, carrier: SessionCarrier) -> Option<AuthIdentity> {
    let now = utils::time::now();
    let sid = session_id.to_owned();
    let key = format!("session:{}", sha256_hex(session_id.as_bytes()));
    let resolved = resolve_credential(key.clone(), now, move |conn, now| {
        resolve_session_with(conn, &sid, now)
    })
    .await?;
    if carrier == SessionCarrier::Bearer && !resolved.session.client_bound {
        return None;
    }
    if let AuthKind::Session { session_id, .. } = &resolved.ident.kind {
        let id = session_id.clone();
        let last_used = now.to_rfc3339();
        let new_expires = now
            .plus(session_ttl(resolved.session.insecure))
            .to_rfc3339();
        touch_in_background(key, move |conn| {
            auth::sessions::touch(conn, &id, &last_used, &new_expires)
        });
    }
    Some(resolved.ident)
}

fn resolve_session_with(
    conn: &db::Conn,
    session_id: &str,
    now: utils::time::Timestamp,
) -> Option<ResolvedCredential> {
    let row = auth::sessions::find_active(conn, session_id).ok()??;
    let expires_at = utils::time::Timestamp::parse_rfc3339(&row.expires_at).ok();
    let resolved = ResolvedCredential {
        caller: Some(contract::CallerIdentity {
            user_id: row.user_id.clone(),
            username: row.username.clone(),
            role: row.role.clone(),
            can_mutate: row.can_mutate,
        }),
        ident: AuthIdentity {
            kind: AuthKind::Session {
                session_id: row.session_id,
                user_id: row.user_id,
                username: row.username,
            },
            role: row.role,
            can_mutate: row.can_mutate,
        },
        expires_at,
        session: SessionTraits {
            client_bound: row.client.is_some(),
            insecure: row.flags.insecure,
        },
    };
    (!resolved.expired(now)).then_some(resolved)
}

fn extract_bearer(req: &Request) -> Option<&str> {
    req.headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .or_else(|| {
            req.headers()
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("bearer "))
        })
}

const UNBOUND_TOKEN_ROLE: &str = "none";

async fn try_token_auth(token: &str) -> Option<ResolvedCredential> {
    let now = utils::time::now();
    let hash = sha256_hex(token.as_bytes());
    let key = format!("token:{hash}");
    let resolved = resolve_credential(key.clone(), now, move |conn, now| {
        resolve_token_hash_with(conn, &hash, now)
    })
    .await?;
    if let AuthKind::Token { id, .. } = &resolved.ident.kind {
        let id = id.clone();
        let last_used = now.to_rfc3339();
        touch_in_background(key, move |conn| {
            auth::api_tokens::touch(conn, &id, &last_used)
        });
    }
    Some(resolved)
}

fn resolve_token_with(
    conn: &db::Conn,
    token: &str,
    now: utils::time::Timestamp,
) -> Option<ResolvedCredential> {
    resolve_token_hash_with(conn, &sha256_hex(token.as_bytes()), now)
}

fn resolve_token_hash_with(
    conn: &db::Conn,
    hash: &str,
    now: utils::time::Timestamp,
) -> Option<ResolvedCredential> {
    let row = auth::api_tokens::find_by_hash(conn, hash).ok()??;
    let expires_at = row
        .expires_at
        .as_deref()
        .and_then(|when| utils::time::Timestamp::parse_rfc3339(when).ok());
    let (role, caller) = match row.user_id.as_deref() {
        Some(uid) => {
            let user = identities::users::find_by_id(conn, uid).ok()??;
            let role = dispatch::tool_roles::effective_role(&user.role, &row.role).to_owned();
            let caller = contract::CallerIdentity {
                user_id: user.id,
                username: user.username,
                role: role.clone(),
                can_mutate: row.can_mutate,
            };
            (role, Some(caller))
        }
        None => (UNBOUND_TOKEN_ROLE.to_owned(), None),
    };
    let resolved = ResolvedCredential {
        ident: AuthIdentity {
            kind: AuthKind::Token {
                id: row.id,
                name: row.name,
                user_id: row.user_id,
            },
            role,
            can_mutate: row.can_mutate,
        },
        caller,
        expires_at,
        session: SessionTraits::default(),
    };
    (!resolved.expired(now)).then_some(resolved)
}

pub(crate) fn caller_from_token(token: &str) -> Option<contract::CallerIdentity> {
    let now = utils::time::now();
    let db = db::pool::Db::process();
    let resolved = db
        .read(|conn| Ok(resolve_token_with(conn, token, now)))
        .ok()??;
    if let AuthKind::Token { id, .. } = &resolved.ident.kind {
        let id = id.clone();
        let last_used = now.to_rfc3339();
        let touch = move |conn: &db::Conn| auth::api_tokens::touch(conn, &id, &last_used);
        if tokio::runtime::Handle::try_current().is_ok() {
            let key = format!("token:{}", sha256_hex(token.as_bytes()));
            touch_in_background(key, touch);
        } else if let Err(e) = db.write(touch) {
            tracing::debug!("credential last-used touch failed: {e:#}");
        }
    }
    resolved.caller
}

fn log_missing_session_cookie(req: &Request, path: &str) {
    let raw_cookie_hdr: String = req
        .headers()
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join("; ");
    if raw_cookie_hdr.is_empty() {
        tracing::debug!(path = %path, "no cookie header on auth-required request");
        return;
    }
    let names: Vec<&str> = raw_cookie_hdr
        .split(';')
        .filter_map(|p| p.trim().split('=').next())
        .collect();
    tracing::warn!(
        path = %path,
        cookie_header_len = raw_cookie_hdr.len(),
        cookie_names = ?names,
        "cookie header present but no orca_session cookie extracted"
    );
}

async fn authenticate_session(req: &mut Request, path: &str) -> bool {
    let Some(sid) = extract_cookie(req, SESSION_COOKIE).map(str::to_owned) else {
        log_missing_session_cookie(req, path);
        return false;
    };
    let Some(ident) = try_session_auth(&sid, SessionCarrier::Cookie).await else {
        tracing::warn!(
            path = %path,
            sid_prefix = %&sid.chars().take(8).collect::<String>(),
            "cookie session present but try_session_auth returned None (revoked, expired, or no matching row)"
        );
        return false;
    };
    install_session_identity(req, ident);
    true
}

fn install_session_identity(req: &mut Request, ident: AuthIdentity) {
    if let AuthKind::Session {
        user_id, username, ..
    } = &ident.kind
    {
        req.extensions_mut().insert(contract::CallerIdentity {
            user_id: user_id.clone(),
            username: username.clone(),
            role: ident.role.clone(),
            can_mutate: ident.can_mutate,
        });
        req.extensions_mut().insert(contract::InPersonSession);
    }
    if let AuthKind::Session { session_id, .. } = &ident.kind {
        req.extensions_mut()
            .insert(contract::transport::CallerSession(session_id.clone()));
    }
    req.extensions_mut().insert(ident);
}

async fn authenticate_bearer(req: &mut Request) -> bool {
    let Some(token) = extract_bearer(req).map(str::to_owned) else {
        return false;
    };
    if let Some(lb) = auth::loopback_token::get()
        && bool::from(subtle::ConstantTimeEq::ct_eq(
            lb.as_bytes(),
            token.as_bytes(),
        ))
    {
        req.extensions_mut().insert(AuthIdentity {
            kind: AuthKind::Token {
                id: "tok_loopback".into(),
                name: "loopback".into(),
                user_id: None,
            },
            role: "admin".into(),
            can_mutate: true,
        });
        return true;
    }
    let Some(resolved) = try_token_auth(&token).await else {
        let Some(ident) = try_session_auth(&token, SessionCarrier::Bearer).await else {
            return false;
        };
        install_session_identity(req, ident);
        return true;
    };
    match resolved.caller {
        Some(caller) => {
            req.extensions_mut().insert(caller);
        }
        None => {
            req.extensions_mut().insert(dispatch::UnboundCaller);
        }
    }
    req.extensions_mut().insert(resolved.ident);
    true
}

pub(crate) fn reauthenticate(
    headers: axum::http::HeaderMap,
) -> utils::BoxFuture<'static, Option<contract::CallerIdentity>> {
    Box::pin(async move {
        let mut req = Request::new(Body::empty());
        *req.headers_mut() = headers;
        let path = req.uri().path().to_owned();
        let authenticated =
            authenticate_session(&mut req, &path).await || authenticate_bearer(&mut req).await;
        authenticated
            .then(|| req.extensions().get::<contract::CallerIdentity>().cloned())
            .flatten()
    })
}

pub async fn require_auth(mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    if optional_auth(req.method(), &path) {
        if !authenticate_session(&mut req, &path).await {
            authenticate_bearer(&mut req).await;
        }
        return next.run(req).await;
    }
    if !is_api_path(&path) || is_open_path(&path) {
        return next.run(req).await;
    }
    if authenticate_session(&mut req, &path).await || authenticate_bearer(&mut req).await {
        return next.run(req).await;
    }
    (StatusCode::UNAUTHORIZED, "auth required").into_response()
}

pub async fn require_tool_role(req: Request, next: Next) -> Response {
    let Some(required) = extra_path_role(req.uri().path()) else {
        return next.run(req).await;
    };
    let (caller_role, can_mutate) = req
        .extensions()
        .get::<AuthIdentity>()
        .map(|i| (i.role.clone(), i.can_mutate))
        .unzip();
    let path = req.uri().path().to_owned();
    if role_allows(
        &path,
        required,
        caller_role.as_deref(),
        can_mutate.unwrap_or(false),
    ) {
        return next.run(req).await;
    }
    (
        StatusCode::FORBIDDEN,
        contract::refusal::deny(&path, &format!("requires role '{required}'")),
    )
        .into_response()
}

pub(crate) fn extra_path_role(path: &str) -> Option<&'static str> {
    match declared_auth(path)? {
        RouteAuth::Role(role) => Some(role.as_str()),
        RouteAuth::Public | RouteAuth::Session => None,
    }
}

fn role_allows(
    tool: &str,
    required: &'static str,
    caller_role: Option<&str>,
    can_mutate: bool,
) -> bool {
    required == "any"
        || dispatch::tool_roles::authorize(
            dispatch::tool_roles::CallerGrant::new(caller_role.unwrap_or(""), can_mutate),
            dispatch::tool_roles::ToolRequirement::new(
                required,
                dispatch::tool_roles::is_data_mutation(tool),
            ),
        )
}

pub(crate) fn below_admin(caller_role: Option<&str>) -> bool {
    !dispatch::tool_roles::authorize(
        dispatch::tool_roles::CallerGrant::new(caller_role.unwrap_or(""), false),
        dispatch::tool_roles::ToolRequirement::new("admin", false),
    )
}

pub(crate) fn mcp_tool_role_allows(
    tool: &str,
    caller_role: Option<&str>,
    can_mutate: bool,
) -> bool {
    requirement_allows(mcp_tool_requirement(tool), caller_role, can_mutate)
}

pub(crate) fn mcp_tool_requirement(
    tool: &str,
) -> Option<dispatch::tool_roles::ToolRequirement<'static>> {
    let required = dispatch::tool_roles::admission_role(tool).unwrap_or("any");
    (required != "any").then(|| {
        dispatch::tool_roles::ToolRequirement::new(
            required,
            dispatch::tool_roles::is_data_mutation(tool),
        )
    })
}

pub(crate) fn requirement_allows(
    requirement: Option<dispatch::tool_roles::ToolRequirement<'_>>,
    caller_role: Option<&str>,
    can_mutate: bool,
) -> bool {
    requirement.is_none_or(|required| {
        dispatch::tool_roles::authorize(
            dispatch::tool_roles::CallerGrant::new(caller_role.unwrap_or(""), can_mutate),
            required,
        )
    })
}

pub(crate) fn tool_role_allows(
    tool: &str,
    required: &'static str,
    caller_role: Option<&str>,
    can_mutate: bool,
) -> bool {
    role_allows(tool, required, caller_role, can_mutate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::ConnectInfo;
    use std::net::SocketAddr;

    const GATED_TOOL: &str = "middleware_test_plugin.repair";
    const OPEN_TOOL: &str = "middleware_test_plugin.state";

    fn install_test_tools() {
        use dispatch::tool_roles::{PluginToolPolicy, ToolRole};
        dispatch::tool_roles::install_plugin_tools([
            (
                GATED_TOOL.to_owned(),
                PluginToolPolicy::from_manifest(ToolRole::Admin),
            ),
            (
                OPEN_TOOL.to_owned(),
                PluginToolPolicy::from_manifest(ToolRole::Any),
            ),
        ]);
    }

    #[test]
    fn skip_body_matches_prefix() {
        assert!(skip_body("/docs.json"));
        assert!(skip_body("/api/specs/acme"));
        assert!(!skip_body("/api/health"));
        assert!(!skip_body("/api/agents"));
    }

    #[test]
    fn skip_body_exact_prefix_not_matches_shorter() {
        assert!(!skip_body("/api/open"));
        assert!(!skip_body("/api"));
    }

    #[test]
    fn skip_log_matches_known_prefixes() {
        assert!(skip_log("/api/health"));
        assert!(skip_log("/assets/main.js"));
        assert!(skip_log("/favicon.ico"));
    }

    #[test]
    fn skip_log_does_not_match_other_paths() {
        assert!(!skip_log("/api/agents"));
        assert!(!skip_log("/api/sessions"));
    }

    #[test]
    fn the_routine_request_pair_is_not_logged_at_info() {
        let src = include_str!("middleware.rs");
        let body = src
            .split_once("pub async fn log_requests(")
            .expect("fn present")
            .1;
        let body = body.split_once("\nasync fn ").expect("next fn").0;
        for line in body.lines() {
            let l = line.trim();
            if l.starts_with("tracing::info!")
                && (l.contains("→ request") || l.contains("← response"))
            {
                panic!("routine request logging is back on INFO: {l}");
            }
        }
        assert!(
            body.contains("tracing::debug!") && body.contains("tracing::trace!"),
            "both tiers must still exist"
        );
    }

    #[test]
    fn a_password_in_a_logged_body_is_scrubbed() {
        let raw = Bytes::from(r#"{"username":"scott","password":"hunter2-real-secret"}"#);
        let formatted = format_body(&raw);
        assert!(
            formatted.contains("hunter2-real-secret"),
            "precondition: the formatter passes the body through verbatim"
        );
        let scrubbed = plugin_toolkit::logging::scrub(&formatted);
        assert!(
            !scrubbed.contains("hunter2-real-secret"),
            "password reached the log: {scrubbed}"
        );
        assert!(scrubbed.contains("scott"), "non-secret fields must survive");
    }

    #[test]
    fn tokens_and_api_keys_in_a_logged_body_are_scrubbed_too() {
        for (field, val) in [
            ("token", "tok-live-abc123"),
            ("access_token", "at-live-abc123"),
            ("refresh_token", "rt-live-abc123"),
            ("api_key", "ak-live-abc123"),
            ("secret", "sec-live-abc123"),
        ] {
            let raw = Bytes::from(format!(r#"{{"{field}":"{val}"}}"#));
            let out = plugin_toolkit::logging::scrub(&format_body(&raw)).into_owned();
            assert!(!out.contains(val), "{field} leaked: {out}");
        }
    }

    #[test]
    fn format_body_empty_bytes_returns_empty_string() {
        let bytes = Bytes::from("");
        assert_eq!(format_body(&bytes), "");
    }

    #[test]
    fn format_body_valid_json_compacts() {
        let pretty = serde_json::json!({"key": "value", "n": 42});
        let bytes = Bytes::from(serde_json::to_string_pretty(&pretty).unwrap());
        let result = format_body(&bytes);
        assert!(!result.contains('\n'), "should be compact: {result}");
        assert!(result.contains("\"key\""), "should contain key: {result}");
    }

    #[test]
    fn format_body_non_json_text_returns_as_is() {
        let bytes = Bytes::from("plain text body");
        assert_eq!(format_body(&bytes), "plain text body");
    }

    #[test]
    fn format_body_binary_describes_size() {
        let bytes = Bytes::from(vec![0u8, 1, 2, 255, 254]);
        let result = format_body(&bytes);
        assert!(result.contains("bytes binary"), "got: {result}");
    }

    #[test]
    fn only_admin_may_set_refusal_detail() {
        for role in ["viewer", "member"] {
            assert!(!mcp_tool_role_allows(
                "system.refusal_detail",
                Some(role),
                true
            ));
        }
        assert!(mcp_tool_role_allows(
            "system.refusal_detail",
            Some("admin"),
            false
        ));
    }

    #[test]
    fn sha256_hex_empty_input_matches_known_digest() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn sha256_hex_non_empty_input_returns_64_hex_chars() {
        let h = sha256_hex(b"hello world");
        assert_eq!(h.len(), 64);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn is_open_path_matches_known_open_prefixes() {
        assert!(is_open_path("/api/health"));
        assert!(!is_open_path("/v1/sessions"));
        assert!(!is_open_path("/v1/users"));
    }

    fn ctx_for(caller: Option<contract::CallerIdentity>, unbound: bool) -> contract::ToolCtx {
        let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )));
        ctx.set_verified_caller(caller.clone());
        ctx.set_caller(caller);
        if unbound {
            ctx.set_caller(None);
            ctx.set_unbound(true);
        }
        ctx
    }

    fn caller_of_role(role: &str) -> contract::CallerIdentity {
        contract::CallerIdentity {
            user_id: "u1".into(),
            username: "u1".into(),
            role: role.into(),
            can_mutate: false,
        }
    }

    fn v1_allows(tool: &str, ctx: &contract::ToolCtx) -> bool {
        dispatch::authorize(tool, &serde_json::json!({}), ctx).is_ok()
    }

    async fn v1_gated(
        axum::extract::Extension(tool): axum::extract::Extension<&'static str>,
        caller: Option<axum::extract::Extension<contract::CallerIdentity>>,
        unbound: Option<axum::extract::Extension<dispatch::UnboundCaller>>,
    ) -> StatusCode {
        let ctx = ctx_for(
            caller.map(|axum::extract::Extension(c)| c),
            unbound.is_some(),
        );
        if v1_allows(tool, &ctx) {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        }
    }

    fn v1_router(tool: &'static str) -> axum::Router {
        axum::Router::new()
            .route("/v1/gated", axum::routing::post(v1_gated))
            .layer(axum::Extension(tool))
            .layer(axum::middleware::from_fn(require_tool_role))
            .layer(axum::middleware::from_fn(require_auth))
    }

    fn assert_admin_only(tool: &str) {
        for role in ["viewer", "member", "read"] {
            assert!(
                !v1_allows(tool, &ctx_for(Some(caller_of_role(role)), false)),
                "{role} must be refused"
            );
            assert!(!mcp_tool_role_allows(tool, Some(role), false), "{role}");
        }
        assert!(v1_allows(
            tool,
            &ctx_for(Some(caller_of_role("admin")), false)
        ));
    }

    #[tokio::test]
    async fn admin_token_of_a_demoted_user_is_capped_to_the_users_role() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let uid = insert_user(&conn, "admin");
        let token = "admin_token_of_a_demoted_user";
        insert_token_for_user(&conn, "admin", &sha256_hex(token.as_bytes()), Some(&uid));
        install_test_tools();
        let router = v1_router(GATED_TOOL);
        let call = || {
            let mut req = AxumReq::builder()
                .method("POST")
                .uri("/v1/gated")
                .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(ConnectInfo::<SocketAddr>("10.0.0.1:12345".parse().unwrap()));
            router.clone().oneshot(req)
        };
        assert_eq!(call().await.unwrap().status(), StatusCode::OK);

        identities::users::set_role(&conn, &uid, "read-only", &utils::time::now_rfc3339()).unwrap();
        assert!(token_ident(&conn, token, utils::time::now()).is_none());
        assert_eq!(call().await.unwrap().status(), StatusCode::UNAUTHORIZED);

        insert_token_for_user(&conn, "admin", &sha256_hex(token.as_bytes()), Some(&uid));
        let ident = token_ident(&conn, token, utils::time::now()).unwrap();
        assert_eq!(ident.role, "read-only");
        assert_eq!(
            caller_from_token_with(&conn, token, utils::time::now())
                .unwrap()
                .role,
            "read-only"
        );
        assert_eq!(call().await.unwrap().status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn unbound_admin_token_authenticates_at_rank_zero() {
        let (_d, c) = test_db();
        let token = "unbound_admin_token";
        insert_token(&c, "admin", &sha256_hex(token.as_bytes()), None);
        let ident = token_ident(&c, token, utils::time::now()).unwrap();
        assert_eq!(ident.role, UNBOUND_TOKEN_ROLE);
        assert_eq!(contract::roles::role_rank(&ident.role), 0);
        install_test_tools();
        assert!(!mcp_tool_role_allows(
            GATED_TOOL,
            Some(&ident.role),
            ident.can_mutate
        ));
        assert!(!v1_allows(GATED_TOOL, &ctx_for(None, true)));
    }

    #[test]
    fn unbound_token_is_refused_role_gated_tools_even_as_admin() {
        install_test_tools();
        assert!(!v1_allows(GATED_TOOL, &ctx_for(None, true)));
        assert!(!v1_allows("users.create", &ctx_for(None, true)));
        assert!(v1_allows(OPEN_TOOL, &ctx_for(None, true)));
    }

    #[test]
    fn check_tool_role_admin_branches() {
        dispatch::tool_roles::install([("check_tool_role_test.admin_only", "admin")]);
        if dispatch::tool_roles::required_role("check_tool_role_test.admin_only") != "admin" {
            return;
        }
        assert_admin_only("check_tool_role_test.admin_only");
    }

    #[test]
    fn plugin_tool_declared_admin_is_refused_for_non_admin_rest_and_mcp_callers() {
        let tool = "check_tool_role_plugin_test.adopt";
        dispatch::tool_roles::install_plugin_tools([(
            tool.to_owned(),
            dispatch::tool_roles::PluginToolPolicy::from_manifest(
                dispatch::tool_roles::ToolRole::Admin,
            )
            .core_planned(true),
        )]);
        assert_admin_only(tool);
        assert!(mcp_tool_role_allows(tool, Some("admin"), false));
        dispatch::tool_roles::remove_plugin_tools([tool]);
    }

    struct StackProvider;

    impl contract::unit::UnitProvider for StackProvider {
        fn name(&self) -> &'static str {
            "check-tool-role-unit"
        }
        fn declarations(&self) -> Vec<contract::unit::KindDeclaration> {
            use contract::unit::{ActionDecl, KindDeclaration, Verb, VerbDecl};
            vec![KindDeclaration {
                kind: "ctr_stack".into(),
                backup_spec: None,
                verbs: vec![
                    VerbDecl::list(),
                    VerbDecl {
                        verb: Verb::Update,
                        query_schema: None,
                        actions: vec![ActionDecl {
                            action: "label_volumes".into(),
                            payload_schema: None,
                            response_schema: None,
                        }],
                    },
                ],
            }]
        }
        fn units(
            &self,
        ) -> contract::BoxFuture<'_, anyhow::Result<Vec<contract::unit::UnitDescriptor>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn invoke(
            &self,
            _args: contract::unit::VerbArgs,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::unit::VerbOutcome>> {
            Box::pin(async { anyhow::bail!("not reached") })
        }
    }

    #[test]
    fn mutating_unit_ops_are_refused_for_non_admin_rest_and_mcp_callers() {
        contract::unit::register_provider(std::sync::Arc::new(StackProvider));
        assert_admin_only("ctr_stack.label_volumes");
        assert!(v1_allows(
            "ctr_stack.list",
            &ctx_for(Some(caller_of_role("member")), false)
        ));
        contract::unit::deregister_provider("check-tool-role-unit");
    }

    #[test]
    fn is_open_path_rejects_random_api_paths() {
        assert!(!is_open_path("/v1/foo"));
        assert!(!is_open_path("/v1/users"));
        assert!(!is_open_path("/api/agents"));
    }

    #[tokio::test]
    async fn sign_in_and_first_user_requests_reach_the_resource_without_auth() {
        let dir = tempfile::tempdir().unwrap();
        let _db_guard = override_default_db(&dir);
        let router = axum::Router::new()
            .route(
                "/v1/users",
                axum::routing::post(|| async { StatusCode::OK }).get(|| async { StatusCode::OK }),
            )
            .route(
                "/v1/sessions",
                axum::routing::post(|| async { StatusCode::OK }),
            )
            .layer(axum::middleware::from_fn(require_auth));
        let send = |method: &str, uri: &str| {
            let mut req = AxumReq::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo::<SocketAddr>(
                "203.0.113.9:1234".parse().unwrap(),
            ));
            router.clone().oneshot(req)
        };
        assert_eq!(
            send("POST", "/v1/users").await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            send("POST", "/v1/sessions").await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            send("GET", "/v1/users").await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn only_the_sign_in_requests_skip_authentication() {
        use axum::http::Method;
        assert!(optional_auth(&Method::POST, "/v1/sessions"));
        assert!(optional_auth(&Method::DELETE, "/v1/sessions/current"));
        assert!(optional_auth(&Method::GET, "/v1/signup"));
        assert!(optional_auth(&Method::POST, "/v1/users"));
        assert!(!optional_auth(&Method::GET, "/v1/users"));
        assert!(!optional_auth(&Method::GET, "/v1/sessions/current"));
        assert!(!optional_auth(&Method::PATCH, "/v1/sessions/current"));
    }

    #[test]
    fn is_open_path_is_exact_not_prefix() {
        assert!(!is_open_path("/api/healthX"));
        assert!(!is_open_path("/api/health/../v1/x"));
        assert!(!is_open_path("/api/openapi.json"));
        assert!(!is_open_path("/scalar"));
        assert!(!is_open_path("/docs.json"));
    }

    #[test]
    fn docs_json_requires_auth_but_docs_shell_does_not() {
        assert!(is_api_path("/docs.json"));
        assert!(!is_api_path("/docs"));
        assert!(!is_api_path("/docsX"));
    }

    #[test]
    fn is_api_path_only_true_for_api_prefix() {
        assert!(is_api_path("/api/x"));
        assert!(is_api_path("/api/"));
        assert!(!is_api_path("/docs"));
        assert!(!is_api_path("/"));
    }

    fn req_with_headers(headers: &[(&str, &str)]) -> Request {
        let mut b = Request::builder().uri("/api/x");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(Body::empty()).unwrap()
    }

    #[test]
    fn extract_cookie_returns_value_for_named_cookie() {
        let r = req_with_headers(&[("cookie", "orca_session=abc123; other=xyz")]);
        assert_eq!(extract_cookie(&r, SESSION_COOKIE), Some("abc123"));
    }

    #[test]
    fn extract_cookie_returns_none_when_header_absent() {
        let r = req_with_headers(&[]);
        assert_eq!(extract_cookie(&r, SESSION_COOKIE), None);
    }

    #[test]
    fn extract_cookie_returns_none_when_cookie_missing_from_header() {
        let r = req_with_headers(&[("cookie", "other=xyz; another=qqq")]);
        assert_eq!(extract_cookie(&r, SESSION_COOKIE), None);
    }

    #[test]
    fn extract_cookie_returns_none_when_header_is_not_utf8() {
        let mut r = Request::builder().uri("/x").body(Body::empty()).unwrap();
        r.headers_mut().insert(
            axum::http::header::COOKIE,
            HeaderValue::from_bytes(&[0xFF, 0xFE]).unwrap(),
        );
        assert_eq!(extract_cookie(&r, SESSION_COOKIE), None);
    }

    #[test]
    fn extract_cookie_returns_none_for_malformed_segment() {
        let r = req_with_headers(&[("cookie", "noequals; orca_session=hit")]);
        assert_eq!(extract_cookie(&r, SESSION_COOKIE), Some("hit"));
    }

    #[test]
    fn extract_bearer_matches_capitalized_prefix() {
        let r = req_with_headers(&[("authorization", "Bearer abc.def")]);
        assert_eq!(extract_bearer(&r), Some("abc.def"));
    }

    #[test]
    fn extract_bearer_matches_lowercase_prefix() {
        let r = req_with_headers(&[("authorization", "bearer abc.def")]);
        assert_eq!(extract_bearer(&r), Some("abc.def"));
    }

    #[test]
    fn extract_bearer_returns_none_for_other_schemes() {
        let r = req_with_headers(&[("authorization", "Basic xyz")]);
        assert_eq!(extract_bearer(&r), None);
    }

    #[test]
    fn extract_bearer_returns_none_when_header_absent() {
        let r = req_with_headers(&[]);
        assert_eq!(extract_bearer(&r), None);
    }

    use tempfile::TempDir;

    fn session_ident(
        conn: &db::Conn,
        sid: &str,
        now: utils::time::Timestamp,
    ) -> Option<AuthIdentity> {
        resolve_session_with(conn, sid, now).map(|r| r.ident)
    }

    fn caller_from_token_with(
        conn: &db::Conn,
        token: &str,
        now: utils::time::Timestamp,
    ) -> Option<contract::CallerIdentity> {
        resolve_token_with(conn, token, now)?.caller
    }

    fn token_ident(
        conn: &db::Conn,
        token: &str,
        now: utils::time::Timestamp,
    ) -> Option<AuthIdentity> {
        resolve_token_with(conn, token, now).map(|r| r.ident)
    }

    fn test_db() -> (TempDir, db::Conn) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        (dir, conn)
    }

    fn insert_user(conn: &db::Conn, role: &str) -> String {
        let now = utils::time::now_rfc3339();
        let id = utils::id::new();
        identities::users::insert(
            conn,
            &identities::users::NewUser {
                id: &id,
                username: "tester",
                password_hash: "fake_hash",
                role,
                now: &now,
            },
        )
        .unwrap();
        id
    }

    fn insert_session(conn: &db::Conn, user_id: &str, expires_at: &str) -> String {
        let now = utils::time::now_rfc3339();
        let sid = utils::id::new();
        auth::sessions::insert(conn, &sid, user_id, &now, expires_at).unwrap();
        sid
    }

    fn insert_token(conn: &db::Conn, role: &str, hash: &str, expires_at: Option<&str>) -> String {
        let now = utils::time::now_rfc3339();
        let id = utils::id::new();
        auth::api_tokens::insert(
            conn,
            &auth::api_tokens::NewApiToken {
                id: &id,
                name: "test-token",
                token_hash: hash,
                role,
                created_at: &now,
                expires_at,
                user_id: None,
                can_mutate: false,
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn try_session_auth_with_returns_none_for_missing_session() {
        let (_d, c) = test_db();
        assert!(session_ident(&c, "no_such_session", utils::time::now()).is_none());
    }

    #[test]
    fn try_session_auth_with_returns_identity_for_valid_session() {
        let (_d, c) = test_db();
        let uid = insert_user(&c, "admin");
        let expires = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let sid = insert_session(&c, &uid, &expires);
        let ident = session_ident(&c, &sid, utils::time::now()).unwrap();
        assert_eq!(ident.role, "admin");
        match ident.kind {
            AuthKind::Session { session_id, .. } => assert_eq!(session_id, sid),
            AuthKind::Token { .. } => panic!("expected Session"),
        }
    }

    #[test]
    fn only_a_client_session_is_bearer_capable() {
        let (_d, c) = test_db();
        let uid = insert_user(&c, "admin");
        let expires = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let cookie_sid = insert_session(&c, &uid, &expires);
        let client_sid = utils::id::new();
        auth::sessions::insert_for_client(
            &c,
            &auth::sessions::NewSession {
                id: &client_sid,
                user_id: &uid,
                client: Some("Keelhaven"),
                client_verified: true,
                insecure: true,
                now: &utils::time::now_rfc3339(),
                expires_at: &expires,
            },
        )
        .unwrap();
        let traits = |sid: &str| {
            resolve_session_with(&c, sid, utils::time::now())
                .unwrap()
                .session
        };
        assert!(!traits(&cookie_sid).client_bound);
        let client = traits(&client_sid);
        assert!(client.client_bound && client.insecure);
        assert_eq!(session_ttl(client.insecure), INSECURE_SESSION_TTL);
    }

    #[test]
    fn try_session_auth_with_rejects_expired_session() {
        let (_d, c) = test_db();
        let uid = insert_user(&c, "member");
        let past = utils::time::now()
            .minus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let sid = insert_session(&c, &uid, &past);
        assert!(session_ident(&c, &sid, utils::time::now()).is_none());
    }

    #[test]
    fn try_session_auth_with_accepts_session_when_expiry_unparseable() {
        let (_d, c) = test_db();
        let uid = insert_user(&c, "member");
        let sid = insert_session(&c, &uid, "not-an-rfc3339-date");
        assert!(session_ident(&c, &sid, utils::time::now()).is_some());
    }

    fn insert_token_for_user(
        conn: &db::Conn,
        role: &str,
        hash: &str,
        user_id: Option<&str>,
    ) -> String {
        let now = utils::time::now_rfc3339();
        let id = utils::id::new();
        auth::api_tokens::insert(
            conn,
            &auth::api_tokens::NewApiToken {
                id: &id,
                name: "test-token",
                token_hash: hash,
                role,
                created_at: &now,
                expires_at: None,
                user_id,
                can_mutate: false,
            },
        )
        .unwrap();
        id
    }

    #[test]
    fn caller_from_token_with_resolves_issuing_user() {
        let (_d, c) = test_db();
        let uid = insert_user(&c, "admin");
        let token = "orca_admin_plaintext";
        let hash = sha256_hex(token.as_bytes());
        insert_token_for_user(&c, "admin", &hash, Some(&uid));
        let ident = caller_from_token_with(&c, token, utils::time::now()).unwrap();
        assert_eq!(ident.user_id, uid);
        assert_eq!(ident.username, "tester");
        assert_eq!(ident.role, "admin");
    }

    #[test]
    fn caller_from_token_with_carries_the_token_scope_not_the_users() {
        let (_d, c) = test_db();
        let uid = insert_user(&c, "admin");
        let token = "orca_read_plaintext";
        let hash = sha256_hex(token.as_bytes());
        insert_token_for_user(&c, "read", &hash, Some(&uid));
        let ident = caller_from_token_with(&c, token, utils::time::now()).unwrap();
        assert_eq!(ident.user_id, uid);
        assert_eq!(ident.role, "read");
        assert_eq!(
            token_ident(&c, token, utils::time::now()).unwrap().role,
            "read"
        );
        assert!(!ident.can_mutate);
    }

    #[test]
    fn caller_from_token_with_none_for_unknown_token() {
        let (_d, c) = test_db();
        assert!(caller_from_token_with(&c, "nope", utils::time::now()).is_none());
    }

    #[test]
    fn caller_from_token_with_none_when_token_has_no_user() {
        let (_d, c) = test_db();
        let token = "userless_token";
        let hash = sha256_hex(token.as_bytes());
        insert_token_for_user(&c, "admin", &hash, None);
        assert!(caller_from_token_with(&c, token, utils::time::now()).is_none());
    }

    #[test]
    fn try_token_auth_with_returns_none_for_unknown_token() {
        let (_d, c) = test_db();
        assert!(token_ident(&c, "no_such_token", utils::time::now()).is_none());
    }

    #[test]
    fn try_token_auth_with_returns_identity_for_valid_token() {
        let (_d, c) = test_db();
        let token = "plaintext_token_value";
        let hash = sha256_hex(token.as_bytes());
        let uid = insert_user(&c, "admin");
        insert_token_for_user(&c, "admin", &hash, Some(&uid));
        let ident = token_ident(&c, token, utils::time::now()).unwrap();
        assert_eq!(ident.role, "admin");
        match ident.kind {
            AuthKind::Token { name, .. } => assert_eq!(name, "test-token"),
            AuthKind::Session { .. } => panic!("expected Token"),
        }
    }

    #[test]
    fn try_token_auth_with_rejects_expired_token() {
        let (_d, c) = test_db();
        let token = "expiring_token";
        let hash = sha256_hex(token.as_bytes());
        let past = utils::time::now()
            .minus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        insert_token(&c, "read", &hash, Some(&past));
        assert!(token_ident(&c, token, utils::time::now()).is_none());
    }

    #[test]
    fn try_token_auth_with_accepts_token_with_unparseable_expiry() {
        let (_d, c) = test_db();
        let token = "weird_expiry_token";
        let hash = sha256_hex(token.as_bytes());
        insert_token(&c, "read", &hash, Some("garbage"));
        assert!(token_ident(&c, token, utils::time::now()).is_some());
    }

    #[test]
    fn try_token_auth_with_accepts_token_with_future_expiry() {
        let (_d, c) = test_db();
        let token = "future_expiry_token";
        let hash = sha256_hex(token.as_bytes());
        let future = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        insert_token(&c, "admin", &hash, Some(&future));
        assert!(token_ident(&c, token, utils::time::now()).is_some());
    }

    #[test]
    fn format_body_truncates_oversized_json() {
        let big: Vec<i32> = (0..2000).collect();
        let bytes = Bytes::from(serde_json::to_string(&big).unwrap());
        let out = format_body(&bytes);
        assert!(out.contains("bytes]"), "got: {out}");
    }

    #[test]
    fn format_body_truncates_oversized_non_json_text() {
        let big = "x".repeat(5000);
        let bytes = Bytes::from(big);
        let out = format_body(&bytes);
        assert!(out.contains("bytes total]"), "got: {out}");
    }

    use axum::http::Request as AxumReq;
    use tower::ServiceExt;

    fn log_router() -> axum::Router {
        axum::Router::new()
            .route(
                "/api/echo",
                axum::routing::post(|body: Bytes| async move { (StatusCode::OK, body) }),
            )
            .route(
                "/docs.json",
                axum::routing::get(|| async { (StatusCode::OK, "{\"openapi\":\"3.1.0\"}") }),
            )
            .route(
                "/api/health",
                axum::routing::get(|| async { (StatusCode::OK, "ok") }),
            )
            .layer(axum::middleware::from_fn(log_requests))
    }

    #[tokio::test]
    async fn log_requests_info_branch_passes_through_request() {
        let req = AxumReq::builder()
            .method("POST")
            .uri("/api/echo")
            .header(
                axum::http::header::CONTENT_TYPE,
                utils::mime::ContentType::Json.as_str(),
            )
            .body(Body::from(r#"{"x":1}"#))
            .unwrap();
        let resp = log_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(CORRELATION_ID_HEADER).is_some());
    }

    #[tokio::test]
    async fn log_requests_honors_inbound_correlation_id() {
        let req = AxumReq::builder()
            .method("GET")
            .uri("/api/health")
            .header(CORRELATION_ID_HEADER, "cid-from-caller")
            .body(Body::empty())
            .unwrap();
        let resp = log_router().oneshot(req).await.unwrap();
        assert_eq!(
            resp.headers().get(CORRELATION_ID_HEADER).unwrap(),
            "cid-from-caller"
        );
    }

    #[tokio::test]
    async fn log_requests_skips_skip_log_paths_silently() {
        let req = AxumReq::builder()
            .method("GET")
            .uri("/docs.json")
            .body(Body::empty())
            .unwrap();
        let resp = log_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    fn trace_logging() -> scrub::sink::DefaultGuard {
        scrub::sink::scoped(scrub::sink::text(
            scrub::sink::LevelFilter::TRACE,
            std::io::sink,
        ))
    }

    #[tokio::test]
    async fn log_requests_trace_branch_captures_and_replays_body() {
        let _guard = trace_logging();

        let req = AxumReq::builder()
            .method("POST")
            .uri("/api/echo")
            .header(
                axum::http::header::CONTENT_TYPE,
                utils::mime::ContentType::Json.as_str(),
            )
            .body(Body::from(r#"{"key":"value"}"#))
            .unwrap();
        let resp = log_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert_eq!(&bytes[..], br#"{"key":"value"}"#);
    }

    #[tokio::test]
    async fn log_requests_trace_branch_with_skip_body_path() {
        let _guard = trace_logging();
        let req = AxumReq::builder()
            .method("GET")
            .uri("/docs.json")
            .body(Body::empty())
            .unwrap();
        let resp = log_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn log_requests_trace_branch_emits_body_omitted_when_skip_body() {
        let _guard = trace_logging();
        let router = axum::Router::new()
            .route(
                "/api/specs/x",
                axum::routing::post(|body: Bytes| async move { (StatusCode::OK, body) }),
            )
            .layer(axum::middleware::from_fn(log_requests));
        let req = AxumReq::builder()
            .method("POST")
            .uri("/api/specs/x")
            .body(Body::from(r#"{"x":1}"#))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    fn auth_router() -> axum::Router {
        axum::Router::new()
            .route(
                "/api/health",
                axum::routing::get(|| async { (StatusCode::OK, "ok") }),
            )
            .route(
                "/api/agents",
                axum::routing::get(|| async { (StatusCode::OK, "auth_ok") }),
            )
            .route(
                "/docs",
                axum::routing::get(|| async { (StatusCode::OK, "docs") }),
            )
            .layer(axum::middleware::from_fn(require_auth))
    }

    #[tokio::test]
    async fn require_auth_passes_non_api_paths() {
        let req = AxumReq::builder().uri("/docs").body(Body::empty()).unwrap();
        let resp = auth_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn require_auth_passes_open_api_paths() {
        let req = AxumReq::builder()
            .uri("/api/health")
            .body(Body::empty())
            .unwrap();
        let resp = auth_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn require_auth_returns_401_when_no_credentials() {
        let mut req = AxumReq::builder()
            .uri("/api/agents")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo::<SocketAddr>("10.0.0.1:12345".parse().unwrap()));
        let resp = auth_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    struct DbPathGuard(std::path::PathBuf);
    impl Drop for DbPathGuard {
        fn drop(&mut self) {
            db::set_thread_db_path(None);
        }
    }
    impl std::ops::Deref for DbPathGuard {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    fn override_default_db(dir: &TempDir) -> DbPathGuard {
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::set_thread_db_path(Some(path.to_str().unwrap()));
        DbPathGuard(path)
    }

    #[tokio::test]
    async fn require_auth_with_cookie_session_inserts_identity_and_passes() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let uid = insert_user(&conn, "admin");
        let expires = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let sid = insert_session(&conn, &uid, &expires);

        let req = AxumReq::builder()
            .uri("/api/agents")
            .header("cookie", format!("{SESSION_COOKIE}={sid}"))
            .body(Body::empty())
            .unwrap();
        let resp = auth_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn require_auth_with_invalid_cookie_falls_through_to_401() {
        let dir = tempfile::tempdir().unwrap();
        let _db_guard = override_default_db(&dir);
        let req = AxumReq::builder()
            .uri("/api/agents")
            .header("cookie", format!("{SESSION_COOKIE}=ghost"))
            .body(Body::empty())
            .unwrap();
        let resp = auth_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn require_auth_with_db_bearer_token_passes() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let token = "test_token_for_db_path_check";
        let hash = sha256_hex(token.as_bytes());
        insert_token(&conn, "admin", &hash, None);

        let req = AxumReq::builder()
            .uri("/api/agents")
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let resp = auth_router().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    async fn assert_token_and_session_refused(token: &str, sid: &str) {
        for (name, value) in [
            ("authorization", format!("Bearer {token}")),
            ("cookie", format!("{SESSION_COOKIE}={sid}")),
        ] {
            let mut req = AxumReq::builder()
                .uri("/api/agents")
                .header(name, value)
                .body(Body::empty())
                .unwrap();
            req.extensions_mut()
                .insert(ConnectInfo::<SocketAddr>("10.0.0.1:12345".parse().unwrap()));
            let resp = auth_router().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn require_auth_rejects_token_and_session_of_a_deleted_user() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let uid = insert_user(&conn, "admin");
        let token = "token_of_a_deleted_user";
        insert_token_for_user(&conn, "admin", &sha256_hex(token.as_bytes()), Some(&uid));
        let expires = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let sid = insert_session(&conn, &uid, &expires);
        assert!(identities::users::delete_by_id(&conn, &uid).unwrap());

        assert_token_and_session_refused(token, &sid).await;
    }

    #[tokio::test]
    async fn token_of_a_deleted_user_stays_dead_when_the_id_returns() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let uid = insert_user(&conn, "admin");
        let token = "token_of_a_recreated_user";
        insert_token_for_user(&conn, "admin", &sha256_hex(token.as_bytes()), Some(&uid));
        let expires = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let sid = insert_session(&conn, &uid, &expires);
        assert!(identities::users::delete_by_id(&conn, &uid).unwrap());
        identities::users::insert(
            &conn,
            &identities::users::NewUser {
                id: &uid,
                username: "reborn",
                password_hash: "h",
                role: "admin",
                now: "2026-01-01T00:00:00Z",
            },
        )
        .unwrap();

        assert_token_and_session_refused(token, &sid).await;
    }

    #[tokio::test]
    async fn require_auth_accepts_loopback_token_fast_path() {
        auth::loopback_token::set_for_tests("x-lb-fixture".into());
        let req = AxumReq::builder()
            .uri("/api/agents")
            .header(axum::http::header::AUTHORIZATION, "Bearer x-lb-fixture")
            .body(Body::empty())
            .unwrap();
        let resp = auth_router().oneshot(req).await.unwrap();
        if auth::loopback_token::get() == Some("x-lb-fixture") {
            assert_eq!(resp.status(), StatusCode::OK);
        }
    }

    struct StackProvider;

    impl contract::unit::UnitProvider for StackProvider {
        fn name(&self) -> &'static str {
            "check-tool-role-unit"
        }
        fn declarations(&self) -> Vec<contract::unit::KindDeclaration> {
            use contract::unit::{ActionDecl, KindDeclaration, Verb, VerbDecl};
            vec![KindDeclaration {
                kind: "ctr_stack".into(),
                backup_spec: None,
                verbs: vec![
                    VerbDecl::list(),
                    VerbDecl {
                        verb: Verb::Update,
                        query_schema: None,
                        actions: vec![ActionDecl {
                            action: "label_volumes".into(),
                            payload_schema: None,
                            response_schema: None,
                        }],
                    },
                ],
            }]
        }
        fn units(
            &self,
        ) -> contract::BoxFuture<'_, anyhow::Result<Vec<contract::unit::UnitDescriptor>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn invoke(
            &self,
            _args: contract::unit::VerbArgs,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::unit::VerbOutcome>> {
            Box::pin(async { anyhow::bail!("not reached") })
        }
    }

    fn admin_with_live_session(conn: &db::Conn) -> (String, String) {
        let uid = insert_user(conn, "admin");
        let expires = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let sid = insert_session(conn, &uid, &expires);
        (uid, sid)
    }

    async fn status_with(name: &str, value: String) -> StatusCode {
        let req = AxumReq::builder()
            .uri("/api/agents")
            .header(name, value)
            .body(Body::empty())
            .unwrap();
        auth_router().oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn revoked_token_is_rejected_immediately_despite_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let token = "token_revoked_while_cached";
        let id = insert_token(&conn, "admin", &sha256_hex(token.as_bytes()), None);
        let bearer = || format!("Bearer {token}");

        assert_eq!(status_with("authorization", bearer()).await, StatusCode::OK);
        assert_eq!(status_with("authorization", bearer()).await, StatusCode::OK);
        assert!(auth::api_tokens::revoke(&conn, &id).unwrap());
        assert_eq!(
            status_with("authorization", bearer()).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn revoked_session_is_rejected_immediately_despite_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let (_, sid) = admin_with_live_session(&conn);
        let cookie = || format!("{SESSION_COOKIE}={sid}");

        assert_eq!(status_with("cookie", cookie()).await, StatusCode::OK);
        assert!(auth::sessions::revoke(&conn, &sid, &utils::time::now_rfc3339()).unwrap());
        assert_eq!(
            status_with("cookie", cookie()).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn bearer_auth_resolves_token_user_and_caller_in_one_lookup_then_caches() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let uid = insert_user(&conn, "admin");
        let token = "bound_token_single_lookup";
        insert_token_for_user(&conn, "admin", &sha256_hex(token.as_bytes()), Some(&uid));
        let key = format!("token:{}", sha256_hex(token.as_bytes()));
        let lookups = || {
            CREDENTIAL_LOOKUPS
                .lock()
                .unwrap()
                .get(&key)
                .copied()
                .unwrap_or_default()
        };
        let before = lookups();

        let resolved = try_token_auth(token).await.unwrap();
        assert_eq!(resolved.caller.unwrap().user_id, uid);
        assert_eq!(lookups(), before + 1);

        assert!(try_token_auth(token).await.is_some());
        assert_eq!(lookups(), before + 1);
    }

    #[test]
    fn touch_is_due_at_most_once_per_interval_per_credential() {
        assert!(touch_due("token:throttle-a".into()));
        assert!(!touch_due("token:throttle-a".into()));
        assert!(touch_due("token:throttle-b".into()));
    }

    fn writer_in_another_process(db_guard: &DbPathGuard) -> db::Conn {
        db::open_unencrypted(db_guard).unwrap()
    }

    #[tokio::test]
    async fn token_deleted_by_another_writer_is_rejected_on_the_next_request() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let uid = insert_user(&conn, "admin");
        let token = "token_deleted_by_cli";
        insert_token_for_user(&conn, "admin", &sha256_hex(token.as_bytes()), Some(&uid));
        let bearer = || format!("Bearer {token}");
        assert_eq!(status_with("authorization", bearer()).await, StatusCode::OK);

        writer_in_another_process(&db_guard)
            .execute("DELETE FROM api_tokens", [])
            .unwrap();
        assert_eq!(
            status_with("authorization", bearer()).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn role_demotion_by_another_writer_rejects_the_admin_token_on_the_next_request() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let uid = insert_user(&conn, "admin");
        let token = "token_of_user_demoted_by_cli";
        insert_token_for_user(&conn, "admin", &sha256_hex(token.as_bytes()), Some(&uid));
        assert_eq!(try_token_auth(token).await.unwrap().ident.role, "admin");

        writer_in_another_process(&db_guard)
            .execute("UPDATE users SET role = 'read-only' WHERE id = ?1", [&uid])
            .unwrap();
        assert!(try_token_auth(token).await.is_none());
    }

    #[tokio::test]
    async fn password_reset_by_another_writer_rejects_the_session_on_the_next_request() {
        let dir = tempfile::tempdir().unwrap();
        let db_guard = override_default_db(&dir);
        let conn = db::open_unencrypted(&db_guard).unwrap();
        let (uid, sid) = admin_with_live_session(&conn);
        let cookie = || format!("{SESSION_COOKIE}={sid}");
        assert_eq!(status_with("cookie", cookie()).await, StatusCode::OK);

        let cli = writer_in_another_process(&db_guard);
        let now = utils::time::now_rfc3339();
        assert!(identities::users::set_password_hash(&cli, &uid, "new_hash", &now).unwrap());
        auth::sessions::revoke_all_for_user(&cli, &uid, &now).unwrap();
        assert_eq!(
            status_with("cookie", cookie()).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn credential_generation_moves_only_on_credential_changes() {
        let (_d, c) = test_db();
        let uid = insert_user(&c, "admin");
        let expires = utils::time::now()
            .plus(std::time::Duration::from_hours(1))
            .to_rfc3339();
        let sid = insert_session(&c, &uid, &expires);
        let token_id = insert_token(&c, "admin", "unused_hash", None);
        let generation = || auth::credential_generation::current(&c).unwrap();
        let start = generation();

        let now = utils::time::now_rfc3339();
        auth::sessions::touch(&c, &sid, &now, &expires).unwrap();
        auth::api_tokens::touch(&c, &token_id, &now).unwrap();
        identities::users::set_email(&c, &uid, None, &now).unwrap();
        assert_eq!(generation(), start);

        assert!(auth::sessions::revoke(&c, &sid, &now).unwrap());
        assert!(generation() > start);
    }

    #[test]
    fn session_debug_redacts_the_session_id() {
        let kind = AuthKind::Session {
            session_id: "secret-session-id".into(),
            user_id: "u1".into(),
            username: "tester".into(),
        };
        let rendered = format!("{kind:?}");
        assert!(!rendered.contains("secret-session-id"));
        assert!(rendered.contains("tester"));
    }
}
