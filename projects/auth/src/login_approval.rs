use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use contract::{OrcaError, ToolCtx};
use db::pool::Db;
use db::table::{Table, in_transaction};
use rand::Rng;

use crate::signin::{OrcaSession, SessionDraft, SessionKind, SessionUser};

pub const APPROVE_PATH: &str = "/signin/approve";
pub const APPROVAL_TTL: Duration = Duration::from_mins(5);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const MAX_PENDING: usize = 16;
const CODE_HALF: usize = 4;
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The client asking for a sign-in by approval."
)]
pub enum LoginClient {
    Cli,
    Mcp,
    Rest,
}

impl LoginClient {
    #[must_use]
    pub fn of(ctx: &ToolCtx) -> Self {
        if ctx.via_mcp() {
            Self::Mcp
        } else if ctx.transport().is_none() {
            Self::Cli
        } else {
            Self::Rest
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cli => "the orca CLI",
            Self::Mcp => "an MCP client",
            Self::Rest => "an API client",
        }
    }
}

#[orca::object(no_schema, copy, eq, rename_all = "snake_case")]
pub enum LoginApprovalState {
    Pending,
    Approved,
    Denied,
    Consumed,
}

#[orca::object(no_schema, eq, verbatim)]
#[derive(orca::SqlRow)]
#[sql(table = "login_approvals", key = "id")]
pub struct LoginApproval {
    pub id: String,
    pub client: LoginClient,
    pub state: LoginApprovalState,
    pub user_id: Option<String>,
    pub session_id: Option<String>,
    pub created_at: String,
    pub expires_at: String,
    pub poll_secret_hash: String,
}

type LoginApprovals = Table<LoginApproval>;

impl LoginApproval {
    fn expired(&self) -> bool {
        self.expires_at <= utils::time::now_rfc3339()
    }
}

#[orca::object(
    description = "A sign-in waiting for approval: open `url` in a signed-in browser and approve it if it shows `code`."
)]
pub struct LoginApprovalPrompt {
    pub url: String,
    #[orca(description = "Pass it back as `code` to wait for the answer.")]
    pub code: String,
    #[orca(
        description = "Pass it back as `pollSecret` with `code`; only its holder receives the session."
    )]
    pub poll_secret: String,
    pub client: LoginClient,
    pub expires_at: String,
}

pub trait ApprovalLauncher: Send + Sync {
    fn launch(&self, prompt: &LoginApprovalPrompt) -> Result<()>;
}

#[derive(Clone)]
pub struct Launcher(pub Arc<dyn ApprovalLauncher>);

impl std::fmt::Debug for Launcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Launcher")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Browser;

const fn opener() -> &'static str {
    if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    }
}

impl ApprovalLauncher for Browser {
    fn launch(&self, prompt: &LoginApprovalPrompt) -> Result<()> {
        let status = utils::command::new(opener())
            .arg(&prompt.url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            anyhow::bail!("{} exited with {status}", opener());
        }
        Ok(())
    }
}

fn normalized(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

#[must_use]
pub fn code_hash(code: &str) -> String {
    utils::hash::sha256_hex(normalized(code).as_bytes())
}

fn new_code() -> String {
    let mut raw = [0u8; CODE_HALF * 2];
    rand::rng().fill_bytes(&mut raw);
    let symbol = |b: &u8| {
        ALPHABET
            .get(usize::from(b & 31))
            .map_or('A', |c| char::from(*c))
    };
    let (head, tail) = raw.split_at(CODE_HALF);
    format!(
        "{}-{}",
        head.iter().map(symbol).collect::<String>(),
        tail.iter().map(symbol).collect::<String>()
    )
}

const CSRF_KEY_FILE: &str = "login-approval-csrf.key";

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            hex.get(i..i + 2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        })
        .collect()
}

fn random_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    key
}

fn read_key(path: &std::path::Path) -> Result<[u8; 32]> {
    let raw = std::fs::read_to_string(path)?;
    hex_decode(raw.trim())
        .and_then(|k| <[u8; 32]>::try_from(k).ok())
        .ok_or_else(|| anyhow::anyhow!("{} is not a 32-byte hex key", path.display()))
}

fn csrf_key_under(orca_home: &std::path::Path) -> Result<[u8; 32]> {
    let dir = orca_home.join("secrets");
    let path = dir.join(CSRF_KEY_FILE);
    if path.exists() {
        return read_key(&path);
    }
    std::fs::create_dir_all(&dir)?;
    utils::path::chmod_dir_owner_only(&dir)?;
    let key = random_key();
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    match open.open(&path) {
        Ok(mut file) => {
            std::io::Write::write_all(&mut file, utils::hash::hex_encode(&key).as_bytes())?;
            Ok(key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_key(&path),
        Err(e) => Err(e.into()),
    }
}

static CSRF_KEY: std::sync::LazyLock<[u8; 32]> = std::sync::LazyLock::new(|| {
    files::ops::orca_home()
        .ok_or_else(|| anyhow::anyhow!("no ORCA_HOME or HOME set"))
        .and_then(|home| csrf_key_under(&home))
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "approval CSRF key is not persisted; open approval pages end with this process");
            random_key()
        })
});

fn csrf_message(session_id: &str, code: &str) -> String {
    format!("login-approval\0{session_id}\0{}", code_hash(code))
}

#[must_use]
pub fn csrf_token(session_id: &str, code: &str) -> String {
    utils::hash::hex_encode(&utils::hash::hmac_sha256(
        &*CSRF_KEY,
        csrf_message(session_id, code).as_bytes(),
    ))
}

#[must_use]
pub fn csrf_matches(session_id: &str, code: &str, token: &str) -> bool {
    utils::hash::hmac_sha256_hex_matches(
        &*CSRF_KEY,
        csrf_message(session_id, code).as_bytes(),
        token,
    )
}

fn new_poll_secret() -> String {
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    utils::hash::hex_encode(&raw)
}

fn poll_secret_matches(row: &LoginApproval, secret: &str) -> bool {
    let presented = utils::hash::sha256_hex(secret.as_bytes());
    !row.poll_secret_hash.is_empty()
        && presented.len() == row.poll_secret_hash.len()
        && bool::from(subtle::ConstantTimeEq::ct_eq(
            presented.as_bytes(),
            row.poll_secret_hash.as_bytes(),
        ))
}

fn keystream(code: &str, len: usize) -> Vec<u8> {
    let key = utils::hash::sha256(format!("login-approval-seal:{}", normalized(code)).as_bytes());
    (0u32..)
        .flat_map(|block| utils::hash::hmac_sha256(&key, &block.to_be_bytes()))
        .take(len)
        .collect()
}

fn sealed(code: &str, session_id: &str) -> String {
    let bytes = session_id.as_bytes();
    let mixed: Vec<u8> = bytes
        .iter()
        .zip(keystream(code, bytes.len()))
        .map(|(b, k)| b ^ k)
        .collect();
    utils::hash::hex_encode(&mixed)
}

fn unsealed(code: &str, sealed: &str) -> Option<String> {
    let raw = hex_decode(sealed)?;
    let plain: Vec<u8> = raw
        .iter()
        .zip(keystream(code, raw.len()))
        .map(|(b, k)| b ^ k)
        .collect();
    String::from_utf8(plain).ok()
}

fn in_state(state: LoginApprovalState) -> Result<[(&'static str, db::table::SqlValue); 1]> {
    Ok([("state", db::table::value(&state)?)])
}

pub fn prune() -> Result<()> {
    LoginApprovals::delete_below("expires_at", db::table::value(&utils::time::now_rfc3339())?)?;
    for state in [LoginApprovalState::Denied, LoginApprovalState::Consumed] {
        LoginApprovals::replace_matching(&in_state(state)?, &[])?;
    }
    Ok(())
}

pub fn open(client: LoginClient, ttl: Duration) -> Result<(String, String, LoginApproval)> {
    prune()?;
    if LoginApprovals::all()?.len() >= MAX_PENDING {
        return Err(OrcaError::rate_limited("too many sign-in approvals are waiting").into());
    }
    let code = new_code();
    let poll_secret = new_poll_secret();
    let now = utils::time::now();
    let row = LoginApproval {
        id: code_hash(&code),
        client,
        state: LoginApprovalState::Pending,
        user_id: None,
        session_id: None,
        created_at: now.to_rfc3339(),
        expires_at: now.plus(ttl).to_rfc3339(),
        poll_secret_hash: utils::hash::sha256_hex(poll_secret.as_bytes()),
    };
    LoginApprovals::insert(&row)?;
    Ok((code, poll_secret, row))
}

pub fn pending(code: &str) -> Result<Option<LoginApproval>> {
    Ok(LoginApprovals::get(&code_hash(code))?
        .filter(|row| row.state == LoginApprovalState::Pending && !row.expired()))
}

fn decided(id: &str, state: LoginApprovalState, grant: Option<(&str, &str)>) -> Result<bool> {
    in_transaction(|tx| {
        let Some(mut row) = tx.get::<LoginApproval, _>(&id)? else {
            return Ok(false);
        };
        if row.state != LoginApprovalState::Pending || row.expired() {
            return Ok(false);
        }
        row.state = state;
        if let Some((user_id, session_id)) = grant {
            row.user_id = Some(user_id.to_owned());
            row.session_id = Some(session_id.to_owned());
        }
        tx.overwrite(&row)
    })
}

fn unknown() -> anyhow::Error {
    OrcaError::not_found("no sign-in request has this code").into()
}

fn settled() -> anyhow::Error {
    OrcaError::conflict("this sign-in request expired or was already answered").into()
}

fn answerable(code: &str) -> Result<LoginApproval> {
    let row = LoginApprovals::get(&code_hash(code))?.ok_or_else(unknown)?;
    if row.state != LoginApprovalState::Pending || row.expired() {
        return Err(settled());
    }
    Ok(row)
}

fn second_factor_settled(approver_session: &str, user_id: &str, role: &str) -> Result<()> {
    let needs = Db::process().read(|conn| {
        Ok(
            crate::second_factor::SecondFactorPolicy::load(conn).covers(role)
                && crate::second_factor::enrolled(conn, user_id)?,
        )
    })?;
    if needs && !contract::transport::fresh_factors(approver_session).second_factor {
        return Err(OrcaError::forbidden(
            "prove your second factor in this browser, then approve again",
        )
        .into());
    }
    Ok(())
}

pub fn approve(code: &str, approver_session: &str, user_id: &str) -> Result<()> {
    let row = answerable(code)?;
    let user = Db::process()
        .read(|conn| identities::users::find_by_id(conn, user_id))?
        .filter(|u| !u.disabled)
        .ok_or_else(|| OrcaError::unauthorized("not signed in"))?;
    second_factor_settled(approver_session, &user.id, &user.role)?;
    let sid = utils::id::new();
    let now = utils::time::now();
    let expires_at = now
        .plus(Duration::from_secs(crate::auth::CLI_SESSION_TTL_SECS))
        .to_rfc3339();
    crate::sessions::insert(&sid, &user.id, &now.to_rfc3339(), &expires_at)?;
    if !decided(
        &row.id,
        LoginApprovalState::Approved,
        Some((&user.id, &sealed(code, &sid))),
    )? {
        crate::sessions::revoke(&sid, &now.to_rfc3339())?;
        return Err(settled());
    }
    tracing::info!(target: "audit", user_id = %user.id, client = ?row.client, "sign-in approved");
    Ok(())
}

pub fn deny(code: &str) -> Result<()> {
    let row = answerable(code)?;
    if !decided(&row.id, LoginApprovalState::Denied, None)? {
        return Err(settled());
    }
    tracing::info!(target: "audit", client = ?row.client, "sign-in denied");
    Ok(())
}

fn consumed(id: &str) -> Result<Option<LoginApproval>> {
    in_transaction(|tx| {
        let Some(mut row) = tx.get::<LoginApproval, _>(&id)? else {
            return Ok(None);
        };
        if row.state != LoginApprovalState::Approved {
            return Ok(None);
        }
        let delivered = row.clone();
        row.state = LoginApprovalState::Consumed;
        row.session_id = None;
        tx.overwrite(&row)?;
        Ok(Some(delivered))
    })
}

#[must_use]
pub fn asks_for_approval(draft: &SessionDraft) -> bool {
    draft.kind == SessionKind::Host && draft.username.is_none() && draft.password.is_none()
}

fn approve_url(ctx: &ToolCtx, code: &str) -> String {
    let port = std::fs::read_to_string(ctx.config.app_dir.join("http.port"))
        .ok()
        .and_then(|raw| raw.trim().parse::<u16>().ok())
        .unwrap_or(ctx.config.ports.http);
    format!("http://localhost:{port}{APPROVE_PATH}?code={code}")
}

async fn approved_session(id: &str, poll_secret: &str) -> Result<LoginApproval> {
    let row = LoginApprovals::get(&id)?.ok_or_else(unknown)?;
    if !poll_secret_matches(&row, poll_secret) {
        return Err(OrcaError::forbidden("this sign-in request needs its poll secret").into());
    }
    loop {
        let row = LoginApprovals::get(&id)?.ok_or_else(unknown)?;
        match row.state {
            LoginApprovalState::Approved => return consumed(id)?.ok_or_else(settled),
            LoginApprovalState::Denied => {
                LoginApprovals::delete(&id)?;
                return Err(OrcaError::forbidden("the sign-in was denied").into());
            }
            LoginApprovalState::Consumed => return Err(settled()),
            LoginApprovalState::Pending if row.expired() => {
                LoginApprovals::delete(&id)?;
                return Err(OrcaError::unauthorized("the sign-in request expired").into());
            }
            LoginApprovalState::Pending => tokio::time::sleep(POLL_INTERVAL).await,
        }
    }
}

pub(crate) fn start_within(
    ctx: &ToolCtx,
    declared: Option<LoginClient>,
    ttl: Duration,
) -> Result<OrcaSession> {
    Db::process().read(|conn| crate::signin::host_sign_in_allowed(conn, ctx))?;
    let client = declared.unwrap_or_else(|| LoginClient::of(ctx));
    let (code, poll_secret, row) = open(client, ttl)?;
    let prompt = LoginApprovalPrompt {
        url: approve_url(ctx, &code),
        code,
        poll_secret,
        client,
        expires_at: row.expires_at,
    };
    let launcher = ctx
        .service::<Launcher>()
        .unwrap_or_else(|_| Launcher(Arc::new(Browser)));
    if let Err(e) = launcher.0.launch(&prompt) {
        tracing::warn!(error = %e, url = %prompt.url, "could not open the approval page; open it by hand");
    }
    ctx.reply_header("cache-control", "no-store".to_owned());
    let mut session = crate::signin::signed_in(
        SessionKind::Host,
        SessionUser {
            user_id: "",
            username: "",
            role: contract::roles::RoleName::Any.as_str(),
        },
    )?;
    session.expires_at = Some(prompt.expires_at.clone());
    session.approval = Some(prompt);
    Ok(session)
}

pub(crate) async fn wait(ctx: &ToolCtx, code: &str, poll_secret: &str) -> Result<OrcaSession> {
    Db::process().read(|conn| crate::signin::host_sign_in_allowed(conn, ctx))?;
    let approved = approved_session(&code_hash(code), poll_secret).await?;
    let (Some(user_id), Some(sid)) = (
        approved.user_id,
        approved.session_id.and_then(|s| unsealed(code, &s)),
    ) else {
        return Err(OrcaError::internal("an approved sign-in lost its session").into());
    };
    crate::signin::write_host_session(ctx, &sid)?;
    let active = crate::sessions::find_active(&sid)?
        .filter(|s| s.user_id == user_id)
        .ok_or_else(|| OrcaError::unauthorized("the approved session has ended"))?;
    let mut session = crate::signin::signed_in(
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

pub async fn sign_in(draft: &SessionDraft, ctx: &ToolCtx) -> Result<OrcaSession> {
    match draft.code.as_deref() {
        Some(code) => wait(ctx, code, draft.poll_secret.as_deref().unwrap_or_default()).await,
        None => start_within(ctx, draft.approval_client, APPROVAL_TTL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::Config;
    use std::sync::Mutex;

    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            db::set_thread_db_path(None);
        }
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        db::set_thread_db_path(dir.path().join("orca.db").to_str());
        Fixture { dir }
    }

    fn seed_user() -> String {
        let id = utils::id::new();
        Db::process()
            .write(|conn| {
                identities::users::insert(
                    conn,
                    &identities::users::NewUser {
                        id: &id,
                        username: "alice",
                        password_hash: "$h$",
                        role: "admin",
                        now: &utils::time::now_rfc3339(),
                    },
                )
            })
            .unwrap();
        id
    }

    fn browser_session(user_id: &str) -> String {
        let sid = utils::id::new();
        let now = utils::time::now();
        crate::sessions::insert(
            &sid,
            user_id,
            &now.to_rfc3339(),
            &now.plus(Duration::from_hours(1)).to_rfc3339(),
        )
        .unwrap();
        sid
    }

    type Answer = Box<dyn Fn(&str) + Send + Sync>;

    struct Double {
        answer: Answer,
        seen: Mutex<Vec<LoginApprovalPrompt>>,
    }

    impl ApprovalLauncher for Double {
        fn launch(&self, prompt: &LoginApprovalPrompt) -> Result<()> {
            self.seen.lock().unwrap().push(prompt.clone());
            (self.answer)(&prompt.code);
            Ok(())
        }
    }

    fn ctx_with(h: &Fixture, answer: Answer) -> (ToolCtx, Arc<Double>) {
        let double = Arc::new(Double {
            answer,
            seen: Mutex::new(Vec::new()),
        });
        let mut ctx = ToolCtx::new(Arc::new(Config::under(h.dir.path())));
        let launcher: Arc<dyn ApprovalLauncher> = Arc::<Double>::clone(&double);
        ctx.register_service(Launcher(launcher));
        (ctx, double)
    }

    async fn start_and_wait(
        ctx: &ToolCtx,
        declared: Option<LoginClient>,
        ttl: Duration,
    ) -> Result<OrcaSession> {
        let started = start_within(ctx, declared, ttl)?;
        assert!(started.user_id.is_empty());
        let prompt = started.approval.unwrap();
        assert_eq!(
            started.expires_at.as_deref(),
            Some(prompt.expires_at.as_str())
        );
        wait(ctx, &prompt.code, &prompt.poll_secret).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn approval_mints_a_new_session_even_beside_a_valid_browser_session() {
        let h = fixture();
        let user = seed_user();
        let browser = browser_session(&user);
        let approver = browser.clone();
        let uid = user.clone();
        let (ctx, double) = ctx_with(
            &h,
            Box::new(move |code| approve(code, &approver, &uid).unwrap()),
        );
        let session = start_and_wait(&ctx, Some(LoginClient::Mcp), APPROVAL_TTL)
            .await
            .unwrap();
        assert_eq!(session.kind, SessionKind::Host);
        assert_eq!(session.user_id, user);
        let stored = std::fs::read_to_string(h.dir.path().join("session")).unwrap();
        assert_ne!(stored, browser);
        assert!(crate::sessions::find_active(&browser).unwrap().is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(h.dir.path().join("session"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let prompt = double.seen.lock().unwrap().first().cloned().unwrap();
        assert_eq!(prompt.client, LoginClient::Mcp);
        assert!(
            prompt
                .url
                .ends_with(&format!("{APPROVE_PATH}?code={}", prompt.code))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_denied_request_fails_the_wait_and_writes_nothing() {
        let h = fixture();
        seed_user();
        let (ctx, _) = ctx_with(&h, Box::new(|code| deny(code).unwrap()));
        let err = start_and_wait(&ctx, None, APPROVAL_TTL).await.unwrap_err();
        assert!(err.to_string().contains("denied"), "{err}");
        assert!(!h.dir.path().join("session").exists());
        assert!(LoginApprovals::all().unwrap().is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_expired_request_fails_the_wait_and_cannot_be_approved() {
        let h = fixture();
        let user = seed_user();
        let browser = browser_session(&user);
        let (ctx, _) = ctx_with(
            &h,
            Box::new(move |code| {
                assert!(approve(code, &browser, &user).is_err());
            }),
        );
        let err = start_and_wait(&ctx, None, Duration::ZERO)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("expired"), "{err}");
        assert!(!h.dir.path().join("session").exists());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_request_is_answered_once_and_its_code_is_stored_hashed() {
        let _h = fixture();
        let user = seed_user();
        let browser = browser_session(&user);
        let (code, _, row) = open(LoginClient::Mcp, APPROVAL_TTL).unwrap();
        assert_eq!(row.id, code_hash(&code));
        assert_ne!(row.id, code);
        assert!(
            LoginApprovals::all()
                .unwrap()
                .iter()
                .all(|r| !r.id.contains(&normalized(&code)))
        );
        assert_eq!(row.client, LoginClient::Mcp);
        assert!(approve("ZZZZ-ZZZZ", &browser, &user).is_err());
        approve(&code, &browser, &user).unwrap();
        assert!(approve(&code, &browser, &user).is_err());
        assert!(deny(&code).is_err());
        let stored = LoginApprovals::get(&row.id).unwrap().unwrap();
        let at_rest = stored.session_id.clone().unwrap();
        let sid = unsealed(&code, &at_rest).unwrap();
        assert_ne!(at_rest, sid);
        assert!(!at_rest.contains(&sid));
        assert!(crate::sessions::find_active(&at_rest).unwrap().is_none());
        let delivered = consumed(&row.id).unwrap().unwrap();
        assert_eq!(delivered.session_id, Some(at_rest));
        assert_eq!(
            LoginApprovals::get(&row.id).unwrap().unwrap().session_id,
            None
        );
        assert!(consumed(&row.id).unwrap().is_none());
        prune().unwrap();
        assert!(LoginApprovals::all().unwrap().is_empty());
    }

    async fn approved_code(user: &str) -> (String, String) {
        let browser = browser_session(user);
        let (code, secret, _) = open(LoginClient::Cli, APPROVAL_TTL).unwrap();
        approve(&code, &browser, user).unwrap();
        (code, secret)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn waiting_without_the_poll_secret_is_refused() {
        let h = fixture();
        let user = seed_user();
        let (ctx, _) = ctx_with(&h, Box::new(|_| {}));
        let (code, secret) = approved_code(&user).await;
        assert!(wait(&ctx, &code, "").await.is_err());
        assert!(wait(&ctx, &code, "wrong").await.is_err());
        assert!(!h.dir.path().join("session").exists());
        let session = wait(&ctx, &code, &secret).await.unwrap();
        assert_eq!(session.user_id, user);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_approved_session_is_delivered_once() {
        let h = fixture();
        let user = seed_user();
        let (ctx, _) = ctx_with(&h, Box::new(|_| {}));
        let (code, secret) = approved_code(&user).await;
        wait(&ctx, &code, &secret).await.unwrap();
        assert!(wait(&ctx, &code, &secret).await.is_err());
    }

    #[test]
    fn the_poll_secret_is_stored_hashed() {
        let _h = fixture();
        let (_, secret, row) = open(LoginClient::Cli, APPROVAL_TTL).unwrap();
        assert_ne!(row.poll_secret_hash, secret);
        assert!(poll_secret_matches(&row, &secret));
        assert!(!poll_secret_matches(&row, "nope"));
    }

    #[test]
    fn the_csrf_token_is_keyed_and_bound_to_session_and_code() {
        let token = csrf_token("s1", "ABCD-EFGH");
        assert!(csrf_matches("s1", "abcd-efgh", &token));
        assert!(!csrf_matches("s2", "ABCD-EFGH", &token));
        assert!(!csrf_matches("s1", "ABCD-EFGX", &token));
        assert_ne!(
            token,
            utils::hash::sha256_hex(csrf_message("s1", "ABCD-EFGH").as_bytes())
        );
    }

    #[test]
    fn the_csrf_key_is_created_once_owner_only_and_reread() {
        let dir = tempfile::tempdir().unwrap();
        let first = csrf_key_under(dir.path()).unwrap();
        let second = csrf_key_under(dir.path()).unwrap();
        assert_eq!(first, second);
        let other = tempfile::tempdir().unwrap();
        assert_ne!(csrf_key_under(other.path()).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("secrets").join(CSRF_KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
