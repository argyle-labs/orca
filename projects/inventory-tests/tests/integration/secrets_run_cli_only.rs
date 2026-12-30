#[test]
fn secrets_run_and_inject_are_cli_only() {
    let tools: Vec<&str> = inventory::iter::<dispatch::ToolRegistration>
        .into_iter()
        .map(|t| t.name)
        .collect();
    let openapi: Vec<&str> = inventory::iter::<dispatch::openapi::OpenApiToolRegistration>
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(!tools.contains(&"secrets.inject"));
    assert!(!openapi.contains(&"secrets.inject"));
    assert!(!tools.contains(&"secrets.run"));
    assert!(!openapi.contains(&"secrets.run"));
}
