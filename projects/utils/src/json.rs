#[expect(
    clippy::disallowed_types,
    reason = "the one definition of the dynamic JSON boundary every utils::json domain type names"
)]
type DynamicJson = serde_json::Value;

pub type JsonRpcValue = DynamicJson;
pub type JsonRpcObject = serde_json::Map<String, JsonRpcValue>;

pub type OpenApiDoc = DynamicJson;
pub type OpenApiObject = serde_json::Map<String, OpenApiDoc>;

pub type JsonSchemaDoc = DynamicJson;

pub type GraphqlValue = DynamicJson;

pub type UpstreamJson = DynamicJson;
pub type UpstreamObject = serde_json::Map<String, UpstreamJson>;

pub type ReplicaJson = DynamicJson;
pub type ReplicaObject = serde_json::Map<String, ReplicaJson>;

pub type ConfigJson = DynamicJson;
