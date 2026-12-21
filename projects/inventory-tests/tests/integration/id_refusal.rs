//! Every UUID-typed id argument refuses a non-id at dispatch (#783).

#![expect(
    clippy::disallowed_types,
    reason = "walks the registry's own dynamic JSON schemas"
)]

use inventory_tests::{is_id_name, is_uuid_typed};
use serde_json::Value;

/// Top-level UUID-typed id properties of every registered tool.
fn uuid_id_props() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for tool in dispatch::mcp_definitions() {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if let Some(Value::Object(props)) = tool
            .get("inputSchema")
            .and_then(|schema| schema.get("properties"))
        {
            for (prop, schema) in props {
                if is_id_name(prop) && is_uuid_typed(schema) {
                    out.push((name.clone(), prop.clone()));
                }
            }
        }
    }
    out
}

/// A hostname, or a blank that could pass for "omitted", sent as an id must be
/// refused by every tool before its body runs — dry-run gate included — on the
/// same dispatch path REST and MCP take, with the error naming the argument.
#[tokio::test]
async fn a_hostname_or_blank_sent_as_an_id_is_refused() {
    let home = tempfile::tempdir().expect("tempdir");
    utils::env::testing::set("ORCA_HOME", home.path());
    utils::env::testing::set("HOME", home.path());
    utils::env::testing::set("ORCA_DB_PATH", home.path().join("orca.db"));
    let cfg = std::sync::Arc::new(contract::config::Config::load().expect("config"));
    let mut ctx = contract::ToolCtx::new(cfg);
    ctx.set_second_factor(true);

    let props = uuid_id_props();
    assert!(
        props.iter().any(|(t, p)| t == "system.update" && p == "id"),
        "system.update --id must be UUID-typed: {props:?}"
    );
    let mut accepted = Vec::new();
    for (tool, prop) in &props {
        for bad in ["orca-id-probe-host", "", "   "] {
            let mut args = serde_json::Map::new();
            args.insert(prop.clone(), Value::String(bad.into()));
            match dispatch::dispatch(tool, Value::Object(args), &ctx).await {
                Err(e)
                    if {
                        let msg = format!("{e:#}");
                        msg.contains("UUID") && msg.contains(&format!("{prop}: "))
                    } => {}
                other => accepted.push(format!("{tool}.{prop}={bad:?}: {other:?}")),
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "these tools did not refuse a non-id, naming the argument: {accepted:#?}"
    );
}
