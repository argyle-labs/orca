use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use orca_server::serve::auth_routes::{InviteStatusRequest, SignupRequest, invite_status, signup};
use std::sync::Arc;

fn peer(last: u8) -> ConnectInfo<SocketAddr> {
    ConnectInfo(SocketAddr::from(([198, 51, 100, last], 40000)))
}

fn seed_admin_and_invite(conn: &db::Conn) -> anyhow::Result<()> {
    identities::users::insert(
        conn,
        &identities::users::NewUser {
            id: "u_admin",
            username: "root-admin",
            password_hash: "h",
            role: "admin",
            now: "t",
        },
    )?;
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
    seed_admin_and_invite(&conn).unwrap();
    drop(conn);

    let invites = Extension(Arc::new(auth::throttle::InviteThrottle::default()));
    let mut last = auth::throttle::CheckOutcome::Allowed;
    for i in 0..300 {
        last = invites.failure(&format!("filler-{i}"));
    }
    assert!(matches!(
        last,
        auth::throttle::CheckOutcome::Throttled { .. }
    ));

    let (bad, ok_status, ok) = db::with_db_path(path, async {
        let bad = invite_status(
            peer(10),
            HeaderMap::new(),
            invites.clone(),
            Json(InviteStatusRequest {
                invite: "tok-wrong".into(),
            }),
        )
        .await
        .status();
        let ok_status = invite_status(
            peer(11),
            HeaderMap::new(),
            invites.clone(),
            Json(InviteStatusRequest {
                invite: "tok-valid".into(),
            }),
        )
        .await
        .status();
        let ok = signup(
            peer(12),
            None,
            HeaderMap::new(),
            invites.clone(),
            Json(SignupRequest {
                username: "pat".into(),
                password: None,
                invite: Some("tok-valid".into()),
            }),
        )
        .await
        .status();
        (bad, ok_status, ok)
    })
    .await;
    assert_eq!(bad, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(ok_status, StatusCode::OK);
    assert_eq!(ok, StatusCode::OK);
}
