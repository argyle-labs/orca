// Free-form JSON assertions against real HTTP responses — `serde_json::Value`
// is intentional here (see common/mod.rs).
#![allow(clippy::disallowed_types)]

//! Integration tier: authenticated `/api/v1/*` tool surface.
//!
//! Drives the real axum router in-process with a minted bearer token, hitting
//! read-only / pure-compute tool handlers (no host mutation, no network, no
//! subprocess). Also covers the auth-failure paths: no token → 401, bad token
//! → 401, wrong-role → 403 (exercises `require_auth` + `require_tool_role`).

mod common;
mod http;

use axum::http::{HeaderValue, StatusCode};
use common::{
    mint_admin_token, mint_token, mint_token_with, oneshot_with_headers, with_isolated_env,
};
use http::{oneshot_json, oneshot_raw};

// ── successful authenticated dispatch ───────────────────────────────────────

#[tokio::test]
async fn system_health_sweeps_every_system_with_admin_token() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.health",
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    // No id => every system in the mesh. The LOCAL one is always the first row,
    // because it is the one report that needs no network to produce.
    let systems = body["systems"]
        .as_array()
        .unwrap_or_else(|| panic!("mesh sweep must return `systems`: {body}"));
    let local = systems
        .first()
        .unwrap_or_else(|| panic!("the local system is always reported: {body}"));
    let health = &local["health"];
    assert!(
        health["healthy"].is_boolean(),
        "healthy must be a bool: {body}"
    );
    assert!(
        health["version"].as_str().is_some_and(|v| !v.is_empty()),
        "version must be a non-empty string: {body}"
    );
    assert!(
        health.get("daemon").is_some(),
        "daemon runtime snapshot must be present: {body}"
    );
    assert!(
        health.get("machineId").is_some(),
        "machineId must be present: {body}"
    );
    drop(env);
    Ok(())
}

/// Naming ONE system by id answers with that system's bare `HealthReport` —
/// the shape every existing decoder of this verb already reads. The id is the
/// resource being asked about, not a host selector (#647).
#[tokio::test]
async fn system_health_by_id_returns_one_bare_report() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    std::fs::write(
        utils::home::orca_home()
            .expect("sandboxed state dir")
            .join("machine_id"),
        utils::id::new(),
    )
    .expect("seed machine_id");
    let (_, sweep) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.health",
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    let local = &sweep["systems"][0]["health"];
    let machine_id = local["machineId"].as_str().unwrap_or_default().to_owned();
    let display_name = local["displayName"].as_str().unwrap_or_default().to_owned();
    assert!(
        !machine_id.is_empty() && !display_name.is_empty(),
        "sweep must identify the system: {sweep}"
    );

    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.health",
        Some(&token),
        Some(serde_json::json!({ "id": machine_id })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(
        body["healthy"].is_boolean(),
        "a single-system answer is a bare HealthReport: {body}"
    );
    assert!(
        body.get("systems").is_none(),
        "a single-system answer must NOT be a mesh sweep: {body}"
    );

    // A name is not an id (#783): refused, never resolved.
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.health",
        Some(&token),
        Some(serde_json::json!({ "id": display_name })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body.to_string().contains("expected a system id (UUID)"),
        "body: {body}"
    );
    drop(env);
    Ok(())
}

/// A blank id is an invalid id, never "absent": on a read it would widen to a
/// sweep, on a mutation to "this system" or "no filter".
#[tokio::test]
async fn blank_id_is_rejected_naming_the_argument() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    for (tool, args) in [
        ("system.health", serde_json::json!({ "id": "" })),
        ("system.health", serde_json::json!({ "id": "   " })),
        (
            "storage.mount.update",
            serde_json::json!({ "id": "", "enabled": false }),
        ),
        (
            "storage.mount.update",
            serde_json::json!({ "id": "   ", "enabled": false }),
        ),
    ] {
        let (status, body) = oneshot_json(
            env.router().unwrap(),
            "POST",
            &format!("/api/v1/{tool}"),
            Some(&token),
            Some(args.clone()),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{tool} {args}: {body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains(&format!("invalid args for {tool}: id:"))),
            "{tool} {args}: {body}"
        );
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn system_detail_capabilities_view_lists_capabilities() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.detail",
        Some(&token),
        Some(serde_json::json!({ "view": "capabilities" })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    // Untagged Capabilities variant → { "capabilities": [ ... ] }.
    assert!(
        body["capabilities"].is_array(),
        "capabilities view must return a capabilities array: {body}"
    );
    drop(env);
    Ok(())
}

#[tokio::test]
async fn auth_token_list_round_trips_minted_token() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/auth.token.list",
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let tokens = body["tokens"].as_array().expect("tokens array present");
    assert_eq!(tokens.len(), 1, "the one minted token should be listed");
    assert_eq!(tokens[0]["name"], serde_json::json!("integration"));
    assert_eq!(tokens[0]["role"], serde_json::json!("admin"));
    // The list surface never leaks plaintext or hash.
    assert!(
        !body.to_string().contains(&token),
        "token plaintext must not appear in the list body"
    );
    drop(env);
    Ok(())
}

// ── auth failure paths ──────────────────────────────────────────────────────

#[tokio::test]
async fn missing_token_is_unauthorized() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // A token exists in the DB, so the loopback bootstrap fallback stays closed
    // for non-token_create paths.
    let _admin = mint_admin_token(&env)?;
    let (status, bytes) = oneshot_raw(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.health",
        None,
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("auth required"),
        "401 body should explain the failure: {text}"
    );
    drop(env);
    Ok(())
}

#[tokio::test]
async fn bad_token_is_unauthorized() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let _admin = mint_admin_token(&env)?;
    let (status, bytes) = oneshot_raw(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.health",
        Some("orca_not_a_real_token_deadbeef"),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("auth required"), "got: {text}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn read_role_token_forbidden_on_admin_tool() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // `config.upsert` derives REQUIRED_ROLE = "admin" — it WRITES. A read-role
    // token authenticates (require_auth passes) but fails the per-tool role
    // gate (require_tool_role) → 403.
    //
    // This used to probe `system.health`, which derived "admin" only because
    // the classifier's read-shaped set was `list|detail|search` and nothing
    // else. A health probe changes nothing and requiring admin for it was the
    // gap, not the rule (#636) — so the test now names a verb that genuinely
    // mutates.
    let token = mint_token(&env, "read")?;
    let (status, bytes) = oneshot_raw(
        env.router().unwrap(),
        "POST",
        "/api/v1/config.upsert",
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN, "expected 403 for read role");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("config.upsert")
            && text.contains("permission denied (ref ")
            && !text.contains("admin"),
        "403 body names the tool, never the required role: {text}"
    );
    drop(env);
    Ok(())
}

#[tokio::test]
async fn read_role_token_allowed_on_any_role_tool() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // `system.detail` derives REQUIRED_ROLE = "any" (read-shaped verb), so a
    // read-role token passes the role gate.
    let token = mint_token(&env, "read")?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.detail",
        Some(&token),
        Some(serde_json::json!({ "view": "capabilities" })),
    )
    .await
    .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "read role should pass on any-tool: {body}"
    );
    assert!(body["capabilities"].is_array(), "body: {body}");
    drop(env);
    Ok(())
}

/// A blank `peer` selector is refused, never read as "run on this system".
#[tokio::test]
async fn blank_peer_selector_is_rejected() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    for peer in ["", "   "] {
        let (status, body) = oneshot_json(
            env.router().unwrap(),
            "POST",
            "/api/v1/system.health",
            Some(&token),
            Some(serde_json::json!({ "peer": peer })),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{peer:?}: {body}");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("peer: ")),
            "{peer:?}: {body}"
        );
    }
    drop(env);
    Ok(())
}

/// The body `peer` is validated even when the `X-Orca-Peer` header is given.
#[tokio::test]
async fn blank_body_peer_is_rejected_beside_a_header() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_with_peer_header(
        env.router().unwrap(),
        &token,
        HeaderValue::from_static("host-a"),
        serde_json::json!({ "peer": "" }),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("peer: a blank"), "{body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn blank_peer_header_is_rejected() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_with_peer_header(
        env.router().unwrap(),
        &token,
        HeaderValue::from_static("   "),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("peer: a blank"), "{body}");
    drop(env);
    Ok(())
}

/// A header and body `peer` naming different systems is ambiguous, so neither wins.
#[tokio::test]
async fn conflicting_header_and_body_peer_is_rejected() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_with_peer_header(
        env.router().unwrap(),
        &token,
        HeaderValue::from_static("host-a"),
        serde_json::json!({ "peer": "host-b" }),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("peer: "), "{body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn non_utf8_peer_header_is_rejected_as_such() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_with_peer_header(
        env.router().unwrap(),
        &token,
        HeaderValue::from_bytes(b"host-\xff").unwrap(),
        serde_json::json!({}),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("not valid UTF-8"), "{body}");
    drop(env);
    Ok(())
}

async fn oneshot_with_peer_header(
    router: axum::Router,
    token: &str,
    peer: HeaderValue,
    body: serde_json::Value,
) -> anyhow::Result<(StatusCode, String)> {
    let (status, bytes) = oneshot_with_headers(
        router,
        common::RawRequest {
            method: "POST",
            path: "/api/v1/system.health",
            bearer: Some(token),
            json_body: Some(body.to_string().into_bytes()),
            headers: &[("x-orca-peer", peer)],
        },
    )
    .await?;
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

// ── role gate keys off the decoded tool name (#819) ─────────────────────────

/// `auth.token.create` is admin-only; a read token reaching it could mint
/// itself an admin token.
const ENCODED_ADMIN_TOOL: &str = "/api/v1/auth.token%2Ecreate";

#[tokio::test]
async fn read_token_forbidden_on_a_percent_encoded_admin_tool() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    for path in [
        ENCODED_ADMIN_TOOL,
        "/api/v1/auth%2Etoken%2Ecreate",
        "/api/v1/auth.token%2ecreate",
        "/api/v1/%61uth.token.create",
    ] {
        let (status, bytes) = oneshot_raw(
            env.router().unwrap(),
            "POST",
            path,
            Some(&token),
            Some(serde_json::json!({ "name": "x", "role": "admin", "execute": true })),
        )
        .await
        .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {text}");
        assert!(text.contains("auth.token.create"), "{path}: {text}");
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn double_encoded_or_mixed_case_tool_names_are_unknown() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // Even an admin gets a 404: no tool answers to these spellings.
    let token = mint_admin_token(&env)?;
    for path in [
        "/api/v1/auth.token%252Ecreate",
        "/api/v1/Auth.Token.Create",
        "/api/v1/auth.token.CREATE",
    ] {
        let (status, bytes) = oneshot_raw(
            env.router().unwrap(),
            "POST",
            path,
            Some(&token),
            Some(serde_json::json!({ "name": "x", "role": "admin", "execute": true })),
        )
        .await
        .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {text}");
        assert!(text.contains("tool.unknown"), "{path}: {text}");
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn admin_token_still_reaches_admin_tools() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/auth.token.create",
        Some(&token),
        Some(serde_json::json!({ "name": "x", "role": "read", "execute": true })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert!(body["token"].is_string(), "body: {body}");
    drop(env);
    Ok(())
}

const PLUGIN_ANY_TOOL: &str = "http_api_v1_plugin.ping";
const PLUGIN_ADMIN_TOOL: &str = "http_api_v1_plugin.reset";

fn install_fake_plugin() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        dispatch::set_dynamic_dispatch(
            Box::new(|name, _args, _caller| {
                name.starts_with("http_api_v1_plugin.")
                    .then(|| Ok(serde_json::json!({ "ran": name })))
            }),
            Box::new(|| {
                [PLUGIN_ANY_TOOL, PLUGIN_ADMIN_TOOL]
                    .into_iter()
                    .map(|n| serde_json::json!({ "name": n }))
                    .collect()
            }),
        );
    });
    dispatch::tool_roles::install_plugin_tools([
        (
            PLUGIN_ANY_TOOL.to_owned(),
            dispatch::tool_roles::PluginToolPolicy::from_manifest(
                dispatch::tool_roles::ToolRole::Any,
            )
            .execute_gated(true),
        ),
        (
            PLUGIN_ADMIN_TOOL.to_owned(),
            dispatch::tool_roles::PluginToolPolicy::from_manifest(
                dispatch::tool_roles::ToolRole::Admin,
            ),
        ),
    ]);
}

#[tokio::test]
async fn read_token_routes_to_an_any_role_plugin_tool_but_not_an_admin_one() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    install_fake_plugin();
    let token = mint_token(&env, "read")?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        &format!("/api/v1/{PLUGIN_ANY_TOOL}"),
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["ran"], PLUGIN_ANY_TOOL, "body: {body}");

    let (status, _) = oneshot_raw(
        env.router().unwrap(),
        "POST",
        "/api/v1/http_api_v1_plugin%2Ereset",
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN);
    drop(env);
    Ok(())
}

#[tokio::test]
async fn admin_token_routes_to_an_admin_plugin_tool() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    install_fake_plugin();
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        &format!("/api/v1/{PLUGIN_ADMIN_TOOL}"),
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["ran"], PLUGIN_ADMIN_TOOL, "body: {body}");
    drop(env);
    Ok(())
}

/// The fixed diagnostics/UPS reads are `any` and route through the REST
/// dispatcher, so the role gate must know them (MCP-stdio reaches them here).
#[tokio::test]
async fn read_token_reaches_fixed_surface_reads() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    for tool in ["diagnostics.diagnose", "ups.state", "ups.config"] {
        let (status, bytes) = oneshot_raw(
            env.router().unwrap(),
            "POST",
            &format!("/api/v1/{tool}"),
            Some(&token),
            Some(serde_json::json!({})),
        )
        .await
        .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert_ne!(status, StatusCode::NOT_FOUND, "{tool}: {text}");
        assert_ne!(status, StatusCode::FORBIDDEN, "{tool}: {text}");
    }
    drop(env);
    Ok(())
}

/// A body `peer` forwards an unknown name like the `X-Orca-Peer` header does.
#[tokio::test]
async fn body_peer_forwards_a_locally_unknown_tool() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let path = "/api/v1/peer_only_plugin.tool";
    let (status, bytes) = oneshot_raw(
        env.router().unwrap(),
        "POST",
        path,
        Some(&token),
        Some(serde_json::json!({ "peer": "host-a" })),
    )
    .await
    .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("tool.unknown"), "{status}: {text}");

    for body in [
        serde_json::json!({}),
        serde_json::json!({ "peer": "  " }),
        serde_json::json!({ "args": { "peer": "host-a" } }),
    ] {
        let (status, bytes) = oneshot_raw(
            env.router().unwrap(),
            "POST",
            path,
            Some(&token),
            Some(body.clone()),
        )
        .await
        .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}: {text}");
        assert!(text.contains("tool.unknown"), "{body}: {text}");
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn read_role_token_forbidden_on_secrets_detail() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    let (status, bytes) = oneshot_raw(
        env.router().unwrap(),
        "POST",
        "/api/v1/secrets.detail",
        Some(&token),
        Some(serde_json::json!({ "name": "s" })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN, "expected 403 for read role");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("secrets.detail")
            && text.contains("permission denied (ref ")
            && !text.contains("admin"),
        "403 body names the tool, never the required role: {text}"
    );
    drop(env);
    Ok(())
}

/// Below admin, an unknown tool and a forbidden one answer identically.
#[tokio::test]
async fn read_role_cannot_tell_unknown_from_forbidden() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    let mut seen = Vec::new();
    for tool in ["secrets.detail", "secrets.detali"] {
        let (status, bytes) = oneshot_raw(
            env.router().unwrap(),
            "POST",
            &format!("/api/v1/{tool}"),
            Some(&token),
            Some(serde_json::json!({ "name": "s" })),
        )
        .await
        .unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let body = text
            .replace(tool, "<tool>")
            .split(" (ref ")
            .next()
            .unwrap()
            .to_owned();
        seen.push((status, body));
    }
    assert_eq!(seen[0].0, StatusCode::FORBIDDEN);
    assert_eq!(seen[0], seen[1]);
    drop(env);
    Ok(())
}

#[tokio::test]
async fn can_mutate_read_token_forbidden_on_secrets_upsert() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token_with(&env, "read", true)?;
    let (status, bytes) = oneshot_raw(
        env.router().unwrap(),
        "POST",
        "/api/v1/secrets.upsert",
        Some(&token),
        Some(serde_json::json!({ "name": "s", "value": "v", "execute": true })),
    )
    .await
    .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::FORBIDDEN, "body: {text}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn mcp_tools_call_secrets_detail_refuses_read_token() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_token(&env, "read")?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/mcp",
        Some(&token),
        Some(serde_json::json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": "secrets.detail", "arguments": { "name": "s" } }
        })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["error"]["code"], -32000, "body: {body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn mcp_tools_call_secrets_put_refuses_admin_token() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/mcp",
        Some(&token),
        Some(serde_json::json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "name": "secrets.put", "arguments": { "name": "s", "value": "v" } }
        })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["error"]["code"], -32000, "body: {body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn admin_token_cannot_write_secrets() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    for (tool, args) in [
        (
            "secrets.upsert",
            serde_json::json!({ "name": "s", "value": "v", "execute": true }),
        ),
        (
            "secrets.put",
            serde_json::json!({ "name": "s", "value": "v", "execute": true }),
        ),
        (
            "secrets.restore",
            serde_json::json!({ "name": "s", "execute": true }),
        ),
    ] {
        let (status, bytes) = oneshot_raw(
            env.router().unwrap(),
            "POST",
            &format!("/api/v1/{tool}"),
            Some(&token),
            Some(args),
        )
        .await
        .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::FORBIDDEN, "{tool}: {text}");
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn admin_token_reads_secret_value() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let conn = db::with_thread_db_path(&env.db_path, db::open_default).unwrap();
    conn.execute(
        "INSERT INTO secrets (name, backend, ref_path, created_at, updated_at)
         VALUES ('s', 'inline', '', '', '')",
        [],
    )
    .unwrap();
    db::settings::secret_set(&conn, "s", "v").unwrap();
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/secrets.detail",
        Some(&token),
        Some(serde_json::json!({ "name": "s" })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "detail: {body}");
    assert_eq!(body["value"], "v", "body: {body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn unknown_tool_is_not_found() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    // Authenticated + admin, but the tool does not exist → registry 404.
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.no_such_tool",
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::NOT_FOUND, "body: {body}");
    drop(env);
    Ok(())
}

// ── HTTP JSON-RPC MCP endpoint (#538 P2 Phase 1) ────────────────────────────

#[tokio::test]
async fn mcp_endpoint_initialize_returns_server_info() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/mcp",
        Some(&token),
        Some(serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["result"]["serverInfo"]["name"], "orca");
    assert_eq!(body["id"], 1);
    drop(env);
    Ok(())
}

#[tokio::test]
async fn mcp_endpoint_requires_auth() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // A token exists so bootstrap stays closed; no bearer → 401 before dispatch.
    let _admin = mint_admin_token(&env)?;
    let (status, _body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/mcp",
        None,
        Some(serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    drop(env);
    Ok(())
}

#[tokio::test]
async fn mcp_endpoint_tools_call_enforces_role() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    // A read-role caller must be rejected by the re-applied per-tool RBAC on an
    // admin-gated tool — a JSON-RPC authz error (-32000), never a dispatch.
    let token = mint_token(&env, "read")?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/mcp",
        Some(&token),
        Some(serde_json::json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "config.upsert", "arguments": {} }
        })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(
        body["error"]["code"], -32000,
        "insufficient role must return an authz error: {body}"
    );
    drop(env);
    Ok(())
}

// ── ?dryRun= query opt-in ───────────────────────────────────────────────────

#[tokio::test]
async fn dry_run_query_plans_a_gated_tool() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.profile?dryRun=true",
        Some(&token),
        Some(serde_json::json!({ "plugin": "docker" })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["dryRun"], serde_json::json!(true), "body: {body}");
    assert_eq!(body["tool"], serde_json::json!("system.profile"));
    drop(env);
    Ok(())
}

#[tokio::test]
async fn dry_run_query_runs_an_aware_tool_in_plan_mode() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let share = tempfile::tempdir().unwrap();
    let path = share.path().to_string_lossy().to_string();
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/storage.share.repair-permissions?dryRun=true",
        Some(&token),
        Some(serde_json::json!({ "path": path, "apply": true, "mode": "0777" })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["applied"], serde_json::json!(false), "body: {body}");
    drop(env);
    Ok(())
}

#[tokio::test]
async fn dry_run_query_is_refused_by_an_unaware_tool() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.health?dryRun=true",
        Some(&token),
        Some(serde_json::json!({})),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(
        body["code"],
        serde_json::json!("args.invalid"),
        "body: {body}"
    );
    drop(env);
    Ok(())
}

#[tokio::test]
async fn dry_run_query_rejects_non_boolean_values() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    for q in ["1", "yes", "TRUE", ""] {
        let (status, body) = oneshot_json(
            env.router().unwrap(),
            "POST",
            &format!("/api/v1/system.profile?dryRun={q}"),
            Some(&token),
            Some(serde_json::json!({ "plugin": "docker" })),
        )
        .await
        .unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{q}: {body}");
        assert_eq!(
            body["code"],
            serde_json::json!("args.invalid"),
            "{q}: {body}"
        );
    }
    drop(env);
    Ok(())
}

#[tokio::test]
async fn dry_run_query_and_body_must_agree() -> anyhow::Result<()> {
    let env = with_isolated_env()?;
    let token = mint_admin_token(&env)?;
    let (status, body) = oneshot_json(
        env.router().unwrap(),
        "POST",
        "/api/v1/system.profile?dryRun=false",
        Some(&token),
        Some(serde_json::json!({ "plugin": "docker", "dryRun": true })),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(
        body["code"],
        serde_json::json!("args.invalid"),
        "body: {body}"
    );
    drop(env);
    Ok(())
}
