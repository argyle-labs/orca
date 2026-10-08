//! Call an orca tool from inside a plugin tool, over the `tool.call` capability.
//!
//! The daemon runs the call as the caller of the plugin tool that is executing
//! now, through the same role and execute gates as if that caller had invoked
//! the tool directly. A plugin holds no identity of its own: with no verified
//! caller on the current invocation, the daemon refuses.
//!
//! Dry run stays the default. A gated tool applies only when its args carry
//! `execute: true`; without it the reply is the tool's `ExecutionPlan`, which
//! fails to decode as the tool's own output type.

use anyhow::{Result, anyhow};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::abi::ToolCall;
use crate::capsink::cap_route;

/// Call `tool` with `args` and decode its output as `O`.
pub fn call<A: Serialize, O: DeserializeOwned>(tool: &str, args: &A) -> Result<O> {
    let reply = call_json(tool, &serde_json::to_string(args)?)?;
    serde_json::from_str(&reply).map_err(|e| anyhow!("tool.call {tool}: decode output: {e}"))
}

/// Call `tool` with a JSON-object `args_json` string and return its output as
/// a JSON string.
pub fn call_json(tool: &str, args_json: &str) -> Result<String> {
    let op = ToolCall {
        tool: tool.to_string(),
        args_json: args_json.to_string(),
    };
    match cap_route("tool.call", &serde_json::to_string(&op)?) {
        Some(reply) => reply,
        None => Err(anyhow!(
            "tool.call capability unavailable: this plugin is not running as an orca subprocess"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capsink::with_cap_sink;

    #[derive(Serialize)]
    struct Args {
        id: String,
        execute: bool,
    }

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Out {
        stdout: String,
    }

    #[test]
    fn call_sends_the_tool_and_its_args_and_decodes_the_reply() {
        let out: Out = with_cap_sink(
            Box::new(|cap: &str, json: &str| {
                assert_eq!(cap, "tool.call");
                let op: ToolCall = serde_json::from_str(json).unwrap();
                assert_eq!(op.tool, "container.create");
                assert_eq!(op.args_json, r#"{"id":"c1","execute":true}"#);
                Ok(r#"{"stdout":"ok"}"#.to_string())
            }),
            || {
                call(
                    "container.create",
                    &Args {
                        id: "c1".into(),
                        execute: true,
                    },
                )
            },
        )
        .unwrap();
        assert_eq!(out.stdout, "ok");
    }

    #[test]
    fn a_refusal_surfaces_as_an_error() {
        let err = with_cap_sink(
            Box::new(|_: &str, _: &str| Err("no verified caller".to_string())),
            || call_json("container.create", "{}"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("tool.call") && err.contains("no verified caller"),
            "{err}"
        );
    }

    #[test]
    fn a_plan_does_not_pass_for_the_tools_output() {
        let err = with_cap_sink(
            Box::new(|_: &str, _: &str| Ok(r#"{"dryRun":true,"tool":"container.create"}"#.into())),
            || call::<_, Out>("container.create", &serde_json::json!({})),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("decode output"), "{err}");
    }

    #[test]
    fn without_a_sink_it_errors() {
        let err = call_json("container.create", "{}").unwrap_err().to_string();
        assert!(err.contains("not running as an orca subprocess"), "{err}");
    }
}
