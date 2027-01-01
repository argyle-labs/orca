use auth::signin::{CURRENT, OrcaSession, SessionDraft, SessionKey, SessionKind};
use contract::ToolCtx;
use contract::api::Mutation;
use contract::config::Config;
use contract::resource::Resource;
use std::sync::Arc;

#[derive(Debug)]
pub struct Fixture {
    pub dir: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        db::set_thread_db_path(None);
    }
}

fn make_ctx(h: &Fixture) -> ToolCtx {
    ToolCtx::new(Arc::new(Config::under(h.dir.path())))
}

fn fixture_home() -> anyhow::Result<Fixture> {
    auth::testing::member_pki()?;
    db::consistent::testing::solo();
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("orca.db");
    db::set_thread_db_path(db_path.to_str());
    Ok(Fixture { dir })
}

fn seed_admin(username: &str, password: &str) -> anyhow::Result<String> {
    let hash = auth::password::hash_password(password)?;
    let now = utils::time::now_rfc3339();
    let id = utils::id::new();
    db::pool::Db::process().write(|c| {
        identities::users::insert(
            c,
            &identities::users::NewUser {
                id: &id,
                username,
                password_hash: &hash,
                role: "admin",
                now: &now,
            },
        )
    })?;
    Ok(id)
}

fn applied(mutation: Mutation<OrcaSession>) -> anyhow::Result<OrcaSession> {
    let Mutation::Applied { value } = mutation else {
        anyhow::bail!("expected an applied write");
    };
    Ok(value)
}

async fn login(h: &Fixture, username: &str, password: &str) -> anyhow::Result<OrcaSession> {
    OrcaSession::create(
        SessionDraft {
            kind: SessionKind::Host,
            username: Some(username.into()),
            password: Some(password.into()),
            client: None,
            redirect_uri: None,
            state: None,
            code_challenge: None,
            code_challenge_method: None,
            code: None,
            code_verifier: None,
            insecure_ok: false,
            phase: None,
            ceremony: None,
            credential: None,
            approval_client: None,
            poll_secret: None,
        },
        &make_ctx(h),
    )
    .await
    .and_then(applied)
}

async fn logout(h: &Fixture) -> anyhow::Result<OrcaSession> {
    OrcaSession::delete(SessionKey { id: CURRENT.into() }, &make_ctx(h))
        .await
        .and_then(applied)
}

#[tokio::test(flavor = "current_thread")]
async fn login_then_logout_roundtrips() {
    let h = fixture_home().unwrap();
    let uid = seed_admin("alice", "hunter2").unwrap();

    let out = login(&h, "alice", "hunter2").await.unwrap();
    assert_eq!(out.user_id, uid);
    assert_eq!(out.username, "alice");
    assert_eq!(out.role, contract::roles::RoleName::Admin);

    let path = h.dir.path().join("session");
    assert!(path.exists(), "session file should exist");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "session file must be 0600");
    }

    let sid = std::fs::read_to_string(&path).unwrap();
    let row = auth::sessions::find_active(sid.trim())
        .unwrap()
        .expect("session row");
    assert_eq!(row.user_id, uid);

    let out = logout(&h).await.unwrap();
    assert_eq!(out.user_id, uid, "logout returns the revoked session");
    assert!(!path.exists(), "session file should be removed");
    assert!(
        auth::sessions::find_active(sid.trim()).unwrap().is_none(),
        "session row should be revoked"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_password_rejected() {
    let h = fixture_home().unwrap();
    seed_admin("bob", "correct-horse").unwrap();
    let err = login(&h, "bob", "wrong").await.unwrap_err();
    assert!(
        err.to_string().contains("invalid credentials"),
        "got: {err}"
    );
    let path = h.dir.path().join("session");
    assert!(!path.exists(), "no session file on failed login");
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_user_rejected() {
    let h = fixture_home().unwrap();
    let err = login(&h, "ghost", "anything").await.unwrap_err();
    assert!(
        err.to_string().contains("invalid credentials"),
        "got: {err}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn second_login_revokes_prior_session() {
    let h = fixture_home().unwrap();
    seed_admin("carol", "pw1").unwrap();
    let first = login(&h, "carol", "pw1").await.unwrap();
    assert_eq!(first.username, "carol");
    let path = h.dir.path().join("session");
    let sid1 = std::fs::read_to_string(&path).unwrap().trim().to_owned();

    login(&h, "carol", "pw1").await.unwrap();
    let sid2 = std::fs::read_to_string(&path).unwrap().trim().to_owned();
    assert_ne!(sid1, sid2, "second login mints a fresh sid");

    assert!(
        auth::sessions::find_active(&sid1).unwrap().is_none(),
        "prior session must be revoked"
    );
    assert!(
        auth::sessions::find_active(&sid2).unwrap().is_some(),
        "new session must be active"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn logout_with_no_session_is_not_found() {
    let h = fixture_home().unwrap();
    let err = logout(&h).await.unwrap_err();
    assert!(err.to_string().contains("no CLI session"), "got: {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn host_sign_in_is_refused_while_local_login_is_off() {
    let h = fixture_home().unwrap();
    seed_admin("bob", "hunter2").unwrap();
    db::pool::Db::process()
        .write(|c| db::settings::set(c, auth::signin::LOCAL_LOGIN_SETTING, "false"))
        .unwrap();
    let err = login(&h, "bob", "hunter2").await.unwrap_err().to_string();
    assert!(err.contains("local sign-in is turned off"), "{err}");
}

#[tokio::test(flavor = "current_thread")]
async fn host_sign_in_is_refused_from_another_machine() {
    let h = fixture_home().unwrap();
    seed_admin("carol", "hunter2").unwrap();
    let mut ctx = make_ctx(&h);
    ctx.register_service(contract::transport::CallerTransport {
        peer: std::net::SocketAddr::from(([203, 0, 113, 9], 40000)),
        tls: true,
        forwarded_for: Vec::new(),
        session_id: None,
        host: None,
    });
    let err = OrcaSession::create(
        SessionDraft {
            kind: SessionKind::Host,
            username: Some("carol".into()),
            password: Some("hunter2".into()),
            client: None,
            redirect_uri: None,
            state: None,
            code_challenge: None,
            code_challenge_method: None,
            code: None,
            code_verifier: None,
            insecure_ok: false,
            phase: None,
            ceremony: None,
            credential: None,
            approval_client: None,
            poll_secret: None,
        },
        &ctx,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("on this host only"), "{err}");
}
