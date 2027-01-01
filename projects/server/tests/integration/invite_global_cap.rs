use std::net::SocketAddr;

use auth::users::{SignupKey, SignupStatus, UserBootstrap, UserDraft, UserKey};
use contract::ToolCtx;
use contract::resource::{Resource, SubResource};
use contract::roles::RoleName;
use contract::transport::{CallerTransport, ReplyHeaders};

fn ctx_from(last: u8, home: &std::path::Path) -> ToolCtx {
    let mut ctx = ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(home)));
    ctx.register_service(CallerTransport {
        peer: SocketAddr::from(([198, 51, 100, last], 40000)),
        tls: true,
        forwarded_for: Vec::new(),
        session_id: None,
        host: None,
    });
    ctx.register_service(ReplyHeaders::default());
    ctx
}

fn seed_admin_and_invite(path: &std::path::Path, conn: &db::Conn) -> anyhow::Result<()> {
    db::with_thread_db_path(path, || {
        identities::users::insert(&identities::users::NewUser {
            id: "u_admin",
            username: "root-admin",
            password_hash: "h",
            role: identities::users::UserRole::Admin,
            now: "t",
        })
    })?;
    auth::invites::insert(
        conn,
        &auth::invites::NewInvite {
            id: &utils::id::new(),
            token_hash: &auth::invites::token_hash("tok-valid"),
            created_by: "u_admin",
            created_by_name: "root-admin",
            note: None,
            grants: &["role:user".to_owned()],
            send_to: None,
            device_access: None,
            max_uses: 1,
            created_at_ms: 0,
            expires_at_ms: utils::time::now_millis_since_epoch() + 3_600_000,
        },
    )?;
    Ok(())
}

#[tokio::test]
async fn a_valid_invite_redeems_while_the_global_cap_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    let conn = db::open_unencrypted(&path).unwrap();
    seed_admin_and_invite(&path, &conn).unwrap();
    drop(conn);

    let mut last = auth::throttle::CheckOutcome::Allowed;
    for i in 0..300 {
        last = auth::signin::INVITE_FAILURES.failure(&format!("filler-{i}"));
    }
    assert!(matches!(
        last,
        auth::throttle::CheckOutcome::Throttled { .. }
    ));

    let home = dir.path().to_path_buf();
    let (bad, ok_status, ok) = db::with_db_path(path, async move {
        let bad = SignupStatus::get(
            SignupKey {
                invite: Some("tok-wrong".into()),
            },
            &ctx_from(10, &home),
        )
        .await
        .err()
        .and_then(|e| e.downcast_ref::<contract::OrcaError>().map(|e| e.kind));
        let ok_status = SignupStatus::get(
            SignupKey {
                invite: Some("tok-valid".into()),
            },
            &ctx_from(11, &home),
        )
        .await
        .map(|s| s.allowed);
        let ok = UserBootstrap::post(
            UserKey {
                id: "01936f5e-0000-7000-8000-000000000002".parse().unwrap(),
            },
            UserDraft {
                role: RoleName::User,
                state: None,
                username: Some("pat".into()),
                password: None,
                email: None,
                note: None,
                expires_in: None,
                max_uses: None,
                device_access: None,
                invite: Some("tok-valid".into()),
            },
            &ctx_from(12, &home),
        )
        .await
        .is_ok();
        (bad, ok_status.ok(), ok)
    })
    .await;
    assert_eq!(bad, Some(contract::ErrorKind::RateLimited));
    assert_eq!(ok_status, Some(true));
    assert!(ok);
}
