use auth::auth::{
    AuthLogin, AuthLoginArgs, AuthLogout, AuthLogoutArgs, AuthSessionCreate, AuthSessionDelete,
    AuthSessionDetail, AuthStatusArgs, LoginArgs, LoginOutput, LogoutArgs, LogoutOutput,
};
use contract::OrcaTool;
use contract::ToolCtx;
use contract::config::Config;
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
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("orca.db");
    db::set_thread_db_path(db_path.to_str());
    Ok(Fixture { dir })
}

fn seed_admin(username: &str, password: &str) -> anyhow::Result<String> {
    let conn = db::open_default()?;
    let hash = auth::password::hash_password(password)?;
    let now = utils::time::now_rfc3339();
    let id = utils::id::new();
    identities::users::insert(
        &conn,
        &identities::users::NewUser {
            id: &id,
            username,
            password_hash: &hash,
            role: "admin",
            now: &now,
        },
    )?;
    Ok(id)
}

async fn login(h: &Fixture, username: &str, password: &str) -> anyhow::Result<LoginOutput> {
    AuthLogin::run(
        LoginArgs {
            username: Some(username.into()),
            password: Some(password.into()),
        },
        &make_ctx(h),
    )
    .await
}

async fn logout(h: &Fixture) -> anyhow::Result<LogoutOutput> {
    AuthLogout::run(LogoutArgs {}, &make_ctx(h)).await
}

#[tokio::test(flavor = "current_thread")]
async fn login_then_logout_roundtrips() {
    let h = fixture_home().unwrap();
    let uid = seed_admin("alice", "hunter2").unwrap();

    let out = login(&h, "alice", "hunter2").await.unwrap();
    assert_eq!(out.user_id, uid);
    assert_eq!(out.username, "alice");
    assert_eq!(out.role, "admin");

    let path = h.dir.path().join("session");
    assert!(path.exists(), "session file should exist");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "session file must be 0600");
    }

    let sid = std::fs::read_to_string(&path).unwrap();
    let conn = db::open_default().unwrap();
    let row = auth::sessions::find_active(&conn, sid.trim())
        .unwrap()
        .expect("session row");
    assert_eq!(row.user_id, uid);

    let out = logout(&h).await.unwrap();
    assert!(out.revoked, "logout should revoke the active session");
    assert!(!path.exists(), "session file should be removed");
    assert!(
        auth::sessions::find_active(&conn, sid.trim())
            .unwrap()
            .is_none(),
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

    let conn = db::open_default().unwrap();
    assert!(
        auth::sessions::find_active(&conn, &sid1).unwrap().is_none(),
        "prior session must be revoked"
    );
    assert!(
        auth::sessions::find_active(&conn, &sid2).unwrap().is_some(),
        "new session must be active"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn logout_with_no_session_is_noop() {
    let h = fixture_home().unwrap();
    let out = logout(&h).await.unwrap();
    assert!(!out.revoked);
}

#[tokio::test(flavor = "current_thread")]
async fn anthropic_session_create_detail_delete_lifecycle() {
    let h = fixture_home().unwrap();
    let ctx = make_ctx(&h);

    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let anthropic = report
        .providers
        .iter()
        .find(|p| p.provider == "anthropic")
        .expect("anthropic row present");
    assert!(!anthropic.configured);
    assert!(anthropic.identity.is_none());
    for want in ["anthropic", "github", "atlassian"] {
        assert!(
            report.providers.iter().any(|p| p.provider == want),
            "missing provider row {want}"
        );
    }

    let out = AuthSessionCreate::run(
        AuthLoginArgs {
            provider: "anthropic".into(),
            key: Some("sk-ant-secret-1234567890".into()),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(out.provider, "anthropic");
    assert!(out.stored);
    let identity = out.identity.expect("masked identity returned");
    assert_ne!(identity, "sk-ant-secret-1234567890");
    assert_ne!(identity, "");

    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let anthropic = report
        .providers
        .iter()
        .find(|p| p.provider == "anthropic")
        .unwrap();
    assert!(anthropic.configured);
    assert_eq!(anthropic.identity.as_deref(), Some(identity.as_str()));

    let del = AuthSessionDelete::run(
        AuthLogoutArgs {
            provider: "anthropic".into(),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(del.provider, "anthropic");
    assert!(del.removed);

    let del2 = AuthSessionDelete::run(
        AuthLogoutArgs {
            provider: "anthropic".into(),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert!(!del2.removed);

    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let anthropic = report
        .providers
        .iter()
        .find(|p| p.provider == "anthropic")
        .unwrap();
    assert!(!anthropic.configured);
}

#[tokio::test(flavor = "current_thread")]
async fn github_oauth_session_detail_and_delete() {
    let h = fixture_home().unwrap();
    let conn = db::open_default().unwrap();
    auth::oauth_store::upsert(
        &conn,
        &auth::oauth_store::TokenRow {
            service: "github".into(),
            access_token: "gho_test_access_token_abcdef".into(),
            refresh_token: None,
            expires_at: None,
        },
    )
    .unwrap();

    let ctx = make_ctx(&h);
    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let github = report
        .providers
        .iter()
        .find(|p| p.provider == "github")
        .unwrap();
    assert!(github.configured);
    assert!(github.identity.is_some());

    let del = AuthSessionDelete::run(
        AuthLogoutArgs {
            provider: "github".into(),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert!(del.removed);

    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let github = report
        .providers
        .iter()
        .find(|p| p.provider == "github")
        .unwrap();
    assert!(!github.configured);
}

#[tokio::test(flavor = "current_thread")]
async fn session_create_anthropic_without_key_errors() {
    let h = fixture_home().unwrap();
    let err = AuthSessionCreate::run(
        AuthLoginArgs {
            provider: "anthropic".into(),
            key: None,
        },
        &make_ctx(&h),
    )
    .await
    .expect_err("expected error");
    assert!(err.to_string().contains("`key` is required"), "got: {err}");
}

#[tokio::test(flavor = "current_thread")]
async fn session_create_unknown_provider_errors() {
    let h = fixture_home().unwrap();
    let err = AuthSessionCreate::run(
        AuthLoginArgs {
            provider: "gitlab".into(),
            key: None,
        },
        &make_ctx(&h),
    )
    .await
    .expect_err("expected error");
    let msg = err.to_string();
    assert!(msg.contains("unknown provider 'gitlab'"), "got: {msg}");
    assert!(msg.contains("anthropic|github|atlassian"), "got: {msg}");
}

#[tokio::test(flavor = "current_thread")]
async fn session_delete_unknown_provider_errors() {
    let h = fixture_home().unwrap();
    let err = AuthSessionDelete::run(
        AuthLogoutArgs {
            provider: "gitlab".into(),
        },
        &make_ctx(&h),
    )
    .await
    .expect_err("expected error");
    assert!(
        err.to_string().contains("unknown provider 'gitlab'"),
        "got: {err}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn anthropic_session_create_overwrites_existing_key() {
    let h = fixture_home().unwrap();
    let ctx = make_ctx(&h);

    let first = AuthSessionCreate::run(
        AuthLoginArgs {
            provider: "anthropic".into(),
            key: Some("sk-ant-first-000000000000".into()),
        },
        &ctx,
    )
    .await
    .unwrap();
    let second = AuthSessionCreate::run(
        AuthLoginArgs {
            provider: "anthropic".into(),
            key: Some("sk-ant-second-999999999999".into()),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert!(second.stored);
    assert_ne!(
        first.identity, second.identity,
        "masked identity reflects the replacement key"
    );

    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let anthropic = report
        .providers
        .iter()
        .find(|p| p.provider == "anthropic")
        .unwrap();
    assert!(anthropic.configured);
    assert_eq!(anthropic.identity, second.identity);

    let del = AuthSessionDelete::run(
        AuthLogoutArgs {
            provider: "anthropic".into(),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert!(del.removed);
    let del_again = AuthSessionDelete::run(
        AuthLogoutArgs {
            provider: "anthropic".into(),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert!(
        !del_again.removed,
        "only one credential existed after the overwrite"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn atlassian_oauth_session_detail_and_delete() {
    let h = fixture_home().unwrap();
    let conn = db::open_default().unwrap();
    auth::oauth_store::upsert(
        &conn,
        &auth::oauth_store::TokenRow {
            service: "atlassian".into(),
            access_token: "atl_test_access_token_1234567890".into(),
            refresh_token: Some("atl_refresh_abc".into()),
            expires_at: None,
        },
    )
    .unwrap();

    let ctx = make_ctx(&h);
    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let atlassian = report
        .providers
        .iter()
        .find(|p| p.provider == "atlassian")
        .unwrap();
    assert!(atlassian.configured);
    assert!(atlassian.identity.is_some());

    let del = AuthSessionDelete::run(
        AuthLogoutArgs {
            provider: "atlassian".into(),
        },
        &ctx,
    )
    .await
    .unwrap();
    assert!(del.removed);

    let report = AuthSessionDetail::run(AuthStatusArgs {}, &ctx)
        .await
        .unwrap();
    let atlassian = report
        .providers
        .iter()
        .find(|p| p.provider == "atlassian")
        .unwrap();
    assert!(!atlassian.configured);
}
