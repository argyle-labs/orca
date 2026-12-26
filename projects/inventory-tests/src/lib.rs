#![expect(
    clippy::disallowed_types,
    reason = "inspects the registry's dynamic JSON schemas"
)]

use serde_json::Value;

#[must_use]
pub fn is_id_name(name: &str) -> bool {
    name == "id" || name.ends_with("_id") || name.ends_with("Id")
}

pub fn is_uuid_typed(prop: &Value) -> bool {
    prop.get("format").and_then(Value::as_str) == Some("uuid")
        || prop.get("items").is_some_and(is_uuid_typed)
}
