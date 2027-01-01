#![expect(
    clippy::disallowed_types,
    reason = "walks the registry's own dynamic JSON schemas"
)]

use inventory_tests::{is_id_name, is_uuid_typed};
use serde_json::Value;

const ADDRESSED_ID: &str = "0190c5a8-0000-7000-8000-000000000001";

fn uuid_id_props() -> Vec<(String, String, bool)> {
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
            let addressed = props.contains_key("id");
            for (prop, schema) in props {
                if is_id_name(prop) && is_uuid_typed(schema) {
                    out.push((name.clone(), prop.clone(), addressed));
                }
            }
        }
    }
    out
}

fn refuses(error: &anyhow::Error, prop: &str) -> bool {
    error
        .downcast_ref::<contract::OrcaError>()
        .is_some_and(|e| e.field.as_deref() == Some(prop))
}

async fn non_ids_accepted(
    tool: &str,
    prop: &str,
    addressed: bool,
    ctx: &contract::ToolCtx,
) -> Vec<String> {
    let mut accepted = Vec::new();
    for bad in ["orca-id-probe-host", "", "   "] {
        let mut args = serde_json::Map::new();
        if addressed && prop != "id" {
            args.insert("id".to_owned(), Value::String(ADDRESSED_ID.into()));
        }
        args.insert(prop.to_owned(), Value::String(bad.into()));
        match dispatch::dispatch(tool, Value::Object(args), ctx).await {
            Err(e) if refuses(&e, prop) => {}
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
        let cfg = std::sync::Arc::new(cfg);
        let mut owner_cli = contract::ToolCtx::new(std::sync::Arc::clone(&cfg));
        owner_cli.set_second_factor(true);
        owner_cli.set_step_up(true);
        owner_cli.set_owner_cli(true);
        let mut super_admin = contract::ToolCtx::new(cfg);
        super_admin.set_caller(Some(contract::CallerIdentity {
            user_id: "u_super_admin".into(),
            username: "root".into(),
            role: "super-admin".into(),
            can_mutate: true,
            tool_domain: None,
        }));
        super_admin.set_second_factor(true);
        super_admin.set_step_up(true);

        let props = uuid_id_props();
        assert!(
            props
                .iter()
                .any(|(t, p, _)| t == "systems.update.create" && p == "id"),
            "systems/{{id}}/update must take a UUID id: {props:?}"
        );
        let mut accepted = Vec::new();
        for ctx in [&owner_cli, &super_admin] {
            for (tool, prop, addressed) in &props {
                accepted.extend(non_ids_accepted(tool, prop, *addressed, ctx).await);
            }
        }
        assert!(
            accepted.is_empty(),
            "these tools did not refuse a non-id, naming the argument: {accepted:#?}"
        );
    })
    .await;
}
