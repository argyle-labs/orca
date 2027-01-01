use crate::support::caller_ctx as ctx;

#[tokio::test]
async fn every_step_up_verb_and_action_is_refused_without_a_fresh_step_up() {
    let gated: Vec<Box<dyn dispatch::ErasedTool>> = inventory::iter::<dispatch::ToolRegistration>
        .into_iter()
        .map(|registration| (registration.make_erased)())
        .filter(|tool| tool.requires_step_up())
        .collect();
    assert!(!gated.is_empty(), "no tool declares a step-up");
    let mut caller = ctx("super-admin", true);
    caller.set_step_up(false);
    for tool in gated {
        let err = tool
            .run_json(serde_json::json!({}), &caller)
            .await
            .expect_err(tool.name());
        assert!(
            err.to_string().contains("permission denied"),
            "{}: {err:#}",
            tool.name()
        );
    }
}
