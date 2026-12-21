//! Integration tier: OPEN (unauthenticated) daemon HTTP endpoints.
//!
//! Drives the real axum router in-process and asserts status + body shape for
//! every route that `require_auth` lets through without a credential.

use crate::common;
use crate::http;

use axum::http::StatusCode;
use common::with_isolated_env;
use http::{oneshot_json, oneshot_raw};

#[tokio::test]
async fn health_reports_ok_true() {
    let env = with_isolated_env().unwrap();
    let (status, body) = oneshot_json(env.router().unwrap(), "GET", "/api/health", None, None)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], serde_json::json!(true));
    drop(env);
}

#[tokio::test]
async fn mcp_catalog_has_version_and_tools() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // NOTE: `/api/mcp/catalog` is NOT an open path — it is gated by `require_auth`
    // (only `/api/health`, `/api/auth/bootstrap`, and
    // the web-auth routes are open). The mcp-serve stdio bridge reads it with the
    // loopback bearer token, so we authenticate here too.
    let token = common::mint_admin_token(&env)?;
    let (status, body) =
        oneshot_json(env.router()?, "GET", "/api/mcp/catalog", Some(&token), None).await?;
    assert_eq!(status, StatusCode::OK);
    // Version is the compiled crate version — a non-empty string.
    let version = body["version"].as_str().expect("version is a string");
    assert!(!version.is_empty(), "version must not be empty");
    // Tools is an array with real tool entries (registry force-linked via dev-deps).
    let tools = body["tools"].as_array().expect("tools is an array");
    assert!(
        !tools.is_empty(),
        "tool catalog should be populated: got {} tools",
        tools.len()
    );
    // Every tool entry carries a name field.
    assert!(
        tools.iter().all(|t| t.get("name").is_some()),
        "each tool entry must have a name"
    );
    drop(env);
    Ok(())
}

#[tokio::test]
async fn bootstrap_status_available_on_loopback_with_no_tokens() {
    let env = with_isolated_env().unwrap();
    // Fresh DB, zero tokens, loopback peer → bootstrap is available.
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "GET",
        "/api/auth/bootstrap",
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["available"], serde_json::json!(true));
    drop(env);
}

#[tokio::test]
async fn bootstrap_status_unavailable_once_a_token_exists() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let _tok = common::mint_admin_token(&env)?;
    let (status, body) =
        oneshot_json(env.router()?, "GET", "/api/auth/bootstrap", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    // A token now exists → bootstrap closes.
    assert_eq!(body["available"], serde_json::json!(false));
    drop(env);
    Ok(())
}

#[tokio::test]
async fn docs_json_requires_auth() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let _tok = common::mint_admin_token(&env)?;
    let (status, _) = oneshot_raw(env.router()?, "GET", "/docs.json", None, None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    drop(env);
    Ok(())
}

#[tokio::test]
async fn docs_json_served_to_read_role() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = common::mint_token(&env, "read")?;
    let (status, body) =
        oneshot_json(env.router()?, "GET", "/docs.json", Some(&token), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["openapi"].as_str().is_some(),
        "spec must declare an openapi version: {body}"
    );
    assert!(
        body.get("paths").is_some(),
        "spec must carry a paths object"
    );
    drop(env);
    Ok(())
}

fn prod_router(env: &common::IsolatedEnv) -> axum::Router {
    env.scoped_router(false)
}

#[tokio::test]
async fn old_spec_routes_are_gone() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = common::mint_admin_token(&env)?;
    for path in ["/api/openapi.json", "/api/openapi/public.json", "/scalar"] {
        for bearer in [None, Some(token.as_str())] {
            let (status, bytes) = oneshot_raw(prod_router(&env), "GET", path, bearer, None)
                .await
                .unwrap();
            let expected = if bearer.is_none() && path.starts_with("/api/") {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(status, expected, "{path}");
            assert!(
                !String::from_utf8_lossy(&bytes).contains("\"openapi\""),
                "{path}"
            );
        }
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn prefix_confusion_paths_are_not_public() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let _tok = common::mint_admin_token(&env)?;
    for path in [
        "/api/healthX",
        "/api/health/x",
        "/api/health/../v1/auth.token.list",
        "/api/auth/web/signinX",
        "/api/auth/bootstrap/x",
        "/docs.jsonX",
        "/docsX",
        "/docs.json/x",
        "/docs/../docs.json",
    ] {
        let (status, bytes) = oneshot_raw(prod_router(&env), "GET", path, None, None)
            .await
            .unwrap();
        assert_ne!(status, StatusCode::OK, "{path}");
        assert!(
            !String::from_utf8_lossy(&bytes).contains("\"openapi\""),
            "{path}"
        );
    }
    let (status, _) = oneshot_raw(
        prod_router(&env),
        "POST",
        "/api/health/../v1/auth.token.list",
        None,
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_ne!(status, StatusCode::OK);
    drop(env);
    Ok(())
}

#[tokio::test]
async fn catalog_returns_json_document() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // Also auth-gated (consumed by the `orca unit` CLI with a bearer token).
    let token = common::mint_admin_token(&env)?;
    let (status, body) =
        oneshot_json(env.router()?, "GET", "/api/catalog", Some(&token), None).await?;
    assert_eq!(status, StatusCode::OK);
    // The unit catalog is a JSON object/array — assert it decoded to a container.
    assert!(
        body.is_object() || body.is_array(),
        "catalog should be a JSON object or array, got: {body}"
    );
    drop(env);
    Ok(())
}

#[tokio::test]
async fn docs_serves_html_reference_unauthenticated() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let _tok = common::mint_admin_token(&env)?;
    let (status, bytes) = oneshot_raw(env.router()?, "GET", "/docs", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(bytes).expect("docs body is utf-8");
    assert!(html.contains("<title>API Reference</title>"));
    assert!(html.contains(r#"data-url="/docs.json""#));
    assert!(html.contains(r#"id="orca-signin""#));
    assert!(!html.contains("\"paths\""), "shell must not embed the spec");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn docs_auth_script_is_served() {
    let env = with_isolated_env().unwrap();
    let (status, bytes) = oneshot_raw(env.router().unwrap(), "GET", "/docs/auth.js", None, None)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&bytes).contains("/api/auth/web/signin"));
    drop(env);
}

#[tokio::test]
async fn unmatched_api_paths_never_reach_the_ui_fallback() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = common::mint_admin_token(&env)?;
    let dev_router = env.router()?;
    let routers = [dev_router, prod_router(&env)];
    let cases = routers
        .iter()
        .flat_map(|router| [None, Some(token.as_str())].map(|bearer| (router, bearer)));
    for (router, bearer) in cases {
        let expected = if bearer.is_none() {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::NOT_FOUND
        };
        for path in ["/api/nope", "/api/openapi.json", "/api/health/x", "/api/"] {
            let (status, _) = oneshot_raw(router.clone(), "GET", path, bearer, None).await?;
            assert_eq!(status, expected, "{path}");
        }
    }
    drop(env);
    Ok(())
}

const STRICT_CSP: &str = "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

async fn headers_for(router: axum::Router, path: &str) -> anyhow::Result<axum::http::HeaderMap> {
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder()
        .uri(path)
        .body(axum::body::Body::empty())?;
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:9999".parse::<std::net::SocketAddr>()?,
    ));
    Ok(router.oneshot(req).await?.headers().clone())
}

#[tokio::test]
async fn strict_csp_on_api_web_shell_and_docs() {
    let env = with_isolated_env().unwrap();
    for path in ["/api/health", "/", "/api/nope"] {
        let h = headers_for(prod_router(&env), path).await.unwrap();
        assert_eq!(h["content-security-policy"], STRICT_CSP, "{path}");
        assert_eq!(h["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(h["referrer-policy"], "no-referrer", "{path}");
    }
    let h = headers_for(prod_router(&env), "/docs").await.unwrap();
    let csp = h["content-security-policy"].to_str().unwrap();
    assert!(csp.starts_with(STRICT_CSP), "{csp}");
    assert!(csp.contains(
        "script-src 'self' https://cdn.jsdelivr.net/npm/@scalar/api-reference@1.75.0/dist/browser/standalone.js"
    ));
    drop(env);
}

fn router_with_csp_config(env: &common::IsolatedEnv, json: &str) -> anyhow::Result<axum::Router> {
    let path = env.db_path.with_file_name("csp-router.db");
    let conn = db::open(&path)?;
    db::config_store::set(
        &conn,
        "h",
        db::config_store::RowKey {
            host_owner: "h",
            noun: "server",
            name: "csp",
        },
        json,
        "test",
    )?;
    drop(conn);
    let config = contract::config::Config::under(&env.home).with_db_path(path.clone());
    Ok(orca::serve::build_router_with(
        false,
        &path,
        std::sync::Arc::new(config),
        &env.specs_dir(),
    ))
}

#[tokio::test]
async fn csp_config_relaxation_is_applied() {
    let env = with_isolated_env().unwrap();
    let router =
        router_with_csp_config(&env, r#"{"connect-src":["https://api.example"]}"#).unwrap();
    let h = headers_for(router, "/api/health").await.unwrap();
    assert_eq!(
        h["content-security-policy"],
        format!("{STRICT_CSP}; connect-src 'self' https://api.example").as_str()
    );
    drop(env);
}

#[tokio::test]
async fn invalid_csp_config_falls_back_to_strict() {
    let env = with_isolated_env().unwrap();
    let router =
        router_with_csp_config(&env, r#"{"script-src":["* ; frame-ancestors *"]}"#).unwrap();
    let h = headers_for(router, "/api/health").await.unwrap();
    assert_eq!(h["content-security-policy"], STRICT_CSP);
    drop(env);
}

#[tokio::test]
async fn cors_preflight_gets_security_headers() {
    use tower::ServiceExt;
    let env = with_isolated_env().unwrap();
    let mut req = axum::http::Request::builder()
        .method("OPTIONS")
        .uri("/api/health")
        .header("origin", "http://localhost:12000")
        .header("access-control-request-method", "GET")
        .body(axum::body::Body::empty())
        .unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:9999".parse::<std::net::SocketAddr>().unwrap(),
    ));
    let resp = prod_router(&env).oneshot(req).await.unwrap();
    assert_eq!(resp.headers()["content-security-policy"], STRICT_CSP);
    assert_eq!(resp.headers()["x-content-type-options"], "nosniff");
    drop(env);
}

#[tokio::test]
async fn invite_routes_reach_the_router_wide_invite_throttle() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let router = env.router()?;
    let (status, body) = oneshot_json(
        router.clone(),
        "POST",
        "/api/auth/web/signup_status",
        None,
        Some(serde_json::json!({ "invite": "tok-bogus" })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reason"], "invite_invalid", "{body}");

    let (status, body) = oneshot_json(
        router.clone(),
        "POST",
        "/api/auth/web/signup",
        None,
        Some(serde_json::json!({ "username": "pat", "invite": "tok-bogus" })),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let mut last = StatusCode::OK;
    for _ in 0..12 {
        (last, _) = oneshot_json(
            router.clone(),
            "POST",
            "/api/auth/web/signup_status",
            None,
            Some(serde_json::json!({ "invite": "tok-bogus" })),
        )
        .await?;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    drop(env);
    Ok(())
}
