use crate::common;
use crate::http;

use axum::http::{HeaderValue, StatusCode};
use common::{
    mint_admin_token, mint_super_admin_token, mint_token, mint_token_with, oneshot_with_headers,
    with_isolated_env,
};
use http::{oneshot_json, oneshot_raw};

const SECRET_ID: &str = "0190c5a8-0000-7000-8000-000000000001";

fn reveals_path() -> String {
    format!("/v1/secrets/{SECRET_ID}/reveals")
}

fn secret_path() -> String {
    format!("/v1/secrets/{SECRET_ID}")
}

#[tokio::test]
async fn users_list_never_echoes_a_token_secret() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) =
        oneshot_json(env.router()?, "GET", "/v1/users", Some(&token), None).await?;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(body["items"].is_array(), "body: {body}");
    assert!(!body.to_string().contains(&token), "{body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn missing_or_bad_token_is_unauthorized() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let _admin = mint_admin_token(&env)?;
    for bearer in [None, Some("orca_not_a_real_token_deadbeef")] {
        let (status, bytes) = oneshot_raw(env.router()?, "GET", "/v1/users", bearer, None).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{bearer:?}");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("auth required"), "{text}");
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn read_role_is_refused_an_admin_read_without_naming_the_role() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    let (status, bytes) =
        oneshot_raw(env.router()?, "GET", "/v1/users", Some(&token), None).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("permission denied (ref ") && !text.contains("admin"),
        "{text}"
    );
    drop(env);
    Ok(())
}

#[tokio::test]
async fn read_role_lists_activities() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    let (status, body) =
        oneshot_json(env.router()?, "GET", "/v1/activities", Some(&token), None).await?;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(body["items"].is_array(), "body: {body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn admin_creates_an_invite() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router()?,
        "POST",
        "/v1/users",
        Some(&token),
        Some(serde_json::json!({ "role": "user" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn unknown_paths_and_legacy_tool_paths_are_not_found() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    for (method, path) in [
        ("GET", "/v1/no_such_resource"),
        ("POST", "/api/v1/users.create"),
        ("POST", "/api/v1/system.detail"),
    ] {
        let (status, _) = oneshot_raw(
            env.router()?,
            method,
            path,
            Some(&token),
            Some(serde_json::json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn read_role_cannot_reveal_and_cannot_tell_unknown_from_forbidden() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    let mut seen = Vec::new();
    for path in [reveals_path(), format!("/v1/secrets/{SECRET_ID}/made_up")] {
        let (status, bytes) = oneshot_raw(
            env.router()?,
            "POST",
            &path,
            Some(&token),
            Some(serde_json::json!({ "reason": "probe" })),
        )
        .await?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let generic = text.split(" (ref ").next().unwrap_or_default().to_owned();
        seen.push((status, generic.replace(&path, "<path>")));
    }
    assert_eq!(seen[0].0, StatusCode::FORBIDDEN, "{seen:?}");
    assert_eq!(seen[0].0, seen[1].0, "{seen:?}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn admin_tokens_cannot_write_secrets() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    for token in [
        mint_token_with(&env, "read", true)?,
        mint_admin_token(&env)?,
    ] {
        for (method, path, body) in [
            (
                "POST",
                "/v1/secrets".to_owned(),
                serde_json::json!({ "name": "s", "value": "v" }),
            ),
            ("PATCH", secret_path(), serde_json::json!({ "value": "v" })),
            ("DELETE", secret_path(), serde_json::json!({})),
        ] {
            let (status, bytes) =
                oneshot_raw(env.router()?, method, &path, Some(&token), Some(body)).await?;
            let text = String::from_utf8_lossy(&bytes);
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {text}");
        }
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn only_a_super_admin_token_reveals_a_secret() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let conn = db::with_thread_db_path(&env.db_path, db::open_default)?;
    conn.execute(
        "INSERT INTO secrets (id, name, backend, ref_path, created_at, updated_at)
         VALUES (?1, 's', 'inline', '', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        [SECRET_ID],
    )?;
    db::with_thread_db_path(&env.db_path, || {
        ::settings::set(&::secrets::inline_key("s"), "v")
    })?;
    drop(conn);
    for (token, expected) in [
        (mint_admin_token(&env)?, StatusCode::FORBIDDEN),
        (mint_super_admin_token(&env)?, StatusCode::OK),
    ] {
        let (status, body) = oneshot_json(
            env.router()?,
            "POST",
            &reveals_path(),
            Some(&token),
            Some(serde_json::json!({ "reason": "probe" })),
        )
        .await?;
        assert_eq!(status, expected, "reveal: {body}");
        if expected == StatusCode::OK {
            assert_eq!(body["value"]["value"], "v", "body: {body}");
        }
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn a_dry_run_query_returns_a_plan() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router()?,
        "POST",
        "/v1/shares?dryRun=true",
        Some(&token),
        Some(serde_json::json!({ "name": "data", "backend": "nfs", "fstype": "nfs4" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(body["plan"].is_object(), "body: {body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn a_member_session_cannot_list_users() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let _admin = mint_admin_token(&env)?;
    let cookie = crate::member_session::mint_member_session_cookie(&env).await?;
    let (status, _) = oneshot_with_headers(
        env.router()?,
        common::RawRequest {
            method: "GET",
            path: "/v1/users",
            bearer: None,
            json_body: None,
            headers: &[("cookie", HeaderValue::from_str(&cookie)?)],
        },
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    drop(env);
    Ok(())
}

#[tokio::test]
async fn mcp_tools_call_enforces_role() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let read = mint_token(&env, "read")?;
    let admin = mint_admin_token(&env)?;
    for (token, tool, arguments) in [
        (
            &read,
            "secrets_reveals_create",
            serde_json::json!({ "id": SECRET_ID, "reason": "probe" }),
        ),
        (
            &admin,
            "secrets_patch",
            serde_json::json!({ "id": SECRET_ID, "value": "v" }),
        ),
        (
            &read,
            "systems_patch",
            serde_json::json!({ "id": SECRET_ID, "tier": "insecure" }),
        ),
    ] {
        let (status, body) = oneshot_json(
            env.router()?,
            "POST",
            "/api/mcp",
            Some(token),
            Some(serde_json::json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{tool}: {body}");
        assert_eq!(body["error"]["code"], -32000, "{tool}: {body}");
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn mcp_endpoint_initializes_and_requires_auth() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let init = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" });
    let (status, body) = oneshot_json(
        env.router()?,
        "POST",
        "/api/mcp",
        Some(&token),
        Some(init.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["result"]["serverInfo"]["name"], "orca");
    let (status, _) = oneshot_json(env.router()?, "POST", "/api/mcp", None, Some(init)).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    drop(env);
    Ok(())
}
