#[test]
fn secrets_run_and_inject_are_cli_only() {
    let tools: Vec<&str> = inventory::iter::<dispatch::ToolRegistration>
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(!tools.contains(&"secrets.inject"));
    assert!(!tool_registry::resource::is_resource_tool("secrets.inject"));
    assert!(!tools.contains(&"secrets.run"));
    assert!(!tool_registry::resource::is_resource_tool("secrets.run"));
}
