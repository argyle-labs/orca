use auth as _;

#[test]
fn secrets_run_is_cli_only_while_inject_is_a_tool() {
    let tools: Vec<&str> = inventory::iter::<dispatch::ToolRegistration>
        .into_iter()
        .map(|t| t.name)
        .collect();
    let openapi: Vec<&str> = inventory::iter::<dispatch::openapi::OpenApiToolRegistration>
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(tools.contains(&"secrets.inject"));
    assert!(!tools.contains(&"secrets.run"));
    assert!(!openapi.contains(&"secrets.run"));
}
