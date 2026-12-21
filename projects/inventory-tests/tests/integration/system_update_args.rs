use std::sync::Arc;

#[tokio::test]
async fn system_update_refuses_keys_it_does_not_know() {
    let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::load().expect("config")));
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
