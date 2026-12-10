#![allow(
    clippy::disallowed_types,
    reason = "dispatch takes and returns untyped JSON"
)]
use auth as _;
use contract::CallerIdentity;

fn ctx(role: &str) -> contract::ToolCtx {
    let cfg = std::sync::Arc::new(contract::config::Config::load().expect("config"));
    let mut ctx = contract::ToolCtx::new(cfg);
    ctx.set_caller(Some(CallerIdentity {
        user_id: "u_probe".into(),
        username: "u_probe".into(),
        role: role.into(),
        can_mutate: true,
    }));
    ctx
}

const ID: &str = "019a0000-0000-7000-8000-000000000000";

fn verbs() -> Vec<(&'static str, serde_json::Value)> {
    let create = serde_json::json!({
        "unitId": ID,
        "name": "api",
        "kind": "api_key",
        "provider": "probe",
        "secretRef": "probe",
    });
    let by_id = serde_json::json!({ "id": ID });
    let mut out = vec![
        ("account.list", serde_json::json!({})),
        ("account.detail", by_id.clone()),
        ("account.verify", by_id.clone()),
    ];
    for (tool, args) in [
        ("account.create", create),
        ("account.update", by_id.clone()),
        ("account.delete", by_id.clone()),
        ("account.rotate", by_id),
    ] {
        out.push((tool, args.clone()));
        let mut dry = args;
        dry["dryRun"] = serde_json::json!(true);
        out.push((tool, dry));
    }
    out
}

#[tokio::test]
async fn non_admins_are_refused_every_account_verb_and_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, async {
        for role in ["user", "read-only"] {
            for (tool, args) in verbs() {
                let err = dispatch::dispatch(tool, args.clone(), &ctx(role))
                    .await
                    .expect_err(tool);
                let text = err.to_string();
                assert!(
                    text.contains("permission denied (ref "),
                    "{tool} {args}: {err:#}"
                );
                for named in ["admin", "read-only", "user"] {
                    assert!(!text.contains(named), "{tool} refusal names a role: {text}");
                }
            }
        }
    })
    .await;
}
