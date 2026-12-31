#![expect(
    clippy::disallowed_types,
    reason = "MCP JSON-RPC envelopes and tool args/results are free-form JSON"
)]

use std::collections::HashMap;

#[orca::object(verbatim, no_clone)]
pub struct McpServerEntry {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub enabled: bool,
}

#[orca::object(omit_empty, verbatim, no_clone)]
pub struct MappingEntry {
    pub orca_tool: String,
    pub mcp_name: String,
    pub external_tool: String,
    pub match_type: String,
    pub confidence: Option<f64>,
    pub enabled: bool,
}

#[orca::object(omit_empty, verbatim, no_clone)]
pub struct SyncToolsServerEntry {
    pub server: String,
    pub added: u32,
    pub skipped: u32,
    pub error: Option<String>,
}

#[orca::object(args, copy, verbatim, no_default)]
pub struct ListMcpServersArgs {}

#[orca::object(verbatim, no_clone)]
pub struct ListMcpServersOutput {
    pub servers: Vec<McpServerEntry>,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct AddMcpServerArgs {
    pub name: String,
    pub command: String,
    #[orca(optional)]
    pub args: Option<Vec<String>>,
    #[orca(optional)]
    #[arg(skip)]
    pub env: Option<HashMap<String, String>>,
}

#[orca::object(verbatim, no_clone)]
pub struct McpServerMutationResult {
    pub name: String,
    pub changed: bool,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct RemoveMcpServerArgs {
    pub name: String,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct MapToolArgs {
    pub name: String,
    pub orca_tool: String,
    pub external_tool: String,
}

#[orca::object(verbatim, no_clone)]
pub struct MapToolResult {
    pub orca_tool: String,
    pub mcp_name: String,
    pub external_tool: String,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct UnmapToolArgs {
    pub orca_tool: String,
}

#[orca::object(verbatim, no_clone)]
pub struct UnmapToolResult {
    pub orca_tool: String,
    pub changed: bool,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct SyncToolsArgs {
    #[orca(optional)]
    pub all: Option<bool>,
    #[orca(optional)]
    pub name: Option<String>,
    #[orca(optional)]
    pub threshold: Option<f64>,
}

#[orca::object(verbatim, no_clone)]
pub struct SyncToolsOutput {
    pub results: Vec<SyncToolsServerEntry>,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct ListToolMappingsArgs {
    #[orca(optional, description = "Filter by server name (omit for all).")]
    #[arg(help = "Filter by server name (omit for all)")]
    pub name: Option<String>,
}

#[orca::object(verbatim, no_clone)]
pub struct ListToolMappingsOutput {
    pub mappings: Vec<MappingEntry>,
}

mod mcp_fed {
    use ::wire::json_schema::JsonSchemaNode;
    use serde_json::Value;

    #[orca::object(no_clone)]
    pub struct McpToolEntry {
        pub server: String,
        pub name: String,
        pub description: String,
        pub input_schema: JsonSchemaNode,
    }

    #[orca::object(args, copy, verbatim, no_default)]
    pub struct ListMcpToolsArgs {}

    #[orca::object(verbatim, no_clone)]
    pub struct ListMcpToolsOutput {
        pub tools: Vec<McpToolEntry>,
    }

    #[orca::object(verbatim, no_clone)]
    pub struct RunMcpToolArgs {
        pub server: String,
        pub tool: String,
        pub args: Option<serde_json::Map<String, Value>>,
    }

    #[orca::object(no_clone)]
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

    #[orca::object(no_clone)]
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
