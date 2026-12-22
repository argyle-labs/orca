use serde::Serialize;
use serde::de::DeserializeOwned;
use utils::json::JsonRpcValue;

pub type OpReply = Result<JsonRpcValue, JsonRpcValue>;

pub fn op_error(msg: impl Into<String>) -> JsonRpcValue {
    JsonRpcValue::String(msg.into())
}

pub fn op_failed(e: impl std::fmt::Display) -> JsonRpcValue {
    op_error(format!("{e:#}"))
}

pub fn decode_args<T: DeserializeOwned>(op: &str, args: JsonRpcValue) -> Result<T, JsonRpcValue> {
    serde_json::from_value(args).map_err(|e| op_error(format!("decode {op} args: {e}")))
}

pub fn encode_reply<T: Serialize>(out: &T) -> OpReply {
    serde_json::to_value(out).map_err(|e| op_error(e.to_string()))
}
