use serde::{Deserialize, Serialize};
use utils::json::{JsonRpcValue, JsonSchemaDoc};

#[derive::orca_struct(no_schema, verbatim)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: JsonRpcValue,
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub content: String,
    pub is_error: bool,
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: JsonSchemaDoc,
}
