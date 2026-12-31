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

#[orca::object(verbatim, no_clone)]
pub struct McpServerMutationResult {
    pub name: String,
    pub changed: bool,
}

#[orca::object(verbatim, no_clone)]
pub struct MapToolResult {
    pub orca_tool: String,
    pub mcp_name: String,
    pub external_tool: String,
}

#[orca::object(verbatim, no_clone)]
pub struct UnmapToolResult {
    pub orca_tool: String,
    pub changed: bool,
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
