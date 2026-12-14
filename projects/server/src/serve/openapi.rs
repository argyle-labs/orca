#![allow(clippy::disallowed_types)] // OpenAPI spec construction — dynamic JSON required
use std::sync::OnceLock;

use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::auth_routes;
use ::mcp::client::McpPool;

/// Static OpenAPI doc skeleton — info + tags. Paths are injected at
/// `orca_spec_json()` time from every `#[orca_tool]` registration.
/// Auth routes are still hand-written (sessions/cookies) so they
/// remain on the static router via `routes!()`.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "orca API",
        version = "0.1.0",
        description = "orca — typed tool dispatch via #[orca_tool]; auth is the only hand-written REST surface"
    ),
    components(schemas(
        auth_routes::SignupRequest,
        auth_routes::SigninRequest,
        auth_routes::ChangePasswordRequest,
        auth_routes::ChangePasswordOk,
        auth_routes::SessionOk,
        auth_routes::InviteProvisioning,
        auth_routes::InviteStatusRequest,
        auth_routes::SignupStatus,
        auth_routes::MeOk,
        auth_routes::AuthErrorResponse,
    )),
    tags(
        (name = "auth", description = "Browser sign-up / sign-in / session management"),
    )
)]
pub struct ApiDoc;

static SPEC: OnceLock<utoipa::openapi::OpenApi> = OnceLock::new();

pub(super) fn openapi_router() -> OpenApiRouter<std::sync::Arc<McpPool>> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(auth_routes::signup_status))
        .routes(routes!(auth_routes::invite_status))
        .routes(routes!(auth_routes::signup))
        .routes(routes!(auth_routes::signin))
        .routes(routes!(auth_routes::signout))
        .routes(routes!(auth_routes::change_password))
        .routes(routes!(auth_routes::me))
}

pub(super) fn install_spec(mut spec: utoipa::openapi::OpenApi) {
    spec.info.version = utils::build_info::version().to_string();
    _ = SPEC.set(spec);
}

fn build_spec() -> utoipa::openapi::OpenApi {
    let (_, mut spec) = openapi_router().split_for_parts();
    spec.info.version = utils::build_info::version().to_string();
    spec
}

pub fn orca_spec_json() -> serde_json::Value {
    let spec = SPEC.get().cloned().unwrap_or_else(build_spec);
    let mut value = serde_json::to_value(&spec).unwrap_or_default();
    dispatch::openapi::inject_tool_paths(&mut value);
    // Live, plugin-driven unit surface — reflects currently-loaded providers.
    dispatch::openapi::inject_unit_paths(&mut value);
    dispatch::openapi::inject_plugin_tool_paths(&mut value, &dispatch::dynamic_tool_defs());
    dispatch::openapi::replace_boolean_schemas(&mut value);
    value["x-orca"] = serde_json::json!({
        "repo": "orca",
        "project": "orca",
        "source": "live"
    });
    value
}

pub async fn openapi_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> impl axum::response::IntoResponse {
    let mut spec = orca_spec_json();
    let (role, can_mutate) = caller_of(auth.as_deref());
    if let Some(paths) = spec.get_mut("paths").and_then(|p| p.as_object_mut()) {
        paths.retain(|path, _| {
            path.strip_prefix("/api/v1/")
                .is_none_or(|tool| super::middleware::mcp_tool_role_allows(tool, role, can_mutate))
        });
    }
    axum::Json(spec)
}

fn caller_of(auth: Option<&super::middleware::AuthIdentity>) -> (Option<&str>, bool) {
    (
        auth.map(|a| a.role.as_str()),
        auth.is_some_and(|a| a.can_mutate),
    )
}

/// Keep only catalog entries whose `name` the caller may invoke.
pub(super) fn retain_allowed(
    entries: &mut Vec<serde_json::Value>,
    auth: Option<&super::middleware::AuthIdentity>,
) {
    let (role, can_mutate) = caller_of(auth);
    entries.retain(|e| {
        super::middleware::mcp_tool_role_allows(e["name"].as_str().unwrap_or(""), role, can_mutate)
    });
}

/// Live managed-unit catalog — every `unit.<kind>.<verb|action>` op the loaded
/// providers currently expose, with typed input/output schemas. The `orca unit`
/// CLI fetches this to build its command tree + `--help` against what's actually
/// running, giving runtime service discovery with type hints.
pub async fn unit_catalog_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> impl axum::response::IntoResponse {
    let mut catalog = dispatch::unit_surface::unit_catalog_json();
    if let Some(entries) = catalog.as_array_mut() {
        retain_allowed(entries, auth.as_deref());
    }
    axum::Json(catalog)
}

// CLI / MCP sister spec handlers were deleted 2026-06-07: the unified
// spec now emits per-operation `x-codeSamples` (REST/CLI/MCP tabs) and
// `x-tagGroups` (hierarchical nav) directly from `dispatch::openapi`, so
// one Scalar page renders all three surfaces. See
// `projects/dispatch/src/openapi.rs::inject_tool_paths`.
