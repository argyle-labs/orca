use anyhow::{Result, anyhow};
use plugin_proto::ToolCall;
use serde::de::DeserializeOwned;
use utils::json::JsonRpcValue;

use crate::capsink::cap_route;

pub fn call<T: DeserializeOwned>(tool: &str, args: JsonRpcValue) -> Result<T> {
    Ok(serde_json::from_value(call_json(tool, args)?)?)
}

pub fn call_json(tool: &str, args: JsonRpcValue) -> Result<JsonRpcValue> {
    let req = ToolCall {
        tool: tool.to_owned(),
        args,
    };
    let reply =
        cap_route(crate::abi::TOOL_CALL, &serde_json::to_string(&req)?).ok_or_else(|| {
            anyhow!(
                "tool.call capability unavailable: this plugin is not running as an orca subprocess"
            )
        })??;
    Ok(serde_json::from_str(&reply)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capsink::with_cap_sink;
    use serde_json::json;

    #[test]
    fn call_routes_the_tool_and_args_through_the_sink() {
        let out: JsonRpcValue = with_cap_sink(
            Box::new(|cap, op| {
                assert_eq!(cap, crate::abi::TOOL_CALL);
                let req: ToolCall = serde_json::from_str(op).unwrap();
                assert_eq!(req.tool, "workloads.create");
                assert_eq!(req.args, json!({ "action": "deploy" }));
                Ok(json!({ "ok": true }).to_string())
            }),
            || call("workloads.create", json!({ "action": "deploy" })),
        )
        .unwrap();
        assert_eq!(out, json!({ "ok": true }));
    }

    #[test]
    fn a_refusal_is_an_error() {
        let err = with_cap_sink(
            Box::new(|_, _| Err("workloads.create: permission denied (ref x)".into())),
            || call_json("workloads.create", json!({})),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("permission denied (ref x)"), "{err}");
    }

    #[test]
    fn without_a_sink_the_call_errors() {
        let err = call_json("workloads.create", json!({}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not running as an orca subprocess"), "{err}");
    }
}
