use std::sync::Arc;

#[tokio::test]
async fn system_update_refuses_keys_it_does_not_know() {
    let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
    for key in [
        "osPackages",
        "refreshHost",
        "clearDevSource",
        "listChannels",
        "breakLock",
        "daemonsOnly",
        "includeEdge",
        "prerelease",
        "notAField",
    ] {
        let mut args = serde_json::Map::new();
        args.insert(key.to_owned(), serde_json::Value::Bool(true));
        let err = dispatch::dispatch("system.update", serde_json::Value::Object(args), &ctx)
            .await
            .expect_err("an unknown key must refuse the call, not change what it does");
        assert!(
            format!("{err:#}").contains(&format!("unknown field(s) `{key}`")),
            "{key}: {err:#}"
        );
    }
}

#[tokio::test]
async fn system_update_accepts_id_addressed_and_fleet_leg_args() {
    let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
    for args in [
        serde_json::json!({ "id": "hemlock", "dryRun": true }),
        serde_json::json!({ "self_only": true, "dry_run_leg": true, "dryRun": true }),
        serde_json::json!({ "selfOnly": true, "dryRunLeg": true, "dryRun": true }),
    ] {
        if let Err(err) = dispatch::dispatch("system.update", args.clone(), &ctx).await {
            assert!(
                !format!("{err:#}").contains("unknown field(s)"),
                "{args}: {err:#}"
            );
        }
    }
}
