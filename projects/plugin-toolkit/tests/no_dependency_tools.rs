use plugin_proto::ToolDef;
use plugin_toolkit::dispatch::tool_manifest_json;

#[test]
fn no_toolkit_dependency_registers_a_tool() {
    let linked: Vec<ToolDef> = serde_json::from_str(&tool_manifest_json()).unwrap();
    let names: Vec<String> = linked.into_iter().map(|d| d.name).collect();
    assert!(names.is_empty(), "{names:?}");
}
