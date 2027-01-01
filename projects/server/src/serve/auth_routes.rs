use axum::{
    Json,
    extract::{ConnectInfo, Request},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::net::SocketAddr;

use crate::serve::middleware::{AuthIdentity, AuthKind, TlsTransport};

const fn error_kind(status: StatusCode) -> contract::ErrorKind {
    match status.as_u16() {
        400 => contract::ErrorKind::Invalid,
        401 => contract::ErrorKind::Unauthorized,
        403 => contract::ErrorKind::Forbidden,
        404 => contract::ErrorKind::NotFound,
        409 => contract::ErrorKind::Conflict,
        429 => contract::ErrorKind::RateLimited,
        503 => contract::ErrorKind::Unavailable,
        _ => contract::ErrorKind::Internal,
    }
}

pub(crate) fn err(status: StatusCode, msg: &str) -> Response {
    let body = contract::api::ApiError {
        code: error_kind(status),
        message: msg.into(),
        remediation: Vec::new(),
        detail: None,
    };
    (status, Json(body)).into_response()
}

pub(crate) fn too_many_requests(msg: &str, retry_after_secs: u64) -> Response {
    let mut resp = err(StatusCode::TOO_MANY_REQUESTS, msg);
    if let Ok(v) = retry_after_secs.to_string().parse() {
        resp.headers_mut().insert(header::RETRY_AFTER, v);
    }
    resp
}

fn internal(subject: &str, e: impl std::fmt::Display) -> Response {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        &contract::refusal::internal_error(subject, &format!("{e:#}")),
    )
}

#[derive(Debug)]
pub struct NativeSigninParams {
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
    pub code_challenge_method: Option<String>,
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
            client: None,
        },
    )
}

pub const NATIVE_CLIENT_MARKER: &str = "native";

#[orca::object(deserialize_only, no_schema, verbatim, no_clone)]
pub struct NativeSigninStartQuery {
    pub client: String,
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
    pub code_challenge_method: Option<String>,
}

#[orca::object(deserialize_only, no_schema, verbatim, no_clone)]
pub struct NativeSigninDecision {
    pub redirect_uri: String,
    pub state: String,
    pub code_challenge: String,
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
    };
    let native = match native_authorize(&conn, &params) {
        Ok(native) => native,
        Err(e) => return Some(err(StatusCode::BAD_REQUEST, &e.to_string())),
    };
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
    let tls = req.extensions().get::<TlsTransport>().copied();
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
    };
    let native = match native_authorize(&conn, &params) {
        Ok(native) => native,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    if !native.consent_matches(&session_id, &form.csrf) {
        return err(
            StatusCode::FORBIDDEN,
            "the sign-in confirmation expired or belongs to another session; start again",
        );
    }
    match form.decision.as_str() {
        DENY => redirect_to(native.denied_location()),
        ALLOW => {
            let insecure = peer
                .is_some_and(|ConnectInfo(p)| auth::signin::insecure_transport(p, tls.is_some()));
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

#[orca::object(deserialize_only, no_schema, verbatim, no_clone)]
pub struct LoginApprovalQuery {
    pub code: String,
}

#[orca::object(deserialize_only, no_schema, verbatim, no_clone)]
pub struct LoginApprovalDecision {
    pub code: String,
    pub csrf: String,
    pub decision: String,
}

fn approval_csrf(session_id: &str, code: &str) -> String {
    utils::hash::sha256_hex(
        format!(
            "login-approval:{session_id}:{}",
            auth::login_approval::code_hash(code)
        )
        .as_bytes(),
    )
}

fn html_page(title: &str, body: &str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!(
            r#"<!doctype html><html><head><meta charset="utf-8"><title>{title}</title></head><body><h1>{title}</h1>{body}</body></html>"#
        ),
    )
        .into_response()
}

fn well_formed_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 16
        && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub fn login_approval_page(req: &Request) -> Response {
    let Ok(axum::extract::Query(query)) =
        axum::extract::Query::<LoginApprovalQuery>::try_from_uri(req.uri())
    else {
        return err(StatusCode::BAD_REQUEST, "the approval link has no code");
    };
    if !well_formed_code(&query.code) {
        return err(StatusCode::BAD_REQUEST, "the approval code is malformed");
    }
    let Some((session_id, _, username)) = session_of(req) else {
        return redirect_to(format!(
            "{}?next=%2Fsignin%2Fapprove%3Fcode%3D{}",
            mesh::discovery::SIGNIN_PATH,
            query.code
        ));
    };
    let approval = match auth::login_approval::pending(&query.code) {
        Ok(Some(approval)) => approval,
        Ok(None) => {
            return html_page(
                "Sign-in request not found",
                "<p>It expired or was already answered. Start the sign-in again.</p>",
            );
        }
        Err(e) => return internal("auth.login_approval_page", e),
    };
    let fields = [
        hidden("code", &query.code),
        hidden("csrf", &approval_csrf(&session_id, &query.code)),
    ]
    .concat();
    html_page(
        "Approve sign-in?",
        &format!(
            r#"<p>{client} asks to sign in as {user}. Approve only if it shows the code <strong>{code}</strong>.</p><form method="post" action="{APPROVE}">{fields}<button type="submit" name="decision" value="{ALLOW}">Approve</button> <button type="submit" name="decision" value="{DENY}">Deny</button></form>"#,
            client = approval.client.label(),
            user = html_escape(&username),
            code = html_escape(&query.code),
            APPROVE = auth::login_approval::APPROVE_PATH,
        ),
    )
}

pub async fn login_approval_decide(req: Request) -> Response {
    use axum::extract::FromRequest as _;
    if !same_origin_post(req.headers()) {
        return err(
            StatusCode::FORBIDDEN,
            "the approval must come from this server's own page",
        );
    }
    let Some((session_id, user_id, _)) = session_of(&req) else {
        return err(StatusCode::FORBIDDEN, "sign in before approving a sign-in");
    };
    let req =
        req.map(|b| axum::body::Body::new(http_body_util::Limited::new(b, MAX_DECISION_BYTES)));
    let Ok(axum::Form(form)) = axum::Form::<LoginApprovalDecision>::from_request(req, &()).await
    else {
        return err(StatusCode::BAD_REQUEST, "the approval is malformed");
    };
    let expected = approval_csrf(&session_id, &form.code);
    if !bool::from(subtle::ConstantTimeEq::ct_eq(
        expected.as_bytes(),
        form.csrf.as_bytes(),
    )) {
        return err(
            StatusCode::FORBIDDEN,
            "the approval belongs to another session; open the link again",
        );
    }
    let decided = match form.decision.as_str() {
        ALLOW => auth::login_approval::approve(&form.code, &session_id, &user_id).map(|()| {
            (
                "Sign-in approved",
                "<p>Return to where you started the sign-in.</p>",
            )
        }),
        DENY => auth::login_approval::deny(&form.code)
            .map(|()| ("Sign-in denied", "<p>No session was created.</p>")),
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "decision must be `allow` or `deny`",
            );
        }
    };
    match decided {
        Ok((title, body)) => html_page(title, body),
        Err(e) => e.downcast_ref::<contract::OrcaError>().map_or_else(
            || internal("auth.login_approval_decide", &e),
            |orca| {
                err(
                    StatusCode::from_u16(orca.kind.http_status())
                        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    &orca.message,
                )
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn body_string(resp: Response) -> String {
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .expect("read body");
        String::from_utf8(bytes.to_vec()).expect("utf8 body")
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

    fn remote() -> ConnectInfo<SocketAddr> {
        ConnectInfo(SocketAddr::from(([203, 0, 113, 9], 40000)))
    }

    fn seed_user(conn: &db::Conn, username: &str, password: &str, role: &str) -> String {
        let hash = auth::password::hash_password(password).expect("hash");
        let id = utils::id::new();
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
        let mut builder = Request::builder().method("POST").uri("/signin").header(
            header::CONTENT_TYPE,
            utils::mime::ContentType::Form.as_str(),
        );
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
            let exchanged = auth::native_signin::redeem(
                &code,
                "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
                auth::native_signin::DEFAULT_REDIRECT_URI,
            )
            .is_ok();
            (allowed, denied, exchanged)
        })
        .await;
        assert!(allowed.starts_with("keelhaven://signin?code="), "{allowed}");
        assert!(allowed.ends_with("&state=st8"), "{allowed}");
        assert_eq!(denied, "keelhaven://signin?error=access_denied&state=st8");
        assert!(exchanged);
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn a_decision_without_a_valid_csrf_token_or_from_another_site_is_refused() {
        let db_path = scratch_db_path("signin-consent-refuse");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let user = seed_user(&conn, "carol", "password1", "member");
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

    fn approval_request(
        method: &str,
        uri: &str,
        form: Option<String>,
        user_id: Option<&str>,
    ) -> Request {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("sec-fetch-site", "same-origin");
        if form.is_some() {
            builder = builder.header(
                header::CONTENT_TYPE,
                utils::mime::ContentType::Form.as_str(),
            );
        }
        with_session(
            builder
                .body(form.map_or_else(axum::body::Body::empty, axum::body::Body::from))
                .unwrap(),
            user_id,
        )
    }

    fn approval_decision(code: &str, csrf: &str, decision: &str) -> String {
        format!("code={code}&csrf={csrf}&decision={decision}")
    }

    fn pending_code() -> String {
        auth::login_approval::open(
            auth::login_approval::LoginClient::Cli,
            auth::login_approval::APPROVAL_TTL,
        )
        .unwrap()
        .0
    }

    async fn decided_status(
        code: &str,
        csrf: &str,
        decision: &str,
        user: &str,
    ) -> (StatusCode, String) {
        let resp = login_approval_decide(approval_request(
            "POST",
            auth::login_approval::APPROVE_PATH,
            Some(approval_decision(code, csrf, decision)),
            Some(user),
        ))
        .await;
        let status = resp.status();
        (status, body_string(resp).await)
    }

    #[tokio::test]
    async fn the_approval_page_sends_a_signed_out_browser_to_sign_in_first() {
        let db_path = scratch_db_path("approve-signed-out");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let code = pending_code();
            let resp = login_approval_page(&approval_request(
                "GET",
                &format!("{}?code={code}", auth::login_approval::APPROVE_PATH),
                None,
                None,
            ));
            assert_eq!(resp.status(), StatusCode::SEE_OTHER);
            assert_eq!(
                resp.headers()[header::LOCATION],
                format!("/signin?next=%2Fsignin%2Fapprove%3Fcode%3D{code}").as_str()
            );
        })
        .await;
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn the_approval_page_shows_the_code_and_the_asking_client() {
        let db_path = scratch_db_path("approve-page");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let code = pending_code();
            let resp = login_approval_page(&approval_request(
                "GET",
                &format!("{}?code={code}", auth::login_approval::APPROVE_PATH),
                None,
                Some("u1"),
            ));
            assert_eq!(resp.status(), StatusCode::OK);
            let html = body_string(resp).await;
            assert!(html.contains(&code), "{html}");
            assert!(
                html.contains("the orca CLI asks to sign in as carol"),
                "{html}"
            );
            assert!(html.contains(&approval_csrf("s1", &code)), "{html}");
        })
        .await;
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn allowing_approves_once_and_a_second_answer_conflicts() {
        let db_path = scratch_db_path("approve-allow");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let user = seed_user(&conn, "carol", "password1", "member");
            let code = pending_code();
            let csrf = approval_csrf("s1", &code);
            let (status, html) = decided_status(&code, &csrf, ALLOW, &user).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            assert!(html.contains("Sign-in approved"), "{html}");
            assert!(auth::login_approval::pending(&code).unwrap().is_none());
            let (again, _) = decided_status(&code, &csrf, DENY, &user).await;
            assert_eq!(again, StatusCode::CONFLICT);
        })
        .await;
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn denying_answers_without_a_session() {
        let db_path = scratch_db_path("approve-deny");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let user = seed_user(&conn, "carol", "password1", "member");
            let code = pending_code();
            let (status, html) =
                decided_status(&code, &approval_csrf("s1", &code), DENY, &user).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            assert!(html.contains("Sign-in denied"), "{html}");
        })
        .await;
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn a_bad_csrf_token_is_forbidden_and_an_unknown_code_is_not_found() {
        let db_path = scratch_db_path("approve-refuse");
        let cleanup = db_path.clone();
        db::with_db_path(db_path, async move {
            let conn = db::open_default().unwrap();
            let user = seed_user(&conn, "carol", "password1", "member");
            let code = pending_code();
            let (forged, _) = decided_status(&code, &"0".repeat(64), ALLOW, &user).await;
            assert_eq!(forged, StatusCode::FORBIDDEN);
            assert!(auth::login_approval::pending(&code).unwrap().is_some());
            let unknown = "ZZZZ-ZZZZ";
            let (missing, _) =
                decided_status(unknown, &approval_csrf("s1", unknown), ALLOW, &user).await;
            assert_eq!(missing, StatusCode::NOT_FOUND);
        })
        .await;
        std::fs::remove_file(cleanup).ok();
    }

    #[tokio::test]
    async fn err_body_is_the_error_component() {
        let resp = too_many_requests("slow down", 7);
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(resp.headers()[header::RETRY_AFTER], "7");
        let body: contract::api::ApiError = serde_json::from_str(&body_string(resp).await).unwrap();
        assert_eq!(body.code, contract::ErrorKind::RateLimited);
        assert_eq!(body.message, "slow down");
    }
}
