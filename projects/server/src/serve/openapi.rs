use std::collections::HashSet;
use std::sync::OnceLock;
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
        description = "orca — typed tool dispatch via #[orca_tool]; auth is the only hand-written REST surface"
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
        .routes(routes!(auth_routes::native_token))
        .routes(routes!(super::discovery_routes::discovery))
}

pub(super) fn install_spec(mut spec: utoipa::openapi::OpenApi) {
    utils::build_info::version().clone_into(&mut spec.info.version);
    drop(SPEC.set(spec));
}

fn build_spec() -> utoipa::openapi::OpenApi {
    let (_, mut spec) = openapi_router().split_for_parts();
    utils::build_info::version().clone_into(&mut spec.info.version);
    spec
}

#[must_use]
pub fn orca_spec_json() -> OpenApiDoc {
    orca_spec_json_with(&dispatch::dynamic_tool_defs())
}

fn orca_spec_json_with(plugin_tool_defs: &[OpenApiDoc]) -> OpenApiDoc {
    let spec = SPEC.get().cloned().unwrap_or_else(build_spec);
    let mut value = serde_json::to_value(&spec).unwrap_or_default();
    dispatch::openapi::inject_tool_paths(&mut value);
    dispatch::openapi::inject_unit_paths(&mut value);
    dispatch::openapi::inject_plugin_tool_paths(&mut value, plugin_tool_defs);
    dispatch::openapi::inject_event_streams(&mut value, event_streams());
    dispatch::openapi::replace_boolean_schemas(&mut value);
    if let Some(doc) = value.as_object_mut() {
        doc.insert(
            "x-orca".to_owned(),
            serde_json::json!({
                "repo": "orca",
                "project": "orca",
                "source": "live"
            }),
        );
    }
    value
}

const FLEET_UPDATE_STREAM: &str = "/api/subscribe/fleet-update";
const SYSTEMS_STREAM: &str = "/api/subscribe/systems";

fn stream_role(path: &str) -> dispatch::tool_roles::ToolRole {
    super::middleware::extra_path_role(path)
        .and_then(dispatch::tool_roles::ToolRole::parse)
        .unwrap_or(dispatch::tool_roles::ToolRole::Any)
}

fn event_streams() -> Vec<dispatch::openapi::PushStream> {
    vec![
        dispatch::openapi::PushStream {
            path: FLEET_UPDATE_STREAM,
            operation_id: "subscribeFleetUpdate",
            summary: "Fleet-update progress, one frame per note, system row or error",
            role: stream_role(FLEET_UPDATE_STREAM),
            frame_name: "FleetUpdateFrame",
            frame: schemars::schema_for!(mesh::subscribe::FleetUpdateFrame),
        },
        dispatch::openapi::PushStream {
            path: SYSTEMS_STREAM,
            operation_id: "subscribeSystems",
            summary: "The systems roster the caller may see, sent when it changes",
            role: stream_role(SYSTEMS_STREAM),
            frame_name: "SystemsFrame",
            frame: schemars::schema_for!(mesh::subscribe::SystemsFrame),
        },
    ]
}

pub async fn openapi_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> impl axum::response::IntoResponse {
    let plugin_tool_defs = dispatch::dynamic_tool_defs();
    let mut spec = orca_spec_json_with(&plugin_tool_defs);
    let plugin_tools: HashSet<&str> = plugin_tool_defs
        .iter()
        .filter_map(|d| d.get("name").and_then(OpenApiDoc::as_str))
        .collect();
    let (role, can_mutate) = caller_of(auth.as_deref());
    retain_paths_for_caller(&mut spec, role, can_mutate, &plugin_tools);
    axum::Json(spec)
}

fn retain_paths_for_caller(
    spec: &mut OpenApiDoc,
    role: Option<&str>,
    can_mutate: bool,
    plugin_tools: &HashSet<&str>,
) {
    let tags_before = operation_tags(spec);
    let schemas_before = reachable_schemas(spec);
    if let Some(paths) = spec.get_mut("paths").and_then(|p| p.as_object_mut()) {
        paths.retain(|path, _| {
            path.strip_prefix("/api/v1/").is_none_or(|tool| {
                let required =
                    dispatch::tool_roles::required_role_with(tool, |t| plugin_tools.contains(t));
                super::middleware::tool_role_allows(tool, required, role, can_mutate)
            })
        });
    }
    let tags_after = operation_tags(spec);
    let dropped = |name: &str| tags_before.contains(name) && !tags_after.contains(name);
    if let Some(tags) = spec.get_mut("tags").and_then(|t| t.as_array_mut()) {
        tags.retain(|t| !t["name"].as_str().is_some_and(dropped));
    }
    if let Some(groups) = spec.get_mut("x-tagGroups").and_then(|g| g.as_array_mut()) {
        groups.retain_mut(|group| {
            let Some(tags) = group.get_mut("tags").and_then(|t| t.as_array_mut()) else {
                return true;
            };
            let had_tags = !tags.is_empty();
            tags.retain(|t| !t.as_str().is_some_and(dropped));
            !had_tags || !tags.is_empty()
        });
    }
    let schemas_after = reachable_schemas(spec);
    if let Some(schemas) = spec
        .pointer_mut("/components/schemas")
        .and_then(|s| s.as_object_mut())
    {
        schemas.retain(|name, _| !schemas_before.contains(name) || schemas_after.contains(name));
    }
}

fn operation_tags(spec: &OpenApiDoc) -> HashSet<String> {
    spec.get("paths")
        .and_then(|p| p.as_object())
        .into_iter()
        .flat_map(|paths| paths.values())
        .filter_map(|item| item.as_object())
        .flat_map(|item| item.values())
        .filter_map(|op| op.get("tags").and_then(|t| t.as_array()))
        .flatten()
        .filter_map(|t| t.as_str().map(String::from))
        .collect()
}

fn reachable_schemas(spec: &OpenApiDoc) -> HashSet<String> {
    const PREFIX: &str = "#/components/schemas/";
    fn collect_refs(v: &OpenApiDoc, out: &mut Vec<String>) {
        match v {
            OpenApiDoc::Object(map) => {
                if let Some(name) = map
                    .get("$ref")
                    .and_then(|r| r.as_str())
                    .and_then(|r| r.strip_prefix(PREFIX))
                {
                    out.push(name.to_owned());
                }
                map.values().for_each(|c| collect_refs(c, out));
            }
            OpenApiDoc::Array(arr) => arr.iter().for_each(|c| collect_refs(c, out)),
            OpenApiDoc::Null
            | OpenApiDoc::Bool(_)
            | OpenApiDoc::Number(_)
            | OpenApiDoc::String(_) => {}
        }
    }
    let mut pending = Vec::new();
    if let Some(paths) = spec.get("paths") {
        collect_refs(paths, &mut pending);
    }
    let schemas = spec.pointer("/components/schemas");
    let mut seen = HashSet::new();
    while let Some(name) = pending.pop() {
        if let Some(body) = schemas.and_then(|s| s.get(&name))
            && !seen.contains(&name)
        {
            collect_refs(body, &mut pending);
        }
        seen.insert(name);
    }
    seen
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
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

static UNIT_CATALOG: contract::catalog_generation::GenerationCache<RenderedCatalog> =
    contract::catalog_generation::GenerationCache::new();

pub async fn unit_catalog_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> axum::response::Response {
    let catalog = UNIT_CATALOG.get_or_build(|| {
        let ops = dispatch::unit_surface::unit_catalog_json();
        RenderedCatalog::render(ops.as_array().map_or(&[], Vec::as_slice))
    });
    json_body(catalog.allowed_json_array(auth.as_deref()))
}

pub async fn catalog_version_handler(
    auth: Option<axum::Extension<super::middleware::AuthIdentity>>,
) -> axum::Json<dispatch::catalog_cache::CatalogVersion> {
    let (role, can_mutate) = caller_of(auth.as_deref());
    axum::Json(dispatch::catalog_cache::CatalogVersion {
        epoch: contract::catalog_generation::epoch(),
        generation: contract::catalog_generation::current(),
        version: utils::build_info::version().to_owned(),
        role: role.map(str::to_owned),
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
    fn role_filter_over_two_thousand_cached_tools_runs_under_a_millisecond() {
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
        let admin = caller("admin");
        let read_listing: OpenApiDoc =
            serde_json::from_str(&catalog.allowed_json_array(Some(&reader))).unwrap();
        assert_eq!(read_listing.as_array().map(Vec::len), Some(1000));
        let admin_listing: OpenApiDoc =
            serde_json::from_str(&catalog.allowed_json_array(Some(&admin))).unwrap();
        assert_eq!(admin_listing.as_array().map(Vec::len), Some(2000));

        let fastest = (0..20)
            .map(|_| {
                let started = std::time::Instant::now();
                std::hint::black_box(catalog.allowed_json_array(Some(&reader)));
                started.elapsed()
            })
            .min()
            .unwrap();
        assert!(
            fastest < std::time::Duration::from_millis(1),
            "role filter over 2000 tools took {fastest:?}"
        );
    }

    fn spec_with_plugin_tools() -> OpenApiDoc {
        let mut spec = json!({
            "paths": { "/api/auth/me": { "get": { "tags": ["auth"] } } },
            "tags": [{ "name": "auth" }],
            "components": { "schemas": { "Unused": { "type": "null" } } }
        });
        let def = |name: &str| {
            json!({
                "name": name,
                "output_schema": { "$ref": "#/$defs/Out", "$defs": {
                    "Out": { "properties": { "kind": { "$ref": "#/$defs/Kind" } } },
                    "Kind": { "type": "string" }
                } }
            })
        };
        let conflicts = dispatch::openapi::inject_plugin_tool_paths(
            &mut spec,
            &[
                def("filtgizmo.read.get"),
                def("filtsecret.vault.get"),
                def("filtloose.thing.get"),
            ],
        );
        assert!(conflicts.is_empty(), "{conflicts:?}");
        dispatch::tool_roles::install_plugin_tools([
            (
                "filtgizmo.read.get".to_owned(),
                PluginToolPolicy::from_manifest(ToolRole::Read),
            ),
            (
                "filtsecret.vault.get".to_owned(),
                PluginToolPolicy::from_manifest(ToolRole::Admin),
            ),
        ]);
        spec
    }

    fn plugin_tools() -> HashSet<&'static str> {
        HashSet::from([
            "filtgizmo.read.get",
            "filtsecret.vault.get",
            "filtloose.thing.get",
        ])
    }

    #[test]
    fn a_non_admin_caller_sees_only_the_plugin_tools_its_role_allows() {
        let mut spec = spec_with_plugin_tools();
        retain_paths_for_caller(&mut spec, Some("read"), false, &plugin_tools());

        let paths = spec["paths"].as_object().expect("paths");
        assert!(paths.contains_key("/api/v1/filtgizmo.read.get"));
        assert!(!paths.contains_key("/api/v1/filtsecret.vault.get"));
        assert!(
            !paths.contains_key("/api/v1/filtloose.thing.get"),
            "a plugin tool without a policy fails closed to admin"
        );
        assert!(paths.contains_key("/api/auth/me"));

        let tags: Vec<&str> = spec["tags"]
            .as_array()
            .expect("tags")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(tags, ["auth", "filtgizmo.read"]);
        let groups: Vec<&str> = spec["x-tagGroups"]
            .as_array()
            .expect("groups")
            .iter()
            .filter_map(|g| g["name"].as_str())
            .collect();
        assert_eq!(groups, ["Filtgizmo"]);

        let schemas = spec["components"]["schemas"].as_object().expect("schemas");
        assert!(schemas.contains_key("filtgizmo.Out"));
        assert!(schemas.contains_key("filtgizmo.Kind"));
        assert!(!schemas.contains_key("filtsecret.Out"));
        assert!(!schemas.contains_key("filtsecret.Kind"));
        assert!(!schemas.contains_key("filtloose.Out"));
        assert!(
            schemas.contains_key("Unused"),
            "a schema nothing referenced before filtering stays"
        );
    }

    #[test]
    fn an_admin_caller_sees_every_plugin_tool() {
        let mut spec = spec_with_plugin_tools();
        let before = spec.clone();
        retain_paths_for_caller(&mut spec, Some("admin"), false, &plugin_tools());
        assert_eq!(spec, before);
    }
}
