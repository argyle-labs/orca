#![expect(
    clippy::disallowed_types,
    reason = "walks the registry's own dynamic JSON schemas"
)]

use inventory_tests::{is_id_name, is_uuid_typed};
use serde_json::Value;

const ADDRESSED_ID: &str = "0190c5a8-0000-7000-8000-000000000001";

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

async fn non_ids_accepted(tool: &str, prop: &str, ctx: &contract::ToolCtx) -> Vec<String> {
    let mut accepted = Vec::new();
    for bad in ["orca-id-probe-host", "", "   "] {
        let mut args = serde_json::Map::new();
        if prop != "id" {
            args.insert("id".to_owned(), Value::String(ADDRESSED_ID.into()));
        }
        args.insert(prop.to_owned(), Value::String(bad.into()));
        match dispatch::dispatch(tool, Value::Object(args), ctx).await {
            Err(e)
                if {
                    let msg = format!("{e:#}");
                    msg.contains("UUID") && msg.contains(&format!("{prop}: "))
                } => {}
            other => accepted.push(format!("{tool}.{prop}={bad:?}: {other:?}")),
        }
    }
    accepted
}

#[tokio::test]
async fn a_hostname_or_blank_sent_as_an_id_is_refused() {
    let home = tempfile::tempdir().expect("tempdir");
    let cfg =
        contract::config::Config::under(home.path()).with_db_path(home.path().join("orca.db"));
    db::with_db_path(cfg.db_path.clone(), async move {
        let mut ctx = contract::ToolCtx::new(std::sync::Arc::new(cfg));
        ctx.set_second_factor(true);

        let props = uuid_id_props();
        assert!(
            props
                .iter()
                .any(|(t, p)| t == "systems.update.create" && p == "id"),
            "systems/{{id}}/update must take a UUID id: {props:?}"
        );
        let mut accepted = Vec::new();
        for (tool, prop) in &props {
            accepted.extend(non_ids_accepted(tool, prop, &ctx).await);
        }
        assert!(
            accepted.is_empty(),
            "these tools did not refuse a non-id, naming the argument: {accepted:#?}"
        );
    })
    .await;
}
