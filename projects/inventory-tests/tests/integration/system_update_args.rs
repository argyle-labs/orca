use std::sync::Arc;

const SYSTEM: &str = "019f0000-0000-7000-8000-0000000000d1";

#[tokio::test]
async fn system_update_refuses_keys_it_does_not_know() {
    let mut ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
    ctx.set_owner_cli(true);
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
        args.insert("id".to_owned(), serde_json::json!(SYSTEM));
        args.insert(key.to_owned(), serde_json::Value::Bool(true));
        let err = dispatch::dispatch(
            "systems.update.create",
            serde_json::Value::Object(args),
            &ctx,
        )
        .await
        .expect_err("an unknown key must refuse the call, not change what it does");
        assert!(
            format!("{err:#}").contains(&format!("unknown field(s) `{key}`")),
            "{key}: {err:#}"
        );
    }
}
