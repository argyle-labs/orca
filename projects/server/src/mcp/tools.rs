use serde_json::json;
use utils::json::JsonSchemaDoc;

pub(super) fn tool_defs() -> JsonSchemaDoc {
    json!([
        {
            "name": "resolve_library",
            "description": "Resolve a library name to its Context7-compatible ID. Call before get_library_docs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "libraryName": { "type": "string" }
                },
                "required": ["libraryName"]
            }
        },
        {
            "name": "get_library_docs",
            "description": "Fetch up-to-date documentation for a library via Context7.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "context7CompatibleLibraryID": { "type": "string" },
                    "topic": { "type": "string" },
                    "tokens": { "type": "integer" }
                },
                "required": ["context7CompatibleLibraryID"]
            }
        }
    ])
}
