use crate::support::caller_ctx as ctx;

const PROBE: &str = "orca-gate-probe";

async fn planned(tool: &str, args: serde_json::Value, caller: &contract::ToolCtx) {
    let out = dispatch::dispatch(tool, args, caller).await.expect(tool);
    assert_eq!(out["kind"], serde_json::json!("plan"), "{tool}: {out}");
}

#[tokio::test]
async fn super_admin_without_a_second_factor_passes_the_gate() {
    let owner = ctx("super-admin", false);
    planned(
        "secrets.create",
        serde_json::json!({ "id": PROBE, "value": "v", "dryRun": true }),
        &owner,
    )
    .await;
    dispatch::dispatch(
        "secrets.create",
        serde_json::json!({ "id": PROBE, "value": "v" }),
        &owner,
    )
    .await
    .expect("create");
    planned(
        "secrets.patch",
        serde_json::json!({ "id": PROBE, "value": "w", "dryRun": true }),
        &owner,
    )
    .await;
    planned(
        "secrets.delete",
        serde_json::json!({ "id": PROBE, "dryRun": true }),
        &owner,
    )
    .await;
}

#[tokio::test]
async fn admin_is_forbidden_on_secret_writes() {
    for tool in ["secrets.create", "secrets.patch", "secrets.delete"] {
        let err = dispatch::dispatch(
            tool,
            serde_json::json!({ "id": PROBE, "value": "v", "dryRun": true }),
            &ctx("admin", true),
        )
        .await
        .expect_err("admin");
        assert!(
            err.to_string().contains("permission denied (ref "),
            "{tool}: {err:#}"
        );
    }
}

#[tokio::test]
async fn super_admin_with_a_second_factor_passes_the_gate() {
    planned(
        "secrets.create",
        serde_json::json!({ "id": PROBE, "value": "v", "dryRun": true }),
        &ctx("super-admin", true),
    )
    .await;
}
