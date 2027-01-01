use utils::json::{JsonRpcValue, JsonSchemaDoc};

#[orca_macros::object(verbatim)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: JsonRpcValue,
}

#[orca_macros::object(verbatim)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub content: String,
    pub is_error: bool,
}

#[orca_macros::object(verbatim)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: JsonSchemaDoc,
}
