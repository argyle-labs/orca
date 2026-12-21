#![expect(
    clippy::disallowed_types,
    reason = "dispatch takes and returns untyped JSON"
)]
use auth as _;
use contract::CallerIdentity;

fn ctx(role: &str) -> anyhow::Result<contract::ToolCtx> {
    let cfg = std::sync::Arc::new(contract::config::Config::load()?);
    let mut ctx = contract::ToolCtx::new(cfg);
    ctx.set_caller(Some(CallerIdentity {
        user_id: "u_probe".into(),
        username: "u_probe".into(),
        role: role.into(),
        can_mutate: true,
    }));
    Ok(ctx)
}

const ID: &str = "019a0000-0000-7000-8000-000000000000";

const WRITE_VERBS: &[&str] = &[
    "account.create",
    "account.update",
    "account.delete",
    "account.rotate",
    "account.recover",
    "account.holder.create",
    "account.holder.delete",
];

const READ_VERBS: &[&str] = &[
    "account.list",
    "account.detail",
    "account.verify",
    "account.holder.list",
    "account.rotation.list",
];

fn args(tool: &str) -> serde_json::Value {
    match tool {
        "account.list" => serde_json::json!({}),
        "account.create" => serde_json::json!({
            "unitId": ID,
            "name": "api",
            "kind": "api_key",
            "provider": "probe",
            "secretRef": "probe",
        }),
        "account.holder.create" | "account.holder.delete" => serde_json::json!({
            "accountId": ID,
            "consumerUnitId": ID,
            "provider": "probe",
            "setting": "key",
        }),
        "account.holder.list" | "account.rotation.list" => serde_json::json!({ "accountId": ID }),
        _ => serde_json::json!({ "id": ID }),
    }
}

fn with_dry_run(mut args: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = args.as_object_mut() {
        obj.insert("dryRun".to_owned(), serde_json::Value::Bool(true));
    }
    args
}

fn assert_refused(err: &anyhow::Error, tool: &str) {
    let text = err.to_string();
    assert!(text.contains("permission denied (ref "), "{tool}: {err:#}");
    for named in ["admin", "read-only", "user"] {
        assert!(!text.contains(named), "{tool} refusal names a role: {text}");
    }
}

#[tokio::test]
async fn only_super_admins_reach_account_writes_and_their_dry_runs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, async {
        let write_calls = ["admin", "user", "read-only"].into_iter().flat_map(|role| {
            WRITE_VERBS.iter().flat_map(move |tool| {
                [args(tool), with_dry_run(args(tool))].map(|call| (role, *tool, call))
            })
        });
        for (role, tool, call) in write_calls {
            let err = dispatch::dispatch(tool, call, &ctx(role).unwrap())
                .await
                .expect_err(tool);
            assert_refused(&err, tool);
        }
        for role in ["user", "read-only"] {
            for tool in READ_VERBS {
                let err = dispatch::dispatch(tool, args(tool), &ctx(role).unwrap())
                    .await
                    .expect_err(tool);
                assert_refused(&err, tool);
            }
        }
    })
    .await;
}

#[test]
fn account_writes_are_local_only_and_reads_are_admin() {
    let local_only = dispatch::local_only_names();
    for tool in WRITE_VERBS {
        assert!(
            local_only.contains(tool),
            "{tool} is reachable over mesh/exec"
        );
        assert_eq!(dispatch::required_role(tool), Some("super-admin"), "{tool}");
    }
    for tool in READ_VERBS {
        assert_eq!(dispatch::required_role(tool), Some("admin"), "{tool}");
    }
}

#[test]
fn rotate_neutralizes_forwarded_dry_runs() {
    assert!(dispatch::dry_run_neutralized_names().contains(&"account.rotate"));
}
