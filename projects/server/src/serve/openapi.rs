use utils::json::OpenApiDoc;

use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use ::mcp::client::McpPool;

#[derive(Debug, Clone, Copy, OpenApi)]
#[openapi(
    info(
        title = "orca API",
        version = "0.1.0",
        description = "orca — discovery is the only hand-written REST surface"
    ),
    components(schemas(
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
    )),
    tags(
        (name = "discovery", description = "Unauthenticated, signed facts about this orca instance and its mesh"),
    )
)]
pub struct ApiDoc;

pub(super) fn openapi_router() -> OpenApiRouter<std::sync::Arc<McpPool>> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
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

#[must_use]
pub fn views_document() -> contract::view::ViewsDocument {
    tool_registry::views::views(&dispatch::v1::document())
}

pub fn committed_views() -> serde_json::Result<String> {
    serde_json::to_string_pretty(&views_document())
}

pub fn views_json_schema() -> serde_json::Result<String> {
    serde_json::to_string_pretty(&contract::view::json_schema())
}

#[orca::route("/v1/views", auth = Session)]
pub async fn views_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> axum::Json<contract::view::ViewsDocument> {
    let (role, _) = caller_of(auth.as_deref());
    axum::Json(views_document().for_role(role.unwrap_or_default()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_cover_every_documented_resource_and_filter_by_role() {
        let document = views_document();
        assert_eq!(document.version, contract::view::VIEWS_SCHEMA_VERSION);
        assert!(!document.views.is_empty());
        let nav: usize = document.nav.iter().map(|g| g.resources.len()).sum();
        let listed = document.views.values().filter(|view| view.nav).count();
        assert_eq!(nav, listed);
        let anonymous = document.clone().for_role("");
        let admin = document.for_role("super-admin");
        assert!(anonymous.views.len() <= admin.views.len());
        assert!(anonymous.views.values().all(|v| {
            v.verbs
                .values()
                .all(|a| contract::roles::satisfies("", &a.role))
        }));
    }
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
    fn every_component_is_named_for_its_type_whatever_the_link_order() {
        let spec = orca_spec_json();
        let names: Vec<String> = spec["components"]["schemas"]
            .as_object()
            .expect("the spec has components")
            .keys()
            .cloned()
            .collect();
        let numbered: Vec<&String> = names
            .iter()
            .filter(|name| {
                let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
                base.len() < name.len()
                    && (names.iter().any(|n| n == base)
                        || names.iter().any(|n| *n == format!("{base}2")))
            })
            .collect();
        assert!(
            numbered.is_empty(),
            "components numbered by collision depend on link order: {numbered:?}"
        );
        let grants = &spec["paths"]["/v1/meshes/{id}/grants"]["get"]["responses"]["200"];
        assert!(
            grants.to_string().contains("Page_for_GrantView"),
            "{grants}"
        );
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
