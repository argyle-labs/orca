pub mod surfaces;

use anyhow::{Context, Result, anyhow};

use db::openapi_specs_registry::{
    self as registry, RegisterSpecResult, SpecMetaRow, SyncMcpSpecsResult,
};
use graphql::introspection::{
    GraphQlEnum as GqlEnum, GraphQlInfo as GqlInfo, GraphQlOperation as GqlOp,
    GraphQlType as GqlType,
};
use graphql::shopify_proxy::GraphqlProxyResult;

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct ListSpecsArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[orca::object(aliases = snake, no_clone)]
pub struct ListSpecsOutput {
    pub specs: Vec<SpecMetaRow>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none, description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct RegisterSpecArgs {
    pub name: String,
    pub url: String,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct UnregisterSpecArgs {
    pub name: String,
}

#[orca::object(copy, verbatim)]
pub struct UnregisterSpecOutput {
    pub removed: bool,
}

#[orca::object(verbatim, no_clone)]
pub struct GraphQlInfoData {
    pub repo: String,
    pub queries: Vec<GqlOp>,
    pub mutations: Vec<GqlOp>,
    pub subscriptions: Vec<GqlOp>,
    pub types: Vec<GqlType>,
    pub inputs: Vec<GqlType>,
    pub enums: Vec<GqlEnum>,
}

fn map_info(info: GqlInfo) -> GraphQlInfoData {
    GraphQlInfoData {
        repo: info.repo,
        queries: info.queries,
        mutations: info.mutations,
        subscriptions: info.subscriptions,
        types: info.types,
        inputs: info.inputs,
        enums: info.enums,
    }
}

#[expect(
    clippy::disallowed_types,
    reason = "MCP tool responses are arbitrary upstream JSON"
)]
mod mcp_sync {
    use super::{Context, Result, SyncMcpSpecsResult, anyhow};
    use serde_json::{Value, json};

    pub(crate) async fn sync_mcp_specs(
        server: &str,
        config: &contract::config::Config,
    ) -> Result<SyncMcpSpecsResult> {
        let pool = ::mcp::client::McpPool::new_with_db(config.db_path.clone(), &config.env);
        let prefix = server.split('-').next().unwrap_or(server).to_owned();
        let list_tool = format!("{prefix}_spec_list");
        let client = pool
            .get_or_connect(server)
            .await
            .with_context(|| format!("connect MCP server '{server}'"))?;

        let list_result = client
            .call_tool(&list_tool, json!({}), "sync-mcp")
            .await
            .with_context(|| format!("{list_tool} failed"))?;

        let text = first_text_content(&list_result).unwrap_or_default();
        let repos = parse_repo_list(&text);

        if repos.is_empty() {
            return Err(anyhow!("MCP spec list returned no repos"));
        }

        let schema_tool = format!("{prefix}_spec_schema");
        let conn = db::open_default()?;
        let mut synced = 0u32;
        let mut errors: Vec<String> = Vec::new();

        for repo in &repos {
            if repo.is_empty() {
                continue;
            }
            match client
                .call_tool(&schema_tool, json!({ "repo": repo }), "sync-mcp")
                .await
            {
                Err(e) => errors.push(format!("{repo}: {e}")),
                Ok(r) => {
                    let spec_text = first_text_content(&r);
                    let Some(spec_text) = spec_text else {
                        errors.push(format!("{repo}: empty schema response"));
                        continue;
                    };
                    if serde_json::from_str::<Value>(&spec_text).is_err() {
                        errors.push(format!("{repo}: non-JSON schema"));
                        continue;
                    }
                    let row = db::openapi_specs::OpenApiSpecRow {
                        name: repo.clone(),
                        url: None,
                        source_mcp: Some(prefix.clone()),
                        spec_json: Some(spec_text),
                        cached_at: Some(utils::time::now_rfc3339()),
                        enabled: true,
                    };
                    match db::openapi_specs::upsert(&conn, &row) {
                        Ok(()) => synced += 1,
                        Err(e) => errors.push(format!("{repo}: db error: {e}")),
                    }
                }
            }
        }

        Ok(SyncMcpSpecsResult {
            server: server.to_owned(),
            synced,
            errors,
        })
    }

    fn first_text_content(result: &Value) -> Option<String> {
        result
            .get("content")?
            .as_array()?
            .iter()
            .find_map(|c| c.get("text").and_then(Value::as_str).map(str::to_owned))
    }

    fn parse_repo_list(text: &str) -> Vec<String> {
        serde_json::from_str::<Vec<Value>>(text).map_or_else(
            |_| {
                text.lines()
                    .map(|l| {
                        l.trim()
                            .trim_start_matches("• ")
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .to_owned()
                    })
                    .filter(|s| !s.is_empty() && !s.contains(':'))
                    .collect()
            },
            |arr| {
                arr.into_iter()
                    .filter_map(|v| {
                        v.get("repo")
                            .and_then(Value::as_str)
                            .or_else(|| v.get("name").and_then(Value::as_str))
                            .or_else(|| v.as_str())
                            .map(str::to_owned)
                    })
                    .collect()
            },
        )
    }
}

#[derive(Debug, Clone)]
pub struct SpecsDir(pub std::path::PathBuf);

impl SpecsDir {
    #[must_use]
    pub fn for_ctx(ctx: &contract::ToolCtx) -> Self {
        ctx.service::<Self>()
            .unwrap_or_else(|_| Self(registry::specs_dir()))
    }
}

fn validate_repo(repo: &str) -> bool {
    !repo.is_empty()
        && repo
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
}

pub fn graphql_detail(specs_dir: &SpecsDir, repo: &str) -> Result<GraphQlInfoData> {
    if !validate_repo(repo) {
        return Err(anyhow!("invalid repo name"));
    }
    let path = specs_dir.0.join(format!("{repo}.graphql"));
    let sdl = std::fs::read_to_string(&path)
        .with_context(|| format!("no GraphQL schema for '{repo}'"))?;
    let info = graphql::introspection::parse_graphql_sdl(repo, &sdl)?;
    Ok(map_info(info))
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    description = "Which spec surface `spec.update` mutates. `openapi` (default) drives the registry-backed `action`s; `graphql` runs the Shopify GraphQL proxy."
)]
pub enum SpecFormat {
    #[default]
    Openapi,
    Graphql,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The `spec.update` action (for `format=openapi`)."
)]
pub enum SpecUpdateAction {
    #[orca(description = "Re-fetch a previously-registered spec from its stored URL.")]
    Refresh,
    #[orca(description = "Connect to an MCP server and upsert every advertised repo.")]
    SyncMcp,
}

#[expect(
    clippy::disallowed_types,
    reason = "GraphQL proxy variables are arbitrary upstream JSON"
)]
mod spec_update_args_mod {
    use super::{SpecFormat, SpecUpdateAction};
    use serde_json::Value;

    #[orca::object(args, no_clone)]
    #[orca(default)]
    pub struct SpecUpdateArgs {
        #[arg(long, value_enum, default_value = "openapi")]
        #[orca(default)]
        #[orca(description = "Which spec surface to mutate. Defaults to `openapi`.")]
        pub format: SpecFormat,
        #[arg(long, value_enum)]
        #[orca(default)]
        #[orca(
            description = "`format=openapi`: which registry action to run (`refresh`|`sync_mcp`)."
        )]
        pub action: Option<SpecUpdateAction>,
        #[arg(long)]
        #[orca(description = "`action=refresh`: the registered spec name to re-fetch.")]
        pub name: Option<String>,
        #[arg(long)]
        #[orca(description = "`action=sync_mcp`: the MCP server to sync specs from.")]
        pub server: Option<String>,
        #[arg(long)]
        #[orca(default)]
        #[orca(
            description = "`format=graphql`: the repo whose `<repo>.graphql` schema to proxy against."
        )]
        pub repo: Option<String>,
        #[arg(long)]
        #[orca(description = "`format=graphql`: the Shopify shop domain.")]
        pub shop: Option<String>,
        #[arg(long)]
        #[orca(description = "`format=graphql`: the Shopify Admin API token.")]
        pub token: Option<String>,
        #[arg(long)]
        #[orca(description = "`format=graphql`: the GraphQL query to send.")]
        pub query: Option<String>,
        #[arg(skip)]
        #[orca(optional)]
        #[orca(description = "`format=graphql`: GraphQL variables (JSON object). MCP/REST only.")]
        pub variables: Option<Value>,
        #[arg(long)]
        #[orca(description = "`format=graphql`: the GraphQL operation name.")]
        pub operation_name: Option<String>,
    }
}

pub use spec_update_args_mod::SpecUpdateArgs;

#[orca::object(
    verbatim,
    no_clone,
    no_debug,
    description = "`spec.update` payload — one variant per format/action."
)]
#[orca(untagged)]
pub enum SpecUpdateOutput {
    Registry(RegisterSpecResult),
    SyncMcp(SyncMcpSpecsResult),
    Graphql(GraphqlProxyResult),
}

impl std::fmt::Debug for SpecUpdateOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Registry(r) => f.debug_tuple("Registry").field(r).finish(),
            Self::SyncMcp(r) => f.debug_tuple("SyncMcp").field(r).finish(),
            Self::Graphql(_) => f.debug_tuple("Graphql").finish_non_exhaustive(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphql::introspection::{GraphQlField, GraphQlOperation};

    #[test]
    fn validate_repo_accepts_typical_names() {
        assert!(validate_repo("shopify"));
        assert!(validate_repo("my-repo"));
        assert!(validate_repo("my_repo"));
        assert!(validate_repo("repo.v2"));
        assert!(validate_repo("Repo123"));
    }

    #[test]
    fn validate_repo_rejects_empty() {
        assert!(!validate_repo(""));
    }

    #[test]
    fn validate_repo_rejects_path_traversal_and_separators() {
        assert!(!validate_repo("../etc/passwd"));
        assert!(!validate_repo("a/b"));
        assert!(!validate_repo("a b"));
        assert!(!validate_repo("a:b"));
        assert!(!validate_repo("a$b"));
    }

    fn sample_op(name: &str) -> GqlOp {
        GraphQlOperation {
            name: name.to_owned(),
            description: None,
            args: vec![GraphQlField {
                name: "id".to_owned(),
                type_name: "ID".to_owned(),
                description: None,
                required: true,
            }],
            returns: "String".to_owned(),
            deprecated: false,
        }
    }

    fn sample_type(name: &str) -> GqlType {
        GqlType {
            name: name.to_owned(),
            description: None,
            fields: vec![],
        }
    }

    fn sample_enum(name: &str) -> GqlEnum {
        GqlEnum {
            name: name.to_owned(),
            description: None,
            values: vec!["A".to_owned(), "B".to_owned()],
        }
    }

    #[test]
    fn map_info_preserves_all_fields() {
        let info = GqlInfo {
            repo: "shopify".to_owned(),
            queries: vec![sample_op("q1")],
            mutations: vec![sample_op("m1"), sample_op("m2")],
            subscriptions: vec![sample_op("s1")],
            types: vec![sample_type("T1")],
            inputs: vec![sample_type("I1")],
            enums: vec![sample_enum("E1")],
        };
        let out = map_info(info);
        assert_eq!(out.repo, "shopify");
        assert_eq!(out.queries.len(), 1);
        assert_eq!(out.mutations.len(), 2);
        assert_eq!(out.subscriptions.len(), 1);
        assert_eq!(out.types.len(), 1);
        assert_eq!(out.inputs.len(), 1);
        assert_eq!(out.enums.len(), 1);
        assert_eq!(out.queries[0].name, "q1");
        assert_eq!(out.enums[0].values, vec!["A".to_owned(), "B".to_owned()]);
    }

    #[test]
    fn map_info_handles_empty() {
        let info = GqlInfo {
            repo: "empty".to_owned(),
            queries: vec![],
            mutations: vec![],
            subscriptions: vec![],
            types: vec![],
            inputs: vec![],
            enums: vec![],
        };
        let out = map_info(info);
        assert_eq!(out.repo, "empty");
        assert!(out.queries.is_empty());
        assert!(out.mutations.is_empty());
    }

    #[test]
    fn list_specs_args_default_is_empty() {
        let args = ListSpecsArgs::default();
        assert!(args.limit.is_none());
        assert!(args.cursor.is_none());
    }

    #[test]
    fn list_specs_args_deserializes_camel_case() {
        let args: ListSpecsArgs =
            serde_json::from_str(r#"{"limit":25,"cursor":"abc"}"#).expect("parse");
        assert_eq!(args.limit, Some(25));
        assert_eq!(args.cursor.as_deref(), Some("abc"));
    }

    #[test]
    fn list_specs_args_deserializes_empty_object() {
        let args: ListSpecsArgs = serde_json::from_str("{}").expect("parse");
        assert!(args.limit.is_none());
        assert!(args.cursor.is_none());
    }

    #[test]
    fn list_specs_output_omits_absent_cursor_and_total() {
        let out = ListSpecsOutput {
            specs: vec![],
            next_cursor: None,
            total: None,
        };
        let s = serde_json::to_string(&out).expect("serialize");
        assert_eq!(s, r#"{"specs":[]}"#);
    }

    #[test]
    fn list_specs_output_includes_present_cursor_and_total() {
        let out = ListSpecsOutput {
            specs: vec![],
            next_cursor: Some("next".to_owned()),
            total: Some(7),
        };
        let s = serde_json::to_string(&out).expect("serialize");
        assert!(s.contains(r#""nextCursor":"next""#));
        assert!(s.contains(r#""total":7"#));
    }

    #[test]
    fn register_spec_args_roundtrip() {
        let args: RegisterSpecArgs =
            serde_json::from_str(r#"{"name":"foo","url":"https://x/y.json"}"#).expect("parse");
        assert_eq!(args.name, "foo");
        assert_eq!(args.url, "https://x/y.json");
        let s = serde_json::to_string(&args).expect("serialize");
        assert!(s.contains(r#""name":"foo""#));
        assert!(s.contains(r#""url":"https://x/y.json""#));
    }

    #[test]
    fn unregister_spec_args_parse() {
        let args: UnregisterSpecArgs = serde_json::from_str(r#"{"name":"bar"}"#).expect("parse");
        assert_eq!(args.name, "bar");
    }

    #[test]
    fn unregister_spec_output_serializes_bool() {
        let s = serde_json::to_string(&UnregisterSpecOutput { removed: true }).expect("serialize");
        assert_eq!(s, r#"{"removed":true}"#);
        let s = serde_json::to_string(&UnregisterSpecOutput { removed: false }).expect("serialize");
        assert_eq!(s, r#"{"removed":false}"#);
    }

    #[test]
    fn spec_format_defaults_to_openapi() {
        assert_eq!(SpecFormat::default(), SpecFormat::Openapi);
    }

    #[test]
    fn spec_format_serializes_camel_case() {
        assert_eq!(
            serde_json::to_string(&SpecFormat::Openapi).expect("serialize"),
            r#""openapi""#
        );
        assert_eq!(
            serde_json::to_string(&SpecFormat::Graphql).expect("serialize"),
            r#""graphql""#
        );
    }

    #[test]
    fn spec_format_deserializes_camel_case() {
        let f: SpecFormat = serde_json::from_str(r#""graphql""#).expect("parse");
        assert_eq!(f, SpecFormat::Graphql);
    }

    #[test]
    fn spec_update_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&SpecUpdateAction::Refresh).expect("serialize"),
            r#""refresh""#
        );
        assert_eq!(
            serde_json::to_string(&SpecUpdateAction::SyncMcp).expect("serialize"),
            r#""sync_mcp""#
        );
    }

    #[test]
    fn spec_update_action_deserializes_snake_case() {
        let a: SpecUpdateAction = serde_json::from_str(r#""sync_mcp""#).expect("parse");
        assert_eq!(a, SpecUpdateAction::SyncMcp);
    }

    #[test]
    fn spec_update_args_default_is_openapi_with_no_action() {
        let args = SpecUpdateArgs::default();
        assert_eq!(args.format, SpecFormat::Openapi);
        assert!(args.action.is_none());
        assert!(args.name.is_none());
        assert!(args.server.is_none());
        assert!(args.repo.is_none());
    }

    #[test]
    fn spec_update_args_empty_object_uses_defaults() {
        let args: SpecUpdateArgs = serde_json::from_str("{}").expect("parse");
        assert_eq!(args.format, SpecFormat::Openapi);
        assert!(args.action.is_none());
    }

    #[test]
    fn spec_update_args_parses_refresh() {
        let args: SpecUpdateArgs =
            serde_json::from_str(r#"{"action":"refresh","name":"pets"}"#).expect("parse");
        assert_eq!(args.format, SpecFormat::Openapi);
        assert_eq!(args.action, Some(SpecUpdateAction::Refresh));
        assert_eq!(args.name.as_deref(), Some("pets"));
    }

    #[test]
    fn spec_update_args_parses_graphql_fields() {
        let args: SpecUpdateArgs = serde_json::from_str(
            r#"{"format":"graphql","repo":"shopify","shop":"s.myshopify.com","token":"t","query":"{shop{name}}","operationName":"Op"}"#,
        )
        .expect("parse");
        assert_eq!(args.format, SpecFormat::Graphql);
        assert_eq!(args.repo.as_deref(), Some("shopify"));
        assert_eq!(args.shop.as_deref(), Some("s.myshopify.com"));
        assert_eq!(args.token.as_deref(), Some("t"));
        assert_eq!(args.query.as_deref(), Some("{shop{name}}"));
        assert_eq!(args.operation_name.as_deref(), Some("Op"));
    }

    #[test]
    fn spec_update_output_registry_variant_is_untagged() {
        let out = SpecUpdateOutput::Registry(RegisterSpecResult {
            name: "pets".to_owned(),
            url: Some("https://x".to_owned()),
            source_mcp: None,
            path_count: Some(3),
            cached_at: None,
            enabled: true,
        });
        let s = serde_json::to_string(&out).expect("serialize");
        assert!(!s.contains("Registry"));
        assert!(s.contains(r#""name":"pets""#));
        assert!(s.contains(r#""enabled":true"#));
    }

    #[test]
    fn spec_update_output_sync_mcp_variant_is_untagged() {
        let out = SpecUpdateOutput::SyncMcp(SyncMcpSpecsResult {
            server: "srv".to_owned(),
            synced: 4,
            errors: vec!["boom".to_owned()],
        });
        let s = serde_json::to_string(&out).expect("serialize");
        assert!(!s.contains("SyncMcp"));
        assert!(s.contains(r#""server":"srv""#));
        assert!(s.contains(r#""synced":4"#));
        assert!(s.contains(r#""boom""#));
    }

    #[test]
    fn graphql_detail_rejects_invalid_repo() {
        let err = graphql_detail(&SpecsDir(std::env::temp_dir()), "../etc/passwd")
            .expect_err("invalid repo must error")
            .to_string();
        assert!(err.contains("invalid repo name"), "{err}");
    }

    fn temp_path(kind: &str, tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "orca-spec-{kind}-{tag}-{}-{}",
            std::process::id(),
            utils::id::new()
        ))
    }

    fn temp_specs_dir(tag: &str) -> std::path::PathBuf {
        let dir = temp_path("test", tag);
        std::fs::create_dir_all(&dir).expect("mkdir temp specs dir");
        dir
    }

    #[test]
    fn graphql_detail_missing_file_errors_with_repo_name() {
        let dir = temp_specs_dir("missing");
        let err = graphql_detail(&SpecsDir(dir), "nope")
            .expect_err("missing schema must error")
            .to_string();
        assert!(err.contains("no GraphQL schema for 'nope'"), "{err}");
    }

    #[test]
    fn graphql_detail_parses_sdl_from_disk() {
        let dir = temp_specs_dir("parse");
        let sdl = "\
type Query { shop(id: ID!): Shop }
type Mutation { setName(name: String!): Shop }
type Shop { name: String }
input ShopInput { name: String }
enum Color { RED GREEN }
";
        std::fs::write(dir.join("myrepo.graphql"), sdl).expect("write sdl");

        let info = graphql_detail(&SpecsDir(dir), "myrepo").expect("parse ok");
        assert_eq!(info.repo, "myrepo");
        assert_eq!(info.queries.len(), 1);
        assert_eq!(info.queries[0].name, "shop");
        assert_eq!(info.mutations.len(), 1);
        assert_eq!(info.mutations[0].name, "setName");
        assert!(
            info.types.iter().any(|t| t.name == "Shop"),
            "{:?}",
            info.types
        );
        assert!(info.inputs.iter().any(|t| t.name == "ShopInput"));
        assert!(info.enums.iter().any(|e| e.name == "Color"));
    }
}
