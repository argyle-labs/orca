const TOOL: &str = "systems.patch";

use crate::support::caller_ctx as ctx;

fn demote() -> anyhow::Result<utils::json::JsonRpcValue> {
    let dir = tempfile::tempdir()?;
    system::host_identity::init(dir.path())?;
    Ok(serde_json::json!({
        "id": "019f0000-0000-7000-8000-0000000000d2",
        "tier": "insecure",
        "dryRun": true
    }))
}

#[tokio::test]
async fn super_admin_without_a_second_factor_passes_the_gate() {
    let out = dispatch::dispatch(
        TOOL,
        demote().expect("the patch"),
        &ctx("super-admin", false),
    )
    .await
    .expect("plan");
    assert_eq!(out["kind"], serde_json::json!("plan"), "{out}");
}

#[tokio::test]
async fn admin_is_forbidden() {
    let err = dispatch::dispatch(TOOL, demote().expect("the patch"), &ctx("admin", true))
        .await
        .expect_err("admin");
    assert!(
        err.to_string().contains("permission denied (ref "),
        "{err:#}"
    );
}

#[tokio::test]
async fn owner_cli_passes_without_a_second_factor() {
    let mut ctx = ctx("super-admin", false);
    ctx.set_owner_cli(true);
    let out = dispatch::dispatch(TOOL, demote().expect("the patch"), &ctx)
        .await
        .expect("plan");
    assert_eq!(out["kind"], serde_json::json!("plan"), "{out}");
}

#[tokio::test]
async fn super_admin_with_a_second_factor_passes_the_gate() {
    let out = dispatch::dispatch(
        TOOL,
        demote().expect("the patch"),
        &ctx("super-admin", true),
    )
    .await
    .expect("plan");
    assert_eq!(out["kind"], serde_json::json!("plan"), "{out}");
}
