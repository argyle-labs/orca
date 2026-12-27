#![expect(
    clippy::disallowed_types,
    reason = "MCP JSON-RPC envelopes and tool args/results are free-form JSON"
)]

use std::collections::HashMap;

#[derive::orca_struct(verbatim, no_clone)]
pub struct McpServerEntry {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub enabled: bool,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct MappingEntry {
    pub orca_tool: String,
    pub mcp_name: String,
    pub external_tool: String,
    pub match_type: String,
    #[orca(skip_if_none)]
    pub confidence: Option<f64>,
    pub enabled: bool,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct SyncToolsServerEntry {
    pub server: String,
    pub added: u32,
    pub skipped: u32,
    #[orca(skip_if_none)]
    pub error: Option<String>,
}

#[derive::orca_struct(args, copy, verbatim, no_default)]
pub struct ListMcpServersArgs {}

#[derive::orca_struct(verbatim, no_clone)]
pub struct ListMcpServersOutput {
    pub servers: Vec<McpServerEntry>,
}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct AddMcpServerArgs {
    pub name: String,
    pub command: String,
    #[orca(optional)]
    pub args: Option<Vec<String>>,
    #[orca(optional)]
    #[arg(skip)]
    pub env: Option<HashMap<String, String>>,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct McpServerMutationResult {
    pub name: String,
    pub changed: bool,
}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct RemoveMcpServerArgs {
    pub name: String,
}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct MapToolArgs {
    pub name: String,
    pub orca_tool: String,
    pub external_tool: String,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct MapToolResult {
    pub orca_tool: String,
    pub mcp_name: String,
    pub external_tool: String,
}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct UnmapToolArgs {
    pub orca_tool: String,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct UnmapToolResult {
    pub orca_tool: String,
    pub changed: bool,
}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct SyncToolsArgs {
    #[orca(optional)]
    pub all: Option<bool>,
    #[orca(optional)]
    pub name: Option<String>,
    #[orca(optional)]
    pub threshold: Option<f64>,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct SyncToolsOutput {
    pub results: Vec<SyncToolsServerEntry>,
}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct ListToolMappingsArgs {
    #[orca(optional, description = "Filter by server name (omit for all).")]
    #[arg(help = "Filter by server name (omit for all)")]
    pub name: Option<String>,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct ListToolMappingsOutput {
    pub mappings: Vec<MappingEntry>,
}

mod mcp_fed {
    use ::wire::json_schema::JsonSchemaNode;
    use serde_json::Value;

    #[derive::orca_struct(no_clone)]
    pub struct McpToolEntry {
        pub server: String,
        pub name: String,
        pub description: String,
        pub input_schema: JsonSchemaNode,
    }

    #[derive::orca_struct(args, copy, verbatim, no_default)]
    pub struct ListMcpToolsArgs {}

    #[derive::orca_struct(verbatim, no_clone)]
    pub struct ListMcpToolsOutput {
        pub tools: Vec<McpToolEntry>,
    }

    #[derive::orca_struct(verbatim, no_clone)]
    pub struct RunMcpToolArgs {
        pub server: String,
        pub tool: String,
        #[orca(default)]
        pub args: Option<serde_json::Map<String, Value>>,
    }

    #[derive::orca_struct(no_clone)]
    pub struct McpContent {
        #[orca(rename = "type")]
        pub kind: String,
        #[orca(optional)]
        pub text: Option<String>,
        #[orca(optional)]
        pub data: Option<String>,
        #[orca(optional)]
        pub mime_type: Option<String>,
        #[orca(optional)]
        pub resource: Option<Value>,
    }

    #[derive::orca_struct(no_clone)]
    pub struct RunMcpToolOutput {
        pub content: Vec<McpContent>,
        pub is_error: bool,
        #[orca(optional)]
        pub structured_content: Option<Value>,
    }
}

pub use mcp_fed::{
    ListMcpToolsArgs, ListMcpToolsOutput, McpContent, McpToolEntry, RunMcpToolArgs,
    RunMcpToolOutput,
};
