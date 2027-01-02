use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use contract::api::{Mutation, NoFilter, NoSortKey};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{
    Carry, FollowUp, NoStore, Resource, ResourceDecl, StdinField, SubResource, SubResourceDecl,
};
use contract::roles::RoleName;
use contract::transport::{CallerTransport, FreshFactors};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;
use utils::sync::LockExt;

use crate::throttle::{CheckOutcome, InviteThrottle};

pub const SESSION_COOKIE: &str = "orca_session";
pub const SESSION_TTL: Duration = Duration::from_hours(720);
pub const INSECURE_SESSION_TTL: Duration = Duration::from_hours(12);
pub const INSECURE_LOGIN_SETTING: &str = "auth.insecure_login_enabled";
pub const LOCAL_LOGIN_SETTING: &str = "auth.local_login_enabled";
pub const CURRENT: &str = "current";
const FRESH_FACTOR_TTL: Duration = Duration::from_mins(5);
const MAX_FRESH_SESSIONS: usize = 4096;

#[must_use]
pub const fn session_ttl(insecure: bool) -> Duration {
    if insecure {
        INSECURE_SESSION_TTL
    } else {
        SESSION_TTL
    }
}

pub static INVITE_FAILURES: LazyLock<InviteThrottle> = LazyLock::new(InviteThrottle::default);

static CODE_FAILURES: LazyLock<InviteThrottle> = LazyLock::new(InviteThrottle::default);

static SECOND_FACTOR_FAILURES: LazyLock<InviteThrottle> = LazyLock::new(InviteThrottle::default);

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "How a session is signed in: `web` sets the browser cookie, `client` returns a Bearer token for a named client, `native` returns the one-time-code redirect of a native sign-in, `code` redeems that code with the PKCE verifier, `host` writes this host's CLI session, and `passkey` signs in with a passkey and sets the browser cookie."
)]
pub enum SessionKind {
    Web,
    Client,
    Native,
    Code,
    Host,
    Passkey,
}

#[orca::object(
    omit_empty,
    description = "A signed-in session: who it is, how it was signed in and when it expires. It is addressed as `current`.",
    resource = "sessions",
    view(nav = false),
    verbs(create, get, patch, delete),
    sub(step_up = SessionStepUp, second_factor = SessionSecondFactor, password = SessionPassword)
)]
pub struct OrcaSession {
    pub kind: SessionKind,
    pub user_id: String,
    pub username: String,
    pub role: RoleName,
    #[orca(optional)]
    #[schemars(with = "Option<utils::time::Timestamp>")]
    pub expires_at: Option<String>,
    #[orca(
        optional,
        description = "The client a `client` or `code` session is bound to."
    )]
    pub client: Option<String>,
    #[orca(
        default,
        description = "The client was named by a native sign-in, not by the caller."
    )]
    pub client_verified: bool,
    #[orca(default, description = "Signed in over plain http: a short session.")]
    pub insecure: bool,
    #[orca(
        optional,
        description = "The Bearer token of a `client` or `code` session; returned only by the create that makes it."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub token: Option<String>,
    #[orca(
        optional,
        description = "A `native` sign-in: `redirect_uri` with the one-time `code` and the `state`."
    )]
    pub redirect: Option<String>,
    #[orca(optional, description = "The active profile.")]
    pub profile: Option<String>,
    #[orca(default)]
    pub second_factor_enrollment: SecondFactorEnrollment,
    #[orca(
        optional,
        description = "A `passkey` sign-in's `begin`: the ceremony to finish; the user fields are empty."
    )]
    pub challenge: Option<crate::passkeys::PasskeyChallenge>,
    #[orca(
        optional,
        description = "A `host` sign-in's start: where to approve it and the code to match; the user fields are empty."
    )]
    pub approval: Option<crate::login_approval::LoginApprovalPrompt>,
    #[orca(default, description = "Every role the caller's role satisfies.")]
    pub roles: Vec<RoleName>,
    #[orca(default, description = "The profiles the caller belongs to, by name.")]
    pub groups: Vec<String>,
    #[orca(
        default,
        description = "The operations this caller's role may call, per resource, as the endpoints enforce them."
    )]
    pub capabilities: Vec<tool_registry::capabilities::ResourceCapability>,
    #[orca(default)]
    pub fresh: SessionFreshness,
    #[orca(default)]
    pub theme: Theme,
}

#[orca::object(
    copy,
    eq,
    default,
    description = "Which fresh factors this session holds now; an operation marked `stepUp` or `secondFactor` needs the matching one."
)]
pub struct SessionFreshness {
    #[orca(default)]
    pub step_up: bool,
    #[orca(default)]
    pub second_factor: bool,
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "The caller's colour scheme: `system` follows the device."
)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Whether this user still has to enrol a second factor."
)]
pub enum SecondFactorEnrollment {
    #[default]
    #[orca(description = "Enrolled, or the second-factor policy does not cover this user.")]
    Settled,
    #[orca(
        description = "The second-factor policy covers this user and no factor is enrolled yet."
    )]
    Required,
}

#[orca::object(args, no_default, description = "Address the caller's own session.")]
pub struct SessionKey {
    #[arg(long, default_value = CURRENT)]
    #[orca(description = "Always `current`.")]
    pub id: String,
}

#[orca::object(
    args,
    no_debug,
    no_default,
    description = "A sign-in. `web`, `client`, `native` and `host` take `username` and `password`; `host` without them starts an approval in a signed-in browser (naming `approvalClient`) and returns `approval`, and `host` with that `code` and `pollSecret` waits for the answer; `client` adds `client`; `native` adds the PKCE request; `code` takes `code`, `codeVerifier` and `redirectUri`; `passkey` takes `phase`, and on `finish` `ceremony` and `credential`."
)]
pub struct SessionDraft {
    #[arg(long, value_enum)]
    pub kind: SessionKind,
    #[arg(long)]
    #[orca(optional)]
    pub username: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "Write-only: it is never returned.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub password: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The client a `client` session or `native` sign-in is for."
    )]
    pub client: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "A native redirect on the allowlist (`auth.native_redirect_uris`)."
    )]
    pub redirect_uri: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "1-256 URL-unreserved characters, echoed on the redirect."
    )]
    pub state: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "base64url SHA-256 of the PKCE verifier.")]
    pub code_challenge: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "`S256`, the only method.")]
    pub code_challenge_method: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "The one-time code of a native sign-in.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub code: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "The PKCE verifier of that code.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub code_verifier: Option<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "Sign in over plain http after the user accepts the warning."
    )]
    pub insecure_ok: bool,
    #[arg(long, value_enum)]
    #[orca(optional, description = "A `passkey` sign-in's phase.")]
    pub phase: Option<crate::passkeys::PasskeyPhase>,
    #[arg(long)]
    #[orca(optional, description = "The ceremony `begin` returned.")]
    pub ceremony: Option<String>,
    #[arg(long, value_parser = contract::api::parse_json::<crate::passkeys::PasskeyCredential>)]
    #[orca(
        optional,
        description = "The browser's reply to `navigator.credentials.get`."
    )]
    pub credential: Option<crate::passkeys::PasskeyCredential>,
    #[arg(long, value_enum)]
    #[orca(
        optional,
        description = "The client starting a `host` sign-in by approval, shown on the approval page."
    )]
    pub approval_client: Option<crate::login_approval::LoginClient>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The `pollSecret` an approval start returned; waiting on its `code` needs it."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub poll_secret: Option<String>,
}

impl std::fmt::Debug for SessionDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionDraft")
            .field("kind", &self.kind)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("client", &self.client)
            .field("redirect_uri", &self.redirect_uri)
            .field("code", &"<redacted>")
            .field("poll_secret", &"<redacted>")
            .field("code_verifier", &"<redacted>")
            .field("insecure_ok", &self.insecure_ok)
            .finish_non_exhaustive()
    }
}

#[orca::object(args, default, description = "The session fields to set.")]
pub struct SessionChanges {
    #[arg(long)]
    #[orca(optional, description = "The profile to make active, by id.")]
    pub profile: Option<String>,
    #[arg(long, value_enum)]
    #[orca(optional)]
    pub theme: Option<Theme>,
}

#[orca::object(
    args,
    no_debug,
    no_default,
    description = "The caller's password, proven again."
)]
pub struct SessionProof {
    #[arg(long)]
    #[orca(description = "Write-only: it is never returned.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub password: String,
}

impl std::fmt::Debug for SessionProof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionProof")
            .field("password", &"<redacted>")
            .finish()
    }
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "How a second factor is proven. `totp` takes an authenticator code; `recovery_code` spends one recovery code; `passkey` runs a passkey ceremony, which also counts as a step-up."
)]
pub enum SecondFactorMethod {
    Totp,
    RecoveryCode,
    Passkey,
}

#[orca::object(
    args,
    no_debug,
    no_default,
    description = "A second-factor proof by `method`: a `code` for `totp` and `recovery_code`, or a passkey `phase` with, on `finish`, `ceremony` and `credential`."
)]
pub struct SecondFactorProof {
    #[arg(long, value_enum)]
    pub method: SecondFactorMethod,
    #[arg(long)]
    #[orca(
        optional,
        description = "A TOTP or recovery code. Write-only: it is never returned."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub code: Option<String>,
    #[arg(long, value_enum)]
    #[orca(optional)]
    pub phase: Option<crate::passkeys::PasskeyPhase>,
    #[arg(long)]
    #[orca(optional)]
    pub ceremony: Option<String>,
    #[arg(long, value_parser = contract::api::parse_json::<crate::passkeys::PasskeyCredential>)]
    #[orca(optional)]
    pub credential: Option<crate::passkeys::PasskeyCredential>,
}

impl std::fmt::Debug for SecondFactorProof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecondFactorProof")
            .field("method", &self.method)
            .field("code", &self.code.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

#[orca::object(
    args,
    no_debug,
    no_default,
    description = "The current password and the new one."
)]
pub struct PasswordChange {
    #[arg(long)]
    #[orca(description = "Write-only: it is never returned.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub current_password: String,
    #[arg(long)]
    #[orca(description = "At least 8 characters. Write-only: it is never returned.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub new_password: String,
}

impl std::fmt::Debug for PasswordChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PasswordChange")
            .field("current_password", &"<redacted>")
            .field("new_password", &"<redacted>")
            .finish()
    }
}

#[orca::object(description = "A fresh factor on the session and when it lapses.")]
pub struct SessionStepUp {
    pub fresh_until: String,
}

#[orca::object(
    omit_empty,
    description = "A fresh second factor on the session and when it lapses, or a passkey `begin`'s challenge."
)]
pub struct SessionSecondFactor {
    #[orca(optional)]
    pub fresh_until: Option<String>,
    #[orca(optional)]
    pub challenge: Option<crate::passkeys::PasskeyChallenge>,
}

#[orca::object(copy, description = "The password was changed.")]
pub struct SessionPassword {
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginTransport {
    Loopback,
    Tls,
    PlainHttp,
}

impl LoginTransport {
    const fn of(transport: Option<&CallerTransport>) -> Self {
        match transport {
            None => Self::Loopback,
            Some(t) if t.peer.ip().is_loopback() => Self::Loopback,
            Some(t) if t.tls => Self::Tls,
            Some(_) => Self::PlainHttp,
        }
    }

    const fn insecure(self) -> bool {
        matches!(self, Self::PlainHttp)
    }
}

#[must_use]
pub const fn insecure_transport(peer: std::net::SocketAddr, tls: bool) -> bool {
    !peer.ip().is_loopback() && !tls
}

fn insecure_logins_enabled() -> bool {
    crate::settings::flag(INSECURE_LOGIN_SETTING, "true")
}

fn login_transport(ctx: &ToolCtx, insecure_ok: bool) -> anyhow::Result<LoginTransport> {
    let transport = LoginTransport::of(ctx.transport().as_ref());
    if transport.insecure() && !insecure_ok && !insecure_logins_enabled() {
        return Err(OrcaError::forbidden(
            "sign-in over plain http needs `insecure_ok: true` after the user accepts the warning",
        )
        .into());
    }
    Ok(transport)
}

#[must_use]
pub fn session_cookie_value(session_id: &str, ttl: Duration) -> String {
    format!(
        "{SESSION_COOKIE}={session_id}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax",
        ttl.as_secs(),
    )
}

#[must_use]
pub fn clear_cookie_value() -> String {
    format!("{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax")
}

pub(crate) fn client_ip(
    ctx: &ToolCtx,
    trusted: &crate::client_addr::TrustedProxies,
) -> crate::client_addr::ClientIp {
    let transport = ctx.transport();
    let peer = transport
        .as_ref()
        .map_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), |t| {
            t.peer.ip()
        });
    crate::client_addr::client_ip(
        peer,
        transport
            .iter()
            .flat_map(|t| t.forwarded_for.iter().map(String::as_str)),
        trusted,
    )
}

pub(crate) fn client_key(ctx: &ToolCtx) -> String {
    crate::client_addr::throttle_key(client_ip(ctx, &crate::client_addr::TrustedProxies::load()).ip)
}

pub(crate) fn throttled(ctx: &ToolCtx, msg: &str, retry_after_secs: u64) -> anyhow::Error {
    ctx.reply_header("retry-after", retry_after_secs.to_string());
    OrcaError::rate_limited(msg).into()
}

pub(crate) fn failure_counted(
    throttle: &InviteThrottle,
    key: &str,
    ctx: &ToolCtx,
) -> anyhow::Result<()> {
    match throttle.failure(key) {
        CheckOutcome::Throttled { retry_after_secs } => {
            Err(throttled(ctx, "too many signin attempts", retry_after_secs))
        }
        CheckOutcome::Allowed => Ok(()),
    }
}

pub(crate) fn throttled_first<T>(
    throttle: &InviteThrottle,
    keys: &[&str],
    ctx: &ToolCtx,
    attempt: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if let Some(retry_after_secs) = keys.iter().find_map(|key| match throttle.refusal(key) {
        CheckOutcome::Throttled { retry_after_secs } => Some(retry_after_secs),
        CheckOutcome::Allowed => None,
    }) {
        return Err(throttled(ctx, "too many signin attempts", retry_after_secs));
    }
    attempt().or_else(|e| {
        let counted: Vec<_> = keys
            .iter()
            .map(|key| failure_counted(throttle, key, ctx))
            .collect();
        counted.into_iter().collect::<anyhow::Result<()>>()?;
        Err(e)
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SessionUser<'a> {
    pub user_id: &'a str,
    pub username: &'a str,
    pub role: &'a str,
}

pub(crate) fn signed_in(kind: SessionKind, user: SessionUser<'_>) -> anyhow::Result<OrcaSession> {
    Ok(OrcaSession {
        kind,
        user_id: user.user_id.to_owned(),
        username: user.username.to_owned(),
        role: RoleName::parse(user.role)?,
        expires_at: None,
        client: None,
        client_verified: false,
        insecure: false,
        token: None,
        redirect: None,
        profile: None,
        second_factor_enrollment: SecondFactorEnrollment::Settled,
        challenge: None,
        approval: None,
        roles: Vec::new(),
        groups: Vec::new(),
        capabilities: Vec::new(),
        fresh: SessionFreshness::default(),
        theme: Theme::default(),
    })
}

fn credentials(draft: &SessionDraft) -> anyhow::Result<(&str, &str)> {
    match (draft.username.as_deref(), draft.password.as_deref()) {
        (Some(username), Some(password)) if !username.trim().is_empty() && !password.is_empty() => {
            Ok((username, password))
        }
        (username, password) => Err(OrcaError::invalid_field(
            first_missing(&[("username", username), ("password", password)]),
            "give a username and a password",
        )),
    }
}

fn verified_user(
    ctx: &ToolCtx,
    draft: &SessionDraft,
) -> anyhow::Result<identities::users::UserAuth> {
    let (username, password) = credentials(draft)?;
    let ip = client_key(ctx);
    match crate::login::verify_credentials(&ip, username, password)? {
        crate::login::VerifyOutcome::Verified(row) => {
            tracing::info!(ip = %ip, username = %row.username, user_id = %row.id, "signin ok");
            Ok(row)
        }
        crate::login::VerifyOutcome::Throttled { retry_after_secs } => {
            tracing::warn!(ip = %ip, username = %username, retry_after_secs, "signin throttled");
            Err(throttled(ctx, "too many signin attempts", retry_after_secs))
        }
        crate::login::VerifyOutcome::Invalid => {
            tracing::warn!(ip = %ip, username = %username, "signin failed: invalid credentials");
            Err(OrcaError::unauthorized("invalid credentials").into())
        }
    }
}

fn new_session_id() -> String {
    utils::id::new()
}

pub(crate) fn start_web_session(
    ctx: &ToolCtx,
    user: SessionUser<'_>,
    insecure: bool,
) -> anyhow::Result<OrcaSession> {
    let sid = new_session_id();
    let now = utils::time::now();
    let ttl = session_ttl(insecure);
    let expires_at = now.plus(ttl).to_rfc3339();
    crate::sessions::insert_for_client(&crate::sessions::NewSession {
        id: &sid,
        user_id: user.user_id,
        client: None,
        client_verified: false,
        insecure,
        now: &now.to_rfc3339(),
        expires_at: &expires_at,
    })?;
    let cookie = session_cookie_value(&sid, ttl);
    tracing::info!(set_cookie = %cookie.replacen(&sid, "<sid>", 1), "issuing session cookie");
    ctx.reply_header("set-cookie", cookie);
    ctx.reply_header("cache-control", "no-store".to_owned());
    let mut session = signed_in(SessionKind::Web, user)?;
    session.expires_at = Some(expires_at);
    session.insecure = insecure;
    Ok(session)
}

#[derive(Debug, Clone, Copy)]
struct ClientSession<'a> {
    kind: SessionKind,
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

fn start_client_session(
    ctx: &ToolCtx,
    user: SessionUser<'_>,
    cs: ClientSession<'_>,
) -> anyhow::Result<OrcaSession> {
    let sid = new_session_id();
    let now = utils::time::now();
    let expires_at = now.plus(session_ttl(cs.insecure)).to_rfc3339();
    crate::sessions::insert_for_client(&crate::sessions::NewSession {
        id: &sid,
        user_id: user.user_id,
        client: Some(cs.client),
        client_verified: cs.verified,
        insecure: cs.insecure,
        now: &now.to_rfc3339(),
        expires_at: &expires_at,
    })?;
    tracing::info!(user_id = %user.user_id, client = %client_label(cs.client, cs.verified), "client session issued");
    ctx.reply_header("cache-control", "no-store".to_owned());
    let mut session = signed_in(cs.kind, user)?;
    session.expires_at = Some(expires_at);
    session.client = Some(cs.client.to_owned());
    session.client_verified = cs.verified;
    session.insecure = cs.insecure;
    session.token = Some(sid);
    Ok(session)
}

fn session_path(ctx: &ToolCtx) -> std::path::PathBuf {
    ctx.config.app_dir.join("session")
}

fn stored_session(ctx: &ToolCtx) -> Option<String> {
    std::fs::read_to_string(session_path(ctx))
        .ok()
        .map(|sid| sid.trim().to_owned())
        .filter(|sid| !sid.is_empty())
}

pub(crate) fn write_host_session(ctx: &ToolCtx, sid: &str) -> anyhow::Result<()> {
    if let Some(prev) = stored_session(ctx).filter(|prev| prev != sid) {
        crate::sessions::revoke(&prev, &utils::time::now_rfc3339()).ok();
    }
    let path = session_path(ctx);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        utils::path::chmod_dir_owner_only(parent).ok();
    }
    std::fs::write(&path, sid)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(&path, perms)?;
    }
    Ok(())
}

pub(crate) fn host_sign_in_allowed(ctx: &ToolCtx) -> anyhow::Result<()> {
    if LoginTransport::of(ctx.transport().as_ref()) != LoginTransport::Loopback {
        return Err(OrcaError::forbidden("a `host` session is signed in on this host only").into());
    }
    if crate::settings::get(LOCAL_LOGIN_SETTING)?.is_some_and(|v| v == "false") {
        return Err(OrcaError::forbidden("local sign-in is turned off on this host").into());
    }
    Ok(())
}

fn start_host_session(ctx: &ToolCtx, user: SessionUser<'_>) -> anyhow::Result<OrcaSession> {
    host_sign_in_allowed(ctx)?;
    let sid = new_session_id();
    let now = utils::time::now();
    let expires_at = now
        .plus(Duration::from_secs(crate::auth::CLI_SESSION_TTL_SECS))
        .to_rfc3339();
    crate::sessions::insert(&sid, user.user_id, &now.to_rfc3339(), &expires_at)?;
    write_host_session(ctx, &sid)?;
    let mut session = signed_in(SessionKind::Host, user)?;
    session.expires_at = Some(expires_at);
    Ok(session)
}

fn first_missing(fields: &[(&'static str, Option<&str>)]) -> &'static str {
    fields
        .iter()
        .find(|(_, value)| value.is_none_or(|v| v.trim().is_empty()))
        .map_or("kind", |(field, _)| field)
}

fn native_authorize(draft: &SessionDraft) -> anyhow::Result<crate::native_signin::NativeAuthorize> {
    let (Some(redirect_uri), Some(state), Some(code_challenge)) = (
        draft.redirect_uri.as_deref(),
        draft.state.as_deref(),
        draft.code_challenge.as_deref(),
    ) else {
        return Err(OrcaError::invalid_field(
            first_missing(&[
                ("redirectUri", draft.redirect_uri.as_deref()),
                ("state", draft.state.as_deref()),
                ("codeChallenge", draft.code_challenge.as_deref()),
            ]),
            "a `native` sign-in needs `redirectUri`, `state` and `codeChallenge`",
        ));
    };
    crate::native_signin::NativeAuthorize::validate(
        &crate::native_signin::allowed_redirect_uris(),
        crate::native_signin::AuthorizeParams {
            redirect_uri,
            state,
            code_challenge,
            code_challenge_method: draft.code_challenge_method.as_deref(),
            client: draft.client.as_deref(),
        },
    )
    .map_err(|e| OrcaError::invalid(e.to_string()).into())
}

fn redeem_code(
    ctx: &ToolCtx,
    draft: &SessionDraft,
    transport: LoginTransport,
) -> anyhow::Result<OrcaSession> {
    let (Some(code), Some(verifier), Some(redirect_uri)) = (
        draft.code.as_deref(),
        draft.code_verifier.as_deref(),
        draft.redirect_uri.as_deref(),
    ) else {
        return Err(OrcaError::invalid_field(
            first_missing(&[
                ("code", draft.code.as_deref()),
                ("codeVerifier", draft.code_verifier.as_deref()),
                ("redirectUri", draft.redirect_uri.as_deref()),
            ]),
            "a `code` session needs `code`, `codeVerifier` and `redirectUri`",
        ));
    };
    let grant = match crate::native_signin::redeem(code, verifier, redirect_uri) {
        Ok(grant) => grant,
        Err(e) => {
            failure_counted(&CODE_FAILURES, &client_key(ctx), ctx)?;
            return Err(OrcaError::invalid(e.to_string()).into());
        }
    };
    let user =
        find_user(&grant.user_id)?.ok_or_else(|| OrcaError::invalid("user no longer exists"))?;
    start_client_session(
        ctx,
        SessionUser {
            user_id: &user.id,
            username: &user.username,
            role: &user.role,
        },
        ClientSession {
            kind: SessionKind::Code,
            client: &grant.client,
            verified: true,
            insecure: grant.insecure || transport.insecure(),
        },
    )
}

fn sign_in(draft: &SessionDraft, ctx: &ToolCtx) -> anyhow::Result<OrcaSession> {
    let transport = login_transport(ctx, draft.insecure_ok)?;
    if draft.kind == SessionKind::Code {
        return redeem_code(ctx, draft, transport);
    }
    if draft.kind == SessionKind::Passkey {
        return passkey_sign_in(ctx, draft, transport);
    }
    if draft
        .client
        .as_deref()
        .is_some_and(|c| !crate::native_signin::valid_client(c))
    {
        return Err(OrcaError::invalid(
            crate::native_signin::NativeSigninError::InvalidClient.to_string(),
        )
        .into());
    }
    let native = (draft.kind == SessionKind::Native)
        .then(|| native_authorize(draft))
        .transpose()?;
    let row = verified_user(ctx, draft)?;
    let user = SessionUser {
        user_id: &row.id,
        username: &row.username,
        role: &row.role,
    };
    match draft.kind {
        SessionKind::Web => start_web_session(ctx, user, transport.insecure()),
        SessionKind::Host => start_host_session(ctx, user),
        SessionKind::Client => {
            let client = draft.client.as_deref().ok_or_else(|| {
                OrcaError::invalid_field("client", "a `client` session names its client")
            })?;
            start_client_session(
                ctx,
                user,
                ClientSession {
                    kind: SessionKind::Client,
                    client,
                    verified: false,
                    insecure: transport.insecure(),
                },
            )
        }
        SessionKind::Native => {
            let native =
                native.ok_or_else(|| OrcaError::internal("native sign-in lost its request"))?;
            let location = native
                .issue_code(user.user_id, transport.insecure())
                .map_err(|e| throttled(ctx, &e.to_string(), 60))?;
            ctx.reply_header("cache-control", "no-store".to_owned());
            let mut session = signed_in(SessionKind::Native, user)?;
            session.redirect = Some(location);
            Ok(session)
        }
        SessionKind::Code | SessionKind::Passkey => {
            Err(OrcaError::internal("this sign-in is handled above").into())
        }
    }
}

fn passkey_sign_in(
    ctx: &ToolCtx,
    draft: &SessionDraft,
    transport: LoginTransport,
) -> anyhow::Result<OrcaSession> {
    use crate::passkeys::{self, PasskeyPhase, store::CeremonyKind};
    match draft.phase {
        Some(PasskeyPhase::Begin) => {
            let mut session = signed_in(
                SessionKind::Passkey,
                SessionUser {
                    user_id: "",
                    username: "",
                    role: RoleName::Any.as_str(),
                },
            )?;
            session.challenge = Some(passkeys::begin_assertion(CeremonyKind::SignIn, "", ctx)?);
            ctx.reply_header("cache-control", "no-store".to_owned());
            Ok(session)
        }
        Some(PasskeyPhase::Finish) => {
            let ip = client_key(ctx);
            let user = throttled_first(&passkeys::PASSKEY_FAILURES, &[&ip], ctx, || {
                let row = passkeys::finish_assertion(
                    CeremonyKind::SignIn,
                    "",
                    draft.ceremony.as_deref(),
                    draft.credential.as_ref(),
                )?;
                find_user(&row.user_id)?
                    .filter(|u| !u.disabled)
                    .ok_or_else(passkeys::refusal)
            })
            .inspect_err(|e| tracing::warn!(ip = %ip, error = %e, "passkey signin failed"))?;
            tracing::info!(ip = %ip, username = %user.username, user_id = %user.id, "passkey signin ok");
            let mut session = start_web_session(
                ctx,
                SessionUser {
                    user_id: &user.id,
                    username: &user.username,
                    role: &user.role,
                },
                transport.insecure(),
            )?;
            session.kind = SessionKind::Passkey;
            Ok(session)
        }
        None => Err(OrcaError::invalid_field(
            "phase",
            "give `begin` or `finish`",
        )),
    }
}

fn find_user(user_id: &str) -> anyhow::Result<Option<identities::users::User>> {
    db::pool::Db::process().read(|c| identities::users::find_by_id(c, user_id))
}

fn set_active_profile(user_id: &str, profile: &str) -> anyhow::Result<()> {
    namespace::profiles::role_for_user(profile, user_id)?
        .ok_or_else(|| OrcaError::invalid_field("profile", "no profile of yours has this id"))?;
    namespace::profiles::set_active(user_id, profile)
}

fn current_only(key: &SessionKey) -> anyhow::Result<()> {
    if key.id == CURRENT {
        return Ok(());
    }
    Err(OrcaError::invalid_field(
        "id",
        "a session is addressed as `current`",
    ))
}

fn caller_session_id(ctx: &ToolCtx) -> Option<String> {
    ctx.transport().and_then(|t| t.session_id)
}

fn current(ctx: &ToolCtx) -> anyhow::Result<OrcaSession> {
    let caller = ctx
        .verified_caller()
        .cloned()
        .ok_or_else(|| OrcaError::unauthorized("not signed in"))?;
    let row = caller_session_id(ctx)
        .map(|sid| crate::sessions::find_active(&sid))
        .transpose()?
        .flatten();
    let mut session = signed_in(
        if row.as_ref().is_some_and(|r| r.client.is_some()) {
            SessionKind::Client
        } else {
            SessionKind::Web
        },
        SessionUser {
            user_id: &caller.user_id,
            username: &caller.username,
            role: &caller.role,
        },
    )?;
    if let Some(row) = row {
        session.expires_at = Some(row.expires_at);
        session.client = row.client;
        session.client_verified = row.flags.has(crate::sessions::SessionFlag::ClientVerified);
        session.insecure = row.flags.has(crate::sessions::SessionFlag::Insecure);
    }
    session.profile = namespace::profiles::get_active(&caller.user_id)?;
    let required = crate::second_factor::SecondFactorPolicy::load().covers(&caller.role)
        && !crate::second_factor::enrolled(&caller.user_id)?;
    session.second_factor_enrollment = if required {
        SecondFactorEnrollment::Required
    } else {
        SecondFactorEnrollment::Settled
    };
    session.roles = roles_satisfied_by(&caller.role);
    session.groups = namespace::profiles::list_for_user(&caller.user_id)?
        .into_iter()
        .map(|row| row.name)
        .collect();
    session.capabilities = tool_registry::capabilities::capabilities(
        tool_registry::CallerGrant::new(&caller.role, caller.can_mutate),
    );
    session.fresh = SessionFreshness {
        step_up: ctx.step_up(),
        second_factor: ctx.second_factor(),
    };
    session.theme = theme_of(&caller.user_id)?;
    Ok(session)
}

fn roles_satisfied_by(role: &str) -> Vec<RoleName> {
    <RoleName as clap::ValueEnum>::value_variants()
        .iter()
        .copied()
        .filter(|r| contract::roles::satisfies(role, r.as_str()))
        .collect()
}

const THEME_SETTING: &str = "ui.theme";

fn theme_key(user_id: &str) -> String {
    format!("{THEME_SETTING}.{user_id}")
}

fn theme_of(user_id: &str) -> anyhow::Result<Theme> {
    Ok(crate::settings::get(&theme_key(user_id))?
        .and_then(|v| Theme::parse(&v).ok())
        .unwrap_or_default())
}

fn set_theme(user_id: &str, theme: Theme) -> anyhow::Result<()> {
    ::settings::set(&theme_key(user_id), theme.as_str())
}

fn host_sign_out(ctx: &ToolCtx) -> anyhow::Result<OrcaSession> {
    let sid = stored_session(ctx);
    let path = session_path(ctx);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    let sid = sid.ok_or_else(|| OrcaError::not_found("this host has no CLI session"))?;
    let active = crate::sessions::find_active(&sid)?;
    crate::sessions::revoke(&sid, &utils::time::now_rfc3339())?;
    let active = active.ok_or_else(|| OrcaError::not_found("the CLI session had already ended"))?;
    let mut session = signed_in(
        SessionKind::Host,
        SessionUser {
            user_id: &active.user_id,
            username: &active.username,
            role: &active.role,
        },
    )?;
    session.expires_at = Some(active.expires_at);
    Ok(session)
}

fn sign_out(ctx: &ToolCtx) -> anyhow::Result<OrcaSession> {
    let signed_out = current(ctx).ok();
    if let Some(sid) = caller_session_id(ctx) {
        drop(crate::sessions::revoke(&sid, &utils::time::now_rfc3339()));
    }
    ctx.reply_header("set-cookie", clear_cookie_value());
    signed_out.ok_or_else(|| OrcaError::not_found("not signed in").into())
}

fn planned(tool: &str, summary: &str, action: &str) -> Mutation<OrcaSession> {
    let plan = ExecutionPlan::generic(tool, serde_json::json!({}).into())
        .detailed(summary, vec![PlannedChange::new("sessions", action)]);
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

impl Resource for OrcaSession {
    type Item = Self;
    type Filter = NoFilter;
    type SortKey = NoSortKey;
    type Store = NoStore;
    type Key = SessionKey;
    type Draft = SessionDraft;
    type Changes = SessionChanges;
    const WRITE_ROLE: &'static str = "any";
    const STDIN_FIELDS: &'static [StdinField] = &[StdinField {
        field: "password",
        flag: "password-stdin",
    }];
    const CREATE_FOLLOW_UP: Option<FollowUp> = Some(FollowUp {
        prompt: "/value/approval",
        carry: &[
            Carry {
                from: "/value/approval/code",
                into: "code",
            },
            Carry {
                from: "/value/approval/pollSecret",
                into: "pollSecret",
            },
        ],
    });

    fn get(key: SessionKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move {
            current_only(&key)?;
            current(ctx)
        })
    }

    fn create(draft: SessionDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.create.name,
                    "a session would be signed in",
                    "create",
                ));
            }
            let value = if crate::login_approval::asks_for_approval(&draft) {
                crate::login_approval::sign_in(&draft, ctx).await?
            } else {
                sign_in(&draft, ctx)?
            };
            Ok(Mutation::Applied { value })
        })
    }

    fn patch(
        key: SessionKey,
        changes: SessionChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            current_only(&key)?;
            let session = current(ctx)?;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.patch.name,
                    "the session's profile or theme would change",
                    "patch",
                ));
            }
            if let Some(profile) = &changes.profile {
                set_active_profile(&session.user_id, profile)?;
                tracing::info!(target: "audit", user_id = %session.user_id, profile = %profile, "active profile set");
            }
            if let Some(theme) = changes.theme {
                set_theme(&session.user_id, theme)?;
            }
            Ok(Mutation::Applied {
                value: current(ctx)?,
            })
        })
    }

    fn delete(key: SessionKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            current_only(&key)?;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.delete.name,
                    "the session would be signed out",
                    "delete",
                ));
            }
            let value = if ctx.transport().is_none() {
                host_sign_out(ctx)?
            } else {
                sign_out(ctx)?
            };
            Ok(Mutation::Applied { value })
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct FactorFreshness {
    step_up: Option<Instant>,
    second_factor: Option<Instant>,
    second_factor_kind: Option<contract::step_up::Factor>,
    step_up_needs_second_factor: bool,
    marked: Option<Instant>,
}

impl FactorFreshness {
    fn live(&self, now: Instant) -> bool {
        live(self.step_up, now) || live(self.second_factor, now)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proven {
    Password { needs_second_factor: bool },
    SecondFactor(contract::step_up::Factor),
}

fn live(at: Option<Instant>, now: Instant) -> bool {
    at.is_some_and(|t| t > now)
}

#[derive(Debug)]
struct FreshSessions {
    sessions: Mutex<HashMap<String, FactorFreshness>>,
    capacity: usize,
}

impl FreshSessions {
    fn new(capacity: usize) -> Self {
        Self {
            sessions: Mutex::default(),
            capacity,
        }
    }

    fn mark(&self, session_id: &str, proven: Proven, now: Instant) {
        let until = Some(now + FRESH_FACTOR_TTL);
        let mut sessions = self.sessions.locked();
        sessions.retain(|_, f| f.live(now));
        if sessions.len() >= self.capacity
            && !sessions.contains_key(session_id)
            && let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, f)| f.marked)
                .map(|(id, _)| id.clone())
        {
            sessions.remove(&oldest);
        }
        let entry = sessions.entry(session_id.to_owned()).or_default();
        entry.marked = Some(now);
        match proven {
            Proven::Password {
                needs_second_factor,
            } => {
                entry.step_up = until;
                entry.step_up_needs_second_factor = needs_second_factor;
            }
            Proven::SecondFactor(factor) => {
                entry.second_factor = until;
                entry.second_factor_kind = Some(factor);
            }
        }
        drop(sessions);
    }

    fn factors(&self, session_id: &str, now: Instant) -> FreshFactors {
        self.sessions
            .locked()
            .get(session_id)
            .map_or_else(FreshFactors::default, |f| {
                let second_factor = live(f.second_factor, now);
                let step_up =
                    live(f.step_up, now) && (second_factor || !f.step_up_needs_second_factor);
                let factor = if second_factor {
                    f.second_factor_kind
                } else if step_up {
                    Some(contract::step_up::Factor::Password)
                } else {
                    None
                };
                FreshFactors {
                    step_up,
                    second_factor,
                    factor,
                }
            })
    }
}

static FRESH: LazyLock<FreshSessions> = LazyLock::new(|| FreshSessions::new(MAX_FRESH_SESSIONS));

fn mark_fresh(session_id: &str, proven: Proven) -> String {
    FRESH.mark(session_id, proven, Instant::now());
    utils::time::now().plus(FRESH_FACTOR_TTL).to_rfc3339()
}

fn fresh_factors(session_id: &str) -> FreshFactors {
    FRESH.factors(session_id, Instant::now())
}

inventory::submit! {
    contract::transport::FreshFactorSource { of: fresh_factors }
}

fn session_for_action(
    ctx: &ToolCtx,
    key: &SessionKey,
) -> anyhow::Result<(String, contract::CallerIdentity)> {
    current_only(key)?;
    let caller = ctx
        .verified_caller()
        .cloned()
        .ok_or_else(|| OrcaError::unauthorized("not signed in"))?;
    let sid = caller_session_id(ctx)
        .ok_or_else(|| OrcaError::unauthorized("a step-up needs a signed-in session"))?;
    Ok((sid, caller))
}

fn password_matches(ctx: &ToolCtx, username: &str, password: &str) -> anyhow::Result<()> {
    let ip = client_key(ctx);
    match crate::login::verify_credentials(&ip, username, password)? {
        crate::login::VerifyOutcome::Verified(_) => Ok(()),
        crate::login::VerifyOutcome::Throttled { retry_after_secs } => {
            Err(throttled(ctx, "too many signin attempts", retry_after_secs))
        }
        crate::login::VerifyOutcome::Invalid => {
            tracing::warn!(ip = %ip, username = %username, "step-up failed: invalid credentials");
            Err(OrcaError::unauthorized("current password incorrect").into())
        }
    }
}

impl SubResource for SessionStepUp {
    type Of = OrcaSession;
    type Body = SessionProof;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: SessionKey,
        body: SessionProof,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                session_for_action(ctx, &key)?;
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "sessions",
                    "current/step_up",
                    "your password would be checked and the session stepped up".to_owned(),
                    "create",
                ));
            }
            let (sid, caller) = session_for_action(ctx, &key)?;
            password_matches(ctx, &caller.username, &body.password)?;
            let needs_second_factor = crate::second_factor::SecondFactorPolicy::load()
                .covers(&caller.role)
                && crate::second_factor::enrolled(&caller.user_id)?;
            let fresh_until = mark_fresh(
                &sid,
                Proven::Password {
                    needs_second_factor,
                },
            );
            tracing::info!(target: "audit", user_id = %caller.user_id, "session stepped up");
            Ok(Mutation::Applied {
                value: Self { fresh_until },
            })
        })
    }
}

#[derive(Clone, Copy)]
pub struct SecondFactorProvider(pub &'static dyn contract::step_up::StepUp);

impl std::fmt::Debug for SecondFactorProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SecondFactorProvider")
            .field(&self.0.factor())
            .finish()
    }
}

inventory::collect!(SecondFactorProvider);

fn code_of(body: &SecondFactorProof) -> anyhow::Result<&str> {
    body.code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .ok_or_else(|| OrcaError::invalid_field("code", "give the code"))
}

fn code_accepted(user_id: &str, body: &SecondFactorProof) -> anyhow::Result<bool> {
    match body.method {
        SecondFactorMethod::Totp => crate::second_factor::totp_accepted(user_id, code_of(body)?),
        SecondFactorMethod::RecoveryCode => crate::recovery_codes::redeem(user_id, code_of(body)?),
        SecondFactorMethod::Passkey => Ok(false),
    }
}

const fn factor_of(method: SecondFactorMethod) -> contract::step_up::Factor {
    match method {
        SecondFactorMethod::Totp => contract::step_up::Factor::Totp,
        SecondFactorMethod::RecoveryCode => contract::step_up::Factor::Recovery,
        SecondFactorMethod::Passkey => contract::step_up::Factor::Webauthn,
    }
}

fn second_factor_proven(
    throttle: &InviteThrottle,
    user_id: &str,
    ctx: &ToolCtx,
    method: SecondFactorMethod,
    accepted: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<Proven> {
    if let CheckOutcome::Throttled { retry_after_secs } = throttle.refusal(user_id) {
        return Err(throttled(
            ctx,
            "too many second-factor attempts",
            retry_after_secs,
        ));
    }
    if accepted()? {
        return Ok(Proven::SecondFactor(factor_of(method)));
    }
    failure_counted(throttle, user_id, ctx)?;
    Err(OrcaError::forbidden("second factor proof rejected").into())
}

impl SubResource for SessionSecondFactor {
    type Of = OrcaSession;
    type Body = SecondFactorProof;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: SessionKey,
        body: SecondFactorProof,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                session_for_action(ctx, &key)?;
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "sessions",
                    "current/second_factor",
                    "your second factor would be checked for this session".to_owned(),
                    "create",
                ));
            }
            let (sid, caller) = session_for_action(ctx, &key)?;
            if body.method == SecondFactorMethod::Passkey {
                return passkey_second_factor(&sid, &caller, &body, ctx);
            }
            let method = body.method;
            match second_factor_proven(
                &SECOND_FACTOR_FAILURES,
                &caller.user_id,
                ctx,
                method,
                || code_accepted(&caller.user_id, &body),
            ) {
                Ok(proven) => {
                    let fresh_until = mark_fresh(&sid, proven);
                    tracing::info!(target: "audit", user_id = %caller.user_id, method = ?method, "session second factor verified");
                    Ok(Mutation::Applied {
                        value: Self {
                            fresh_until: Some(fresh_until),
                            challenge: None,
                        },
                    })
                }
                Err(e) => {
                    tracing::warn!(target: "audit", user_id = %caller.user_id, method = ?method, error = %e, "session second factor refused");
                    Err(e)
                }
            }
        })
    }
}

fn passkey_second_factor(
    sid: &str,
    caller: &contract::CallerIdentity,
    body: &SecondFactorProof,
    ctx: &ToolCtx,
) -> anyhow::Result<Mutation<SessionSecondFactor>> {
    use crate::passkeys::{self, PasskeyPhase, store::CeremonyKind};
    let value = match body.phase {
        Some(PasskeyPhase::Begin) => SessionSecondFactor {
            fresh_until: None,
            challenge: Some(passkeys::begin_assertion(
                CeremonyKind::Assert,
                &caller.user_id,
                ctx,
            )?),
        },
        Some(PasskeyPhase::Finish) => {
            let ip = client_key(ctx);
            let user = format!("user:{}", caller.user_id);
            throttled_first(&passkeys::PASSKEY_FAILURES, &[&user, &ip], ctx, || {
                passkeys::finish_assertion(
                    CeremonyKind::Assert,
                    &caller.user_id,
                    body.ceremony.as_deref(),
                    body.credential.as_ref(),
                )
            })?;
            mark_fresh(
                sid,
                Proven::Password {
                    needs_second_factor: false,
                },
            );
            let fresh_until = mark_fresh(
                sid,
                Proven::SecondFactor(contract::step_up::Factor::Webauthn),
            );
            tracing::info!(target: "audit", user_id = %caller.user_id, "session passkey verified");
            SessionSecondFactor {
                fresh_until: Some(fresh_until),
                challenge: None,
            }
        }
        None => {
            return Err(OrcaError::invalid_field(
                "phase",
                "give `begin` or `finish`",
            ));
        }
    };
    Ok(Mutation::Applied { value })
}

impl SubResource for SessionPassword {
    type Of = OrcaSession;
    type Body = PasswordChange;
    type Output = Self;
    const REQUIRED_ROLE: &'static str = "any";

    fn post(
        key: SessionKey,
        body: PasswordChange,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let (_, caller) = session_for_action(ctx, &key)?;
            if body.new_password.len() < 8 {
                return Err(OrcaError::invalid_field(
                    "newPassword",
                    "new password must be at least 8 characters",
                ));
            }
            let user = find_user(&caller.user_id)?
                .ok_or_else(|| OrcaError::unauthorized("user no longer exists"))?;
            let auth = db::pool::Db::process()
                .read(|c| identities::users::find_auth_by_username(c, &user.username))?
                .ok_or_else(|| OrcaError::unauthorized("user no longer exists"))?;
            if !crate::password::verify_password(&body.current_password, &auth.password_hash)
                .unwrap_or(false)
            {
                return Err(OrcaError::unauthorized("current password incorrect")
                    .with_field("currentPassword")
                    .into());
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "sessions",
                    "current/password",
                    "your password would change".to_owned(),
                    "replace",
                ));
            }
            let hash = crate::password::hash_password(&body.new_password)?;
            db::pool::Db::process().write(|c| {
                identities::users::set_password_hash(
                    c,
                    &caller.user_id,
                    &hash,
                    &utils::time::now_rfc3339(),
                )
            })?;
            tracing::info!(target: "audit", user_id = %caller.user_id, "password changed");
            Ok(Mutation::Applied {
                value: Self { changed: true },
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_admin_satisfies_every_role_up_to_admin() {
        let roles = roles_satisfied_by("admin");
        assert!(roles.contains(&RoleName::Admin));
        assert!(roles.contains(&RoleName::ReadOnly));
        assert!(!roles.contains(&RoleName::SuperAdmin));
    }

    #[test]
    fn a_theme_is_remembered_per_user_and_defaults_to_system() {
        crate::testing::with_db(|| {
            assert_eq!(theme_of("u1").unwrap(), Theme::System);
            set_theme("u1", Theme::Dark).unwrap();
            assert_eq!(theme_of("u1").unwrap(), Theme::Dark);
            assert_eq!(theme_of("u2").unwrap(), Theme::System);
        });
    }

    #[test]
    fn a_session_lists_only_the_operations_its_role_may_call() {
        let reader = tool_registry::capabilities::capabilities(tool_registry::CallerGrant::new(
            "read-only",
            false,
        ));
        let users = reader.iter().find(|r| r.resource == "users");
        assert!(users.is_some_and(|r| r.operations.iter().all(|op| op.tool != "users.delete")));
    }

    #[test]
    fn session_cookie_carries_the_fixed_flags() {
        let cookie = session_cookie_value("sid", SESSION_TTL);
        assert_eq!(
            cookie,
            format!(
                "{SESSION_COOKIE}=sid; Path=/; Max-Age={}; HttpOnly; SameSite=Lax",
                SESSION_TTL.as_secs()
            )
        );
        assert!(clear_cookie_value().contains("Max-Age=0"));
    }

    #[test]
    fn a_plain_http_session_is_short() {
        assert_eq!(session_ttl(true), INSECURE_SESSION_TTL);
        assert_eq!(session_ttl(false), SESSION_TTL);
    }

    #[test]
    fn a_fresh_step_up_does_not_satisfy_a_second_factor() {
        mark_fresh(
            "s-step",
            Proven::Password {
                needs_second_factor: false,
            },
        );
        let fresh = fresh_factors("s-step");
        assert!(fresh.step_up);
        assert!(!fresh.second_factor);
    }

    #[test]
    fn under_the_policy_a_password_step_up_waits_for_a_second_factor() {
        mark_fresh(
            "s-policy",
            Proven::Password {
                needs_second_factor: true,
            },
        );
        assert!(!fresh_factors("s-policy").step_up);
        mark_fresh(
            "s-policy",
            Proven::SecondFactor(contract::step_up::Factor::Totp),
        );
        let fresh = fresh_factors("s-policy");
        assert!(fresh.step_up && fresh.second_factor);
    }

    #[test]
    fn a_throttled_user_is_refused_before_any_code_is_checked() {
        let throttle = InviteThrottle::with_limits(2, 16);
        let ctx = ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()));
        let mut checked = 0;
        for _ in 0..2 {
            let wrong = second_factor_proven(
                &throttle,
                "u-throttle",
                &ctx,
                SecondFactorMethod::Totp,
                || {
                    checked += 1;
                    Ok(false)
                },
            );
            assert!(wrong.is_err());
        }
        let right = second_factor_proven(
            &throttle,
            "u-throttle",
            &ctx,
            SecondFactorMethod::Totp,
            || {
                checked += 1;
                Ok(true)
            },
        );
        assert!(right.is_err());
        assert_eq!(checked, 2);
    }

    #[test]
    fn a_second_factor_alone_is_no_step_up() {
        mark_fresh(
            "s-totp",
            Proven::SecondFactor(contract::step_up::Factor::Totp),
        );
        let fresh = fresh_factors("s-totp");
        assert!(!fresh.step_up && fresh.second_factor);
    }

    #[test]
    fn the_fresh_factor_names_what_proved_the_step_up() {
        use contract::step_up::Factor;
        let fresh = FreshSessions::new(4);
        let now = Instant::now();
        let password = Proven::Password {
            needs_second_factor: false,
        };
        fresh.mark("pw", password, now);
        assert_eq!(fresh.factors("pw", now).factor, Some(Factor::Password));
        fresh.mark("key", password, now);
        fresh.mark("key", Proven::SecondFactor(Factor::Webauthn), now);
        assert_eq!(fresh.factors("key", now).factor, Some(Factor::Webauthn));
        assert_eq!(fresh.factors("none", now).factor, None);
        assert_eq!(
            factor_of(SecondFactorMethod::RecoveryCode),
            Factor::Recovery
        );
        assert_eq!(factor_of(SecondFactorMethod::Totp), Factor::Totp);
    }

    #[test]
    fn fresh_sessions_evict_the_least_recently_marked() {
        let fresh = FreshSessions::new(2);
        let now = Instant::now();
        fresh.mark(
            "a",
            Proven::Password {
                needs_second_factor: false,
            },
            now,
        );
        fresh.mark(
            "b",
            Proven::Password {
                needs_second_factor: false,
            },
            now + Duration::from_secs(1),
        );
        fresh.mark(
            "a",
            Proven::SecondFactor(contract::step_up::Factor::Totp),
            now + Duration::from_secs(2),
        );
        fresh.mark(
            "c",
            Proven::Password {
                needs_second_factor: false,
            },
            now + Duration::from_secs(3),
        );
        let at = now + Duration::from_secs(4);
        assert!(fresh.factors("a", at).second_factor);
        assert!(!fresh.factors("b", at).step_up);
        assert!(fresh.factors("c", at).step_up);
    }

    #[test]
    fn a_throttled_key_is_refused_before_the_attempt_runs() {
        let throttle = InviteThrottle::with_limits(1, 16);
        let ctx = ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )));
        let tried = std::cell::Cell::new(0);
        let attempt = || {
            tried.set(tried.get() + 1);
            Err::<(), _>(anyhow::anyhow!("refused"))
        };
        assert!(throttled_first(&throttle, &["k"], &ctx, attempt).is_err());
        assert!(throttled_first(&throttle, &["k"], &ctx, attempt).is_err());
        assert_eq!(tried.get(), 1);
    }

    #[test]
    fn a_session_is_addressed_as_current() {
        assert!(current_only(&SessionKey { id: CURRENT.into() }).is_ok());
        assert!(current_only(&SessionKey { id: "abc".into() }).is_err());
    }
}
