use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use std::net::SocketAddr;
use tower::ServiceExt;

use crate::common::IsolatedEnv;

pub(crate) async fn mint_member_session_cookie(env: &IsolatedEnv) -> String {
    let conn = db::open_default().unwrap();
    let username = format!("member-{}", utils::id::new());
    let password = "password1234";
    let hash = auth::password::hash_password(password).unwrap();
    let now = utils::time::now_rfc3339();
    identities::users::insert(
        &conn,
        &identities::users::NewUser {
            id: &utils::id::new(),
            username: &username,
            password_hash: &hash,
            role: "member",
            now: &now,
        },
    )
    .unwrap();
    drop(conn);

    let peer: SocketAddr = "127.0.0.1:9999".parse().unwrap();
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/web/signin")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&serde_json::json!({"username": username, "password": password}))
                .unwrap(),
        ))
        .unwrap();
    let mut req = req;
    req.extensions_mut().insert(ConnectInfo(peer));
    let resp = env.router().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "member signin failed");
    resp.headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .expect("signin set a session cookie")
        .to_owned()
}
