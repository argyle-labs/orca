use std::sync::Arc;

use contract::config::{Config, DevMode};
use macro_runtime::tool_registry;

const DEV_TOOLS: [&str; 3] = ["code.search", "code.files", "web.search"];

fn names_in(mode: DevMode) -> Vec<&'static str> {
    tool_registry::tool_set(mode)
        .iter()
        .map(|t| t.name)
        .collect()
}

#[test]
fn dev_tools_register_only_in_dev_mode() {
    let on = names_in(DevMode::On);
    let off = names_in(DevMode::Off);
    for tool in DEV_TOOLS {
        assert!(on.contains(&tool), "{tool} missing in dev mode");
        assert!(!off.contains(&tool), "{tool} leaked outside dev mode");
    }
    assert_eq!(on.len().saturating_sub(off.len()), DEV_TOOLS.len());
}

#[test]
fn dev_tools_require_admin() {
    for entry in tool_registry::tool_set(DevMode::On) {
        if DEV_TOOLS.contains(&entry.name) {
            assert_eq!(
                (entry.make_erased)().required_role(),
                "admin",
                "{}",
                entry.name
            );
        }
    }
}

#[tokio::test]
async fn outside_dev_mode_a_dev_tool_is_unknown() -> anyhow::Result<()> {
    assert_eq!(tool_registry::surface_dev_mode(), DevMode::Off);
    assert!(tool_registry::withheld("code.search"));
    let dir = tempfile::tempdir()?;
    let ctx = contract::ToolCtx::new(Arc::new(Config::under(dir.path())));
    let args = contract::JsonAny(serde_json::to_value(crate::code_search::CodeSearchArgs {
        pattern: "x".into(),
        ..Default::default()
    })?);
    let err = (tool_registry::INVENTORY_DISPATCHER.dispatch)("code.search", args, &ctx)
        .await
        .err()
        .map(|e| e.to_string());
    assert_eq!(err.as_deref(), Some("unknown tool: code.search"));
    Ok(())
}
