use crate::support::caller_ctx as ctx;

const PROBE: &str = "orca-gate-probe";
const UNKNOWN_ID: &str = "0190c5a8-0000-7000-8000-000000000001";

#[derive::orca_struct(deserialize_only, no_schema)]
struct Outcome {
    kind: String,
}

async fn planned(
    tool: &str,
    args: impl serde::Serialize,
    caller: &contract::ToolCtx,
) -> anyhow::Result<()> {
    let out = dispatch::dispatch(tool, serde_json::to_value(args)?, caller).await?;
    let outcome: Outcome = serde_json::from_value(out)?;
    assert_eq!(outcome.kind, "plan", "{tool}");
    Ok(())
}

#[tokio::test]
async fn super_admin_without_a_second_factor_passes_the_gate() -> anyhow::Result<()> {
    let owner = ctx("super-admin", false);
    planned(
        "secrets.create",
        serde_json::json!({ "name": PROBE, "value": "v", "dryRun": true }),
        &owner,
    )
    .await?;
    dispatch::dispatch(
        "secrets.create",
        serde_json::json!({ "name": PROBE, "value": "v" }),
        &owner,
    )
    .await?;
    let id = auth::secrets::id_named(PROBE)?.into_string();
    planned(
        "secrets.patch",
        serde_json::json!({ "id": id, "value": "w", "dryRun": true }),
        &owner,
    )
    .await?;
    planned(
        "secrets.delete",
        serde_json::json!({ "id": id, "dryRun": true }),
        &owner,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn admin_is_forbidden_on_secret_writes() {
    for tool in ["secrets.create", "secrets.patch", "secrets.delete"] {
        let err = dispatch::dispatch(
            tool,
            serde_json::json!({ "id": UNKNOWN_ID, "value": "v", "dryRun": true }),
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
async fn super_admin_with_a_second_factor_passes_the_gate() -> anyhow::Result<()> {
    planned(
        "secrets.create",
        serde_json::json!({ "name": PROBE, "value": "v", "dryRun": true }),
        &ctx("super-admin", true),
    )
    .await
}
