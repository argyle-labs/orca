//! `spec.*`, `schema.*`, `schema.view.*` tool surfaces.
//!
//! Specs (OpenAPI/GraphQL) and schemas (DB) are first-class objects that
//! assign to a namespace via `namespace_id`. Tool bodies call directly into
//! the relevant plugins (`graphql`, `mcp`, `database`) per
//! [[feedback_no_indirection]].

mod schema;
pub mod surfaces;

use anyhow::{Context, Result, anyhow};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use db::openapi_specs_registry::{
    self as registry, RegisterSpecResult, SpecMetaRow, SyncMcpSpecsResult,
};
use graphql::introspection::{
    GraphQlEnum as GqlEnum, GraphQlInfo as GqlInfo, GraphQlOperation as GqlOp,
    GraphQlType as GqlType,
};
use graphql::shopify_proxy::GraphqlProxyResult;

// ── Tool args / outputs ───────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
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

#[derive::snake_aliases]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListSpecsOutput {
    pub specs: Vec<SpecMetaRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct RegisterSpecArgs {
    pub name: String,
    pub url: String,
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct UnregisterSpecArgs {
    pub name: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct UnregisterSpecOutput {
    pub removed: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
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

// ── MCP-backed sync (kept here: db cannot depend on mcp) ──────────────────
// MCP tool responses are arbitrary upstream JSON — opaque payload escape hatch.
#[allow(clippy::disallowed_types)]
mod mcp_sync {
    use super::{Context, Result, SyncMcpSpecsResult, anyhow};
    use serde_json::{Value, json};

    fn make_mcp_pool() -> ::mcp::client::McpPool {
        // Canonical DB path (honors $ORCA_DB_PATH then $ORCA_HOME); was a
        // dirs::home_dir() fallback that ignored $ORCA_HOME.
        contract::config::db_path().map_or_else(
            |_| ::mcp::client::McpPool::new(),
            ::mcp::client::McpPool::new_with_db,
        )
    }

    pub(crate) async fn sync_mcp_specs(server: &str) -> Result<SyncMcpSpecsResult> {
        let pool = make_mcp_pool();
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

        let text = list_result["content"]
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find_map(|c| c["text"].as_str().map(str::to_owned))
            })
            .unwrap_or_default();

        let repos: Vec<String> = serde_json::from_str::<Vec<Value>>(&text).map_or_else(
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
                        v["repo"]
                            .as_str()
                            .or_else(|| v["name"].as_str())
                            .or_else(|| v.as_str())
                            .map(str::to_owned)
                    })
                    .collect()
            },
        );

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
                    let spec_text = r["content"].as_array().and_then(|arr| {
                        arr.iter()
                            .find_map(|c| c["text"].as_str().map(str::to_owned))
                    });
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
}

// ═══════════════════════════════════════════════════════════════════════════
// Tools
// ═══════════════════════════════════════════════════════════════════════════

#[orca_tool(
    domain = "spec",
    verb = "list",
    description = "List every registered OpenAPI / GraphQL spec — filesystem-resident, DB-backed, and plugin-declared — with per-source metadata."
)]
async fn list_specs(args: ListSpecsArgs, _ctx: &contract::ToolCtx) -> Result<ListSpecsOutput> {
    let mut specs = registry::list_specs().await?;
    specs.sort_by(|a, b| a.repo.cmp(&b.repo));
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(specs, &params);
    Ok(ListSpecsOutput {
        specs: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[orca_tool(
    domain = "spec",
    verb = "create",
    description = "[MUTATES STATE] Fetch a JSON OpenAPI spec from `url` and persist it under `name` in orca.db."
)]
async fn spec_create(
    args: RegisterSpecArgs,
    _ctx: &contract::ToolCtx,
) -> Result<RegisterSpecResult> {
    registry::register_spec(&args.name, &args.url).await
}

#[orca_tool(
    domain = "spec",
    verb = "delete",
    description = "[MUTATES STATE] Remove a spec from orca.db. Returns `removed: true` when a row was deleted."
)]
async fn spec_delete(
    args: UnregisterSpecArgs,
    _ctx: &contract::ToolCtx,
) -> Result<UnregisterSpecOutput> {
    Ok(UnregisterSpecOutput {
        removed: registry::unregister_spec(&args.name).await?,
    })
}

fn validate_repo(repo: &str) -> bool {
    !repo.is_empty()
        && repo
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Parse a local `<repo>.graphql` SDL into a structured
/// types/queries/mutations view. Backs `spec.detail{format=graphql}`.
pub async fn graphql_detail(repo: &str) -> Result<GraphQlInfoData> {
    if !validate_repo(repo) {
        return Err(anyhow!("invalid repo name"));
    }
    let path = db::openapi_specs_registry::specs_dir().join(format!("{repo}.graphql"));
    let sdl = std::fs::read_to_string(&path)
        .with_context(|| format!("no GraphQL schema for '{repo}'"))?;
    let info = graphql::introspection::parse_graphql_sdl(repo, &sdl)?;
    Ok(map_info(info))
}

// ── spec.update{format,action} ────────────────────────────────────────────

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which spec surface `spec.update` mutates. `openapi` (default) drives the registry-backed `action`s; `graphql` runs the Shopify GraphQL proxy."
)]
pub enum SpecFormat {
    #[default]
    Openapi,
    Graphql,
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `spec.update` action (for `format=openapi`).")]
pub enum SpecUpdateAction {
    #[orca(description = "Re-fetch a previously-registered spec from its stored URL.")]
    Refresh,
    #[orca(description = "Connect to an MCP server and upsert every advertised repo.")]
    SyncMcp,
}

// GraphQL proxy variables are arbitrary upstream JSON — opaque payload escape hatch.
#[allow(clippy::disallowed_types)]
mod spec_update_args_mod {
    use super::{SpecFormat, SpecUpdateAction};
    use serde_json::Value;

    #[derive::orca_struct(args)]
    #[serde(rename_all = "camelCase", default)]
    #[derive(Debug)]
    pub struct SpecUpdateArgs {
        #[arg(long, value_enum, default_value = "openapi")]
        #[serde(default)]
        #[orca(description = "Which spec surface to mutate. Defaults to `openapi`.")]
        pub format: SpecFormat,
        #[arg(long, value_enum)]
        #[serde(default)]
        #[orca(
            description = "`format=openapi`: which registry action to run (`refresh`|`sync_mcp`)."
        )]
        pub action: Option<SpecUpdateAction>,
        #[arg(long)]
        #[serde(default)]
        #[orca(description = "`action=refresh`: the registered spec name to re-fetch.")]
        pub name: Option<String>,
        #[arg(long)]
        #[serde(default)]
        #[orca(description = "`action=sync_mcp`: the MCP server to sync specs from.")]
        pub server: Option<String>,
        #[arg(long)]
        #[serde(default)]
        #[orca(
            description = "`format=graphql`: the repo whose `<repo>.graphql` schema to proxy against."
        )]
        pub repo: Option<String>,
        #[arg(long)]
        #[serde(default)]
        #[orca(description = "`format=graphql`: the Shopify shop domain.")]
        pub shop: Option<String>,
        #[arg(long)]
        #[serde(default)]
        #[orca(description = "`format=graphql`: the Shopify Admin API token.")]
        pub token: Option<String>,
        #[arg(long)]
        #[serde(default)]
        #[orca(description = "`format=graphql`: the GraphQL query to send.")]
        pub query: Option<String>,
        #[arg(skip)]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[orca(description = "`format=graphql`: GraphQL variables (JSON object). MCP/REST only.")]
        pub variables: Option<Value>,
        #[arg(long)]
        #[serde(default)]
        #[orca(description = "`format=graphql`: the GraphQL operation name.")]
        pub operation_name: Option<String>,
    }
}

pub use spec_update_args_mod::SpecUpdateArgs;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(description = "`spec.update` payload — one variant per format/action.")]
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

#[orca_tool(
    domain = "spec",
    verb = "update",
    description = "[MUTATES STATE] Update a spec surface. `format=openapi` (default) drives the registry: `action=refresh` re-fetches a registered OpenAPI spec from its stored URL; `action=sync_mcp` connects to an MCP server and upserts every advertised repo. `format=graphql` proxies a GraphQL request to a Shopify shop using the supplied shop+token and returns the raw upstream JSON body."
)]
async fn spec_update(args: SpecUpdateArgs, _ctx: &contract::ToolCtx) -> Result<SpecUpdateOutput> {
    match args.format {
        SpecFormat::Graphql => {
            let repo = args
                .repo
                .ok_or_else(|| anyhow!("`repo` is required for format=graphql"))?;
            let shop = args
                .shop
                .ok_or_else(|| anyhow!("`shop` is required for format=graphql"))?;
            let token = args
                .token
                .ok_or_else(|| anyhow!("`token` is required for format=graphql"))?;
            let query = args
                .query
                .ok_or_else(|| anyhow!("`query` is required for format=graphql"))?;
            let result = graphql::shopify_proxy::proxy_graphql(
                &repo,
                &shop,
                &token,
                &query,
                args.variables,
                args.operation_name.as_deref(),
            )
            .await?;
            Ok(SpecUpdateOutput::Graphql(result))
        }
        SpecFormat::Openapi => {
            let action = args.action.ok_or_else(|| {
                anyhow!("`action` is required for format=openapi (refresh|sync_mcp)")
            })?;
            match action {
                SpecUpdateAction::Refresh => {
                    let name = args
                        .name
                        .ok_or_else(|| anyhow!("`name` is required for action=refresh"))?;
                    Ok(SpecUpdateOutput::Registry(
                        registry::refresh_spec(&name).await?,
                    ))
                }
                SpecUpdateAction::SyncMcp => {
                    let server = args
                        .server
                        .ok_or_else(|| anyhow!("`server` is required for action=sync_mcp"))?;
                    Ok(SpecUpdateOutput::SyncMcp(
                        mcp_sync::sync_mcp_specs(&server).await?,
                    ))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphql::introspection::{GraphQlField, GraphQlOperation};

    // ── validate_repo ──────────────────────────────────────────────────────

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

    // ── map_info ───────────────────────────────────────────────────────────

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

    // ── ListSpecsArgs / ListSpecsOutput serde ──────────────────────────────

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

    // ── RegisterSpecArgs / UnregisterSpecArgs / Output ─────────────────────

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

    // ── SpecFormat / SpecUpdateAction enums ────────────────────────────────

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

    // ── SpecUpdateArgs serde ───────────────────────────────────────────────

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

    // ── SpecUpdateOutput untagged serialization ────────────────────────────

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
        // Untagged: no "Registry" wrapper key.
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

    // ── spec_update early-bail branches (fail before DB / network) ──────────────

    fn test_ctx() -> contract::ToolCtx {
        use contract::config::{Config, Model};
        use std::path::PathBuf;
        use std::sync::Arc;
        contract::ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: "http://localhost:1234".into(),
            ollama_url: "http://localhost:11434".into(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/test.db"),
            ports: Default::default(),
        }))
    }

    // A tokio-free executor: the tested error branches bail synchronously before
    // reaching any `.await`, so their future is ready on the first poll. (spec has
    // no tokio dev-dependency, so `#[tokio::test]` is unavailable here.)
    fn block_on<F: Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
        fn noop(_: *const ()) {}
        fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(std::ptr::null(), &VT)
        }
        static VT: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
        let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VT)) };
        let mut cx = Context::from_waker(&waker);
        let mut fut = Box::pin(fut);
        loop {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    fn run_update_err(args: SpecUpdateArgs) -> String {
        use contract::OrcaTool;
        block_on(SpecUpdate::run(args, &test_ctx()))
            .expect_err("expected an error")
            .to_string()
    }

    #[test]
    fn spec_update_openapi_requires_action() {
        let err = run_update_err(SpecUpdateArgs::default());
        assert!(
            err.contains("`action` is required for format=openapi"),
            "{err}"
        );
    }

    #[test]
    fn spec_update_refresh_requires_name() {
        let err = run_update_err(SpecUpdateArgs {
            action: Some(SpecUpdateAction::Refresh),
            ..Default::default()
        });
        assert!(
            err.contains("`name` is required for action=refresh"),
            "{err}"
        );
    }

    #[test]
    fn spec_update_sync_mcp_requires_server() {
        let err = run_update_err(SpecUpdateArgs {
            action: Some(SpecUpdateAction::SyncMcp),
            ..Default::default()
        });
        assert!(
            err.contains("`server` is required for action=sync_mcp"),
            "{err}"
        );
    }

    #[test]
    fn spec_update_graphql_requires_repo() {
        let err = run_update_err(SpecUpdateArgs {
            format: SpecFormat::Graphql,
            ..Default::default()
        });
        assert!(
            err.contains("`repo` is required for format=graphql"),
            "{err}"
        );
    }

    #[test]
    fn spec_update_graphql_requires_shop_then_token_then_query() {
        // repo present → next missing is shop.
        let err = run_update_err(SpecUpdateArgs {
            format: SpecFormat::Graphql,
            repo: Some("shopify".into()),
            ..Default::default()
        });
        assert!(
            err.contains("`shop` is required for format=graphql"),
            "{err}"
        );

        // repo+shop present → next missing is token.
        let err = run_update_err(SpecUpdateArgs {
            format: SpecFormat::Graphql,
            repo: Some("shopify".into()),
            shop: Some("s.myshopify.com".into()),
            ..Default::default()
        });
        assert!(
            err.contains("`token` is required for format=graphql"),
            "{err}"
        );

        // repo+shop+token present → next missing is query.
        let err = run_update_err(SpecUpdateArgs {
            format: SpecFormat::Graphql,
            repo: Some("shopify".into()),
            shop: Some("s.myshopify.com".into()),
            token: Some("t".into()),
            ..Default::default()
        });
        assert!(
            err.contains("`query` is required for format=graphql"),
            "{err}"
        );
    }

    // ── graphql_detail rejects invalid repo before touching the filesystem ──────

    #[test]
    fn graphql_detail_rejects_invalid_repo() {
        let err = block_on(graphql_detail("../etc/passwd"))
            .expect_err("invalid repo must error")
            .to_string();
        assert!(err.contains("invalid repo name"), "{err}");
    }

    // ── graphql_detail filesystem paths (nextest runs each test in its own
    //    process, so mutating ORCA_SPECS_DIR here is isolated) ──────────────

    /// Serializes the two tests that repoint the process-global ORCA_SPECS_DIR
    /// so the threaded `cargo test` harness can't race one test's `set_var`
    /// against another's read (nextest isolates per-process; the pre-push hook
    /// does not).
    static SPECS_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Create a unique temp specs dir and point ORCA_SPECS_DIR at it.
    fn set_temp_specs_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "orca-spec-test-{tag}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir temp specs dir");
        // SAFETY: nextest isolates each test in its own process.
        unsafe { std::env::set_var("ORCA_SPECS_DIR", &dir) };
        dir
    }

    #[test]
    fn graphql_detail_missing_file_errors_with_repo_name() {
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_temp_specs_dir("missing");
        let err = block_on(graphql_detail("nope"))
            .expect_err("missing schema must error")
            .to_string();
        assert!(err.contains("no GraphQL schema for 'nope'"), "{err}");
    }

    #[test]
    fn graphql_detail_parses_sdl_from_disk() {
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = set_temp_specs_dir("parse");
        let sdl = "\
type Query { shop(id: ID!): Shop }
type Mutation { setName(name: String!): Shop }
type Shop { name: String }
input ShopInput { name: String }
enum Color { RED GREEN }
";
        std::fs::write(dir.join("myrepo.graphql"), sdl).expect("write sdl");

        let info = block_on(graphql_detail("myrepo")).expect("parse ok");
        assert_eq!(info.repo, "myrepo");
        assert_eq!(info.queries.len(), 1);
        assert_eq!(info.queries[0].name, "shop");
        assert_eq!(info.mutations.len(), 1);
        assert_eq!(info.mutations[0].name, "setName");
        // Shop object is a plain type; Query/Mutation are peeled off.
        assert!(
            info.types.iter().any(|t| t.name == "Shop"),
            "{:?}",
            info.types
        );
        assert!(info.inputs.iter().any(|t| t.name == "ShopInput"));
        assert!(info.enums.iter().any(|e| e.name == "Color"));
    }

    // ── Tool wrappers backed by a temp specs dir + temp DB ─────────────────
    // Point ORCA_DB_PATH at a fresh unencrypted sqlite file (open_default runs
    // migrations on first open) and ORCA_SPECS_DIR at an empty temp dir. Both
    // env vars are process-global; the SPECS_ENV_LOCK serializes the threaded
    // `cargo test` harness (nextest already isolates per-process).

    fn set_temp_db(tag: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "orca-spec-db-{tag}-{}-{:?}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // SAFETY: nextest isolates each test in its own process; the threaded
        // harness is serialized by SPECS_ENV_LOCK held by the caller.
        unsafe { std::env::set_var("ORCA_DB_PATH", &path) };
        path
    }

    #[test]
    fn list_specs_tool_returns_empty_for_empty_dir() {
        use contract::OrcaTool;
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_temp_specs_dir("list-empty");
        set_temp_db("list-empty");
        let out = block_on(ListSpecs::run(ListSpecsArgs::default(), &test_ctx()))
            .expect("list should succeed on empty dir");
        assert!(out.specs.is_empty(), "{:?}", out.specs.len());
        assert!(out.next_cursor.is_none());
        // Page::from_slice reports the total row count even when zero.
        assert_eq!(out.total, Some(0));
    }

    #[test]
    fn list_specs_tool_surfaces_ondisk_graphql_repo_sorted() {
        use contract::OrcaTool;
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = set_temp_specs_dir("list-graphql");
        set_temp_db("list-graphql");
        // Two on-disk specs; list_specs sorts by repo so `alpha` precedes `zeta`.
        std::fs::write(dir.join("zeta.graphql"), "type Query { a: String }").unwrap();
        std::fs::write(dir.join("alpha.graphql"), "type Query { b: String }").unwrap();
        let out = block_on(ListSpecs::run(ListSpecsArgs::default(), &test_ctx()))
            .expect("list should succeed");
        let repos: Vec<&str> = out.specs.iter().map(|s| s.repo.as_str()).collect();
        assert_eq!(repos, vec!["alpha", "zeta"], "{repos:?}");
        assert!(out.specs.iter().all(|s| s.has_graphql));
        assert_eq!(out.total, Some(2));
    }

    #[test]
    fn list_specs_tool_paginates_with_limit_and_cursor() {
        use contract::OrcaTool;
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = set_temp_specs_dir("list-page");
        set_temp_db("list-page");
        for repo in ["a", "b", "c"] {
            std::fs::write(dir.join(format!("{repo}.graphql")), "type Query { x: Int }").unwrap();
        }
        let first = block_on(ListSpecs::run(
            ListSpecsArgs {
                limit: Some(2),
                cursor: None,
            },
            &test_ctx(),
        ))
        .expect("first page");
        assert_eq!(first.specs.len(), 2);
        assert_eq!(first.total, Some(3));
        let cursor = first.next_cursor.expect("a second page must exist");
        let second = block_on(ListSpecs::run(
            ListSpecsArgs {
                limit: Some(2),
                cursor: Some(cursor),
            },
            &test_ctx(),
        ))
        .expect("second page");
        assert_eq!(second.specs.len(), 1);
        assert!(second.next_cursor.is_none());
    }

    #[test]
    fn spec_delete_tool_reports_false_for_unknown_and_true_after_insert() {
        use contract::OrcaTool;
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_temp_specs_dir("delete");
        set_temp_db("delete");

        // Deleting a spec that was never registered removes nothing.
        let out = block_on(SpecDelete::run(
            UnregisterSpecArgs {
                name: "ghost".into(),
            },
            &test_ctx(),
        ))
        .expect("delete of unknown should succeed");
        assert!(!out.removed);

        // Insert a row directly, then the tool should delete it.
        let conn = db::open_default().expect("open temp db");
        db::openapi_specs::upsert(
            &conn,
            &db::openapi_specs::OpenApiSpecRow {
                name: "petstore".into(),
                url: Some("https://x/y.json".into()),
                source_mcp: None,
                spec_json: Some("{}".into()),
                cached_at: None,
                enabled: true,
            },
        )
        .expect("insert row");
        drop(conn);

        let out = block_on(SpecDelete::run(
            UnregisterSpecArgs {
                name: "petstore".into(),
            },
            &test_ctx(),
        ))
        .expect("delete of existing should succeed");
        assert!(out.removed);
    }

    #[test]
    fn spec_delete_tool_rejects_invalid_name() {
        use contract::OrcaTool;
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_temp_specs_dir("delete-invalid");
        set_temp_db("delete-invalid");
        let err = block_on(SpecDelete::run(
            UnregisterSpecArgs {
                name: "../oops".into(),
            },
            &test_ctx(),
        ))
        .expect_err("invalid name must error")
        .to_string();
        assert!(err.contains("invalid spec name"), "{err}");
    }

    #[test]
    fn spec_create_tool_rejects_empty_name_and_url() {
        use contract::OrcaTool;
        // Bails on the required-fields check before any network fetch, so no
        // env setup is needed.
        let err = block_on(SpecCreate::run(
            RegisterSpecArgs {
                name: String::new(),
                url: String::new(),
            },
            &test_ctx(),
        ))
        .expect_err("empty args must error")
        .to_string();
        assert!(err.contains("name and url are required"), "{err}");
    }

    // ── spec_update refresh arm reaches through the registry (temp DB) ──────
    // These drive the Openapi→Refresh branch of SpecUpdate::run all the way
    // into registry::refresh_spec, covering its validation/lookup error paths
    // without any network fetch.

    fn run_update_refresh_err(name: &str) -> String {
        use contract::OrcaTool;
        block_on(SpecUpdate::run(
            SpecUpdateArgs {
                action: Some(SpecUpdateAction::Refresh),
                name: Some(name.to_owned()),
                ..Default::default()
            },
            &test_ctx(),
        ))
        .expect_err("expected an error")
        .to_string()
    }

    #[test]
    fn spec_update_refresh_rejects_invalid_name() {
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_temp_specs_dir("refresh-invalid");
        set_temp_db("refresh-invalid");
        let err = run_update_refresh_err("../oops");
        assert!(err.contains("invalid spec name"), "{err}");
    }

    #[test]
    fn spec_update_refresh_unknown_name_errors() {
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_temp_specs_dir("refresh-unknown");
        set_temp_db("refresh-unknown");
        let err = run_update_refresh_err("ghost");
        assert!(err.contains("no spec named"), "{err}");
    }

    #[test]
    fn spec_update_refresh_spec_without_url_errors() {
        let _guard = SPECS_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set_temp_specs_dir("refresh-nourl");
        set_temp_db("refresh-nourl");
        // A spec with no stored URL cannot be refreshed.
        let conn = db::open_default().expect("open temp db");
        db::openapi_specs::upsert(
            &conn,
            &db::openapi_specs::OpenApiSpecRow {
                name: "nourl".into(),
                url: None,
                source_mcp: None,
                spec_json: Some("{}".into()),
                cached_at: None,
                enabled: true,
            },
        )
        .expect("insert row");
        drop(conn);
        let err = run_update_refresh_err("nourl");
        assert!(err.contains("no URL"), "{err}");
    }
}
