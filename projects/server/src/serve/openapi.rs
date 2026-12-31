use utils::json::OpenApiDoc;

use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::auth_routes;
use ::mcp::client::McpPool;

#[derive(Debug, Clone, Copy, OpenApi)]
#[openapi(
    info(
        title = "orca API",
        version = "0.1.0",
        description = "orca — typed tool dispatch via #[orca::tool]; auth is the only hand-written REST surface"
    ),
    paths(auth_routes::native_signin_start, auth_routes::native_signin_decide),
    components(schemas(
        auth_routes::SignupRequest,
        auth_routes::SigninRequest,
        auth_routes::NativeSigninParams,
        auth_routes::NativeTokenRequest,
        auth_routes::NativeTokenOk,
        mesh::discovery::SignedDiscovery,
        mesh::discovery::DiscoveryStatement,
        mesh::discovery::DiscoveryFacts,
        mesh::discovery::MeshIdentity,
        pki::MemberSignature,
        pki::BootstrapSignature,
        mesh::discovery::DiscoveryAnswer,
        mesh::discovery::DiscoveryProof,
        mesh::discovery::PublicDiscovery,
        mesh::discovery::ReachableEndpoint,
        mesh::discovery::EndpointKind,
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
        (name = "auth", description = "Browser and native-client sign-in / session management"),
        (name = "discovery", description = "Unauthenticated, signed facts about this orca instance and its mesh"),
    )
)]
pub struct ApiDoc;

pub(super) fn openapi_router() -> OpenApiRouter<std::sync::Arc<McpPool>> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(auth_routes::signup_status))
        .routes(routes!(auth_routes::invite_status))
        .routes(routes!(auth_routes::signup))
        .routes(routes!(auth_routes::signin))
        .routes(routes!(auth_routes::signout))
        .routes(routes!(auth_routes::change_password))
        .routes(routes!(auth_routes::me))
        .routes(routes!(auth_routes::native_token))
        .routes(routes!(super::discovery_routes::discovery))
}

#[must_use]
pub fn orca_spec_json() -> OpenApiDoc {
    let mut spec = serde_json::to_value(dispatch::v1::document()).unwrap_or_default();
    spec.sort_all_objects();
    spec
}

pub fn committed_spec() -> serde_json::Result<String> {
    serde_json::to_string_pretty(&orca_spec_json())
}

#[orca::route("/docs.json", auth = Session)]
pub async fn openapi_handler() -> axum::Json<OpenApiDoc> {
    axum::Json(orca_spec_json())
}

fn caller_of(auth: Option<&super::middleware::AuthIdentity>) -> (Option<&str>, bool) {
    (
        auth.map(|a| a.role.as_str()),
        auth.is_some_and(|a| a.can_mutate),
    )
}

struct RenderedEntry {
    requirement: Option<dispatch::tool_roles::ToolRequirement<'static>>,
    json: String,
}

pub(super) struct RenderedCatalog {
    entries: Vec<RenderedEntry>,
    rendered_len: usize,
}

impl RenderedCatalog {
    pub(super) fn render(entries: &[OpenApiDoc]) -> Self {
        let entries: Vec<RenderedEntry> = entries
            .iter()
            .map(|e| RenderedEntry {
                requirement: super::middleware::mcp_tool_requirement(
                    e["name"].as_str().unwrap_or(""),
                ),
                json: e.to_string(),
            })
            .collect();
        let rendered_len = entries.iter().map(|e| e.json.len() + 1).sum();
        Self {
            entries,
            rendered_len,
        }
    }

    pub(super) fn allowed_json_array(
        &self,
        auth: Option<&super::middleware::AuthIdentity>,
    ) -> String {
        let (role, can_mutate) = caller_of(auth);
        let mut out = String::with_capacity(self.rendered_len + 2);
        out.push('[');
        for entry in self
            .entries
            .iter()
            .filter(|e| super::middleware::requirement_allows(e.requirement, role, can_mutate))
        {
            if out.len() > 1 {
                out.push(',');
            }
            out.push_str(&entry.json);
        }
        out.push(']');
        out
    }
}

pub(super) fn json_body(body: String) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        [(
            axum::http::header::CONTENT_TYPE,
            utils::mime::ContentType::Json.as_str(),
        )],
        body,
    )
        .into_response()
}

static UNIT_CATALOG: contract::catalog_generation::GenerationCache<RenderedCatalog> =
    contract::catalog_generation::GenerationCache::new();

#[orca::route("/api/catalog", auth = Session)]
pub async fn unit_catalog_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> axum::response::Response {
    let catalog = UNIT_CATALOG.get_or_build(|| {
        let ops = dispatch::unit_surface::unit_catalog_json();
        RenderedCatalog::render(ops.as_array().map_or(&[], Vec::as_slice))
    });
    json_body(catalog.allowed_json_array(auth.as_deref()))
}

#[orca::route("/api/catalog/version", auth = Session)]
pub async fn catalog_version_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> axum::Json<dispatch::catalog_cache::CatalogVersion> {
    let (role, can_mutate) = caller_of(auth.as_deref());
    axum::Json(dispatch::catalog_cache::CatalogVersion {
        epoch: contract::catalog_generation::epoch(),
        generation: contract::catalog_generation::current(),
        version: utils::build_info::version().to_owned(),
        role: role.map(contract::roles::CallerRole::of),
        can_mutate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dispatch::tool_roles::{PluginToolPolicy, ToolRole};
    use serde_json::json;

    fn caller(role: &str) -> crate::serve::middleware::AuthIdentity {
        crate::serve::middleware::AuthIdentity {
            kind: crate::serve::middleware::AuthKind::Token {
                id: "t".into(),
                name: "t".into(),
                user_id: None,
            },
            role: role.into(),
            can_mutate: false,
        }
    }

    #[test]
    fn role_filter_over_two_thousand_cached_tools_keeps_only_allowed_entries() {
        let names: Vec<String> = (0..2000).map(|i| format!("benchtools.t{i}.get")).collect();
        dispatch::tool_roles::install_plugin_tools(names.iter().enumerate().map(|(i, n)| {
            let role = if i % 2 == 0 {
                ToolRole::Admin
            } else {
                ToolRole::Read
            };
            (n.clone(), PluginToolPolicy::from_manifest(role))
        }));
        let entries: Vec<OpenApiDoc> = names
            .iter()
            .map(|n| {
                json!({
                    "name": n,
                    "description": "benchmark tool",
                    "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } } },
                })
            })
            .collect();
        let catalog = RenderedCatalog::render(&entries);
        let reader = caller("read");
        let admin = caller(ToolRole::Admin.as_str());
        let read_listing: OpenApiDoc =
            serde_json::from_str(&catalog.allowed_json_array(Some(&reader))).unwrap();
        assert_eq!(read_listing.as_array().map(Vec::len), Some(1000));
        let admin_listing: OpenApiDoc =
            serde_json::from_str(&catalog.allowed_json_array(Some(&admin))).unwrap();
        assert_eq!(admin_listing.as_array().map(Vec::len), Some(2000));
    }
}
