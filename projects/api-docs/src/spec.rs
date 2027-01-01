use std::collections::BTreeMap;

use wire::json_schema::{InstanceType, JsonLiteral};

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecDocument {
    pub paths: BTreeMap<String, SpecPathItem>,
    pub components: SpecComponents,
    pub tags: Vec<SpecTag>,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecComponents {
    pub schemas: BTreeMap<String, SpecNode>,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecTag {
    pub name: String,
    pub description: String,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecPathItem {
    pub get: Option<SpecOperation>,
    pub post: Option<SpecOperation>,
    pub put: Option<SpecOperation>,
    pub patch: Option<SpecOperation>,
    pub delete: Option<SpecOperation>,
}

impl SpecPathItem {
    pub fn operations(&self) -> impl Iterator<Item = (&'static str, &SpecOperation)> {
        [
            ("GET", &self.get),
            ("POST", &self.post),
            ("PUT", &self.put),
            ("PATCH", &self.patch),
            ("DELETE", &self.delete),
        ]
        .into_iter()
        .filter_map(|(method, operation)| operation.as_ref().map(|op| (method, op)))
    }
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecOperation {
    pub operation_id: String,
    pub summary: String,
    pub description: String,
    pub tags: Vec<String>,
    pub parameters: Vec<SpecParameter>,
    pub request_body: Option<SpecBody>,
    pub responses: BTreeMap<String, SpecResponse>,
    #[orca(rename = "x-orca-step-up")]
    pub step_up: bool,
    #[orca(rename = "x-orca-second-factor")]
    pub second_factor: bool,
}

impl SpecOperation {
    #[must_use]
    pub const fn guard(&self) -> &'static str {
        match (self.step_up, self.second_factor) {
            (true, true) => "step-up and second factor",
            (true, false) => "step-up",
            (false, true) => "second factor",
            (false, false) => "—",
        }
    }
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecParameter {
    pub name: String,
    #[orca(rename = "in")]
    pub location: String,
    pub required: bool,
    pub description: String,
    pub style: Option<String>,
    pub schema: SpecNode,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecBody {
    pub content: BTreeMap<String, SpecMedia>,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecResponse {
    pub description: String,
    pub content: BTreeMap<String, SpecMedia>,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecMedia {
    pub schema: SpecNode,
}

pub const JSON_MEDIA: &str = "application/json";

impl SpecBody {
    #[must_use]
    pub fn json(&self) -> Option<&SpecNode> {
        self.content.get(JSON_MEDIA).map(|media| &media.schema)
    }
}

impl SpecResponse {
    #[must_use]
    pub fn json(&self) -> Option<&SpecNode> {
        self.content.get(JSON_MEDIA).map(|media| &media.schema)
    }
}

#[orca::object(deserialize_only, no_schema, no_clone)]
#[orca(untagged)]
pub enum SpecNode {
    Bool(bool),
    Schema(Box<SpecSchema>),
}

impl Default for SpecNode {
    fn default() -> Self {
        Self::Bool(true)
    }
}

#[orca::object(deserialize_only, no_schema, no_clone)]
#[orca(untagged)]
pub enum SpecType {
    Single(InstanceType),
    Multi(Vec<InstanceType>),
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
pub struct SpecSchema {
    #[orca(rename = "$ref")]
    pub reference: Option<String>,
    pub description: Option<String>,
    #[orca(rename = "type")]
    pub instance: Option<SpecType>,
    pub format: Option<String>,
    #[orca(rename = "enum")]
    pub values: Option<Vec<JsonLiteral>>,
    #[orca(rename = "const")]
    pub constant: Option<JsonLiteral>,
    pub properties: Option<BTreeMap<String, SpecNode>>,
    pub required: Option<Vec<String>>,
    pub items: Option<Box<SpecNode>>,
    pub additional_properties: Option<Box<SpecNode>>,
    pub all_of: Option<Vec<SpecNode>>,
    pub any_of: Option<Vec<SpecNode>>,
    pub one_of: Option<Vec<SpecNode>>,
    #[orca(rename = "$defs")]
    pub defs: Option<BTreeMap<String, SpecNode>>,
}
