#![expect(
    clippy::disallowed_types,
    reason = "dispatch takes and returns untyped JSON"
)]
use contract::CallerIdentity;

fn ctx(user_id: &str, role: &str) -> contract::ToolCtx {
    let cfg = std::sync::Arc::new(contract::config::Config::sandboxed());
    let mut ctx = contract::ToolCtx::new(cfg);
    ctx.set_caller(Some(CallerIdentity {
        user_id: user_id.into(),
        username: user_id.into(),
        role: role.into(),
        can_mutate: false,
        tool_domain: None,
    }));
    ctx
}

fn verbs() -> [(&'static str, serde_json::Value); 3] {
    [
        ("users.create", serde_json::json!({ "role": "read-only" })),
        ("users.list", serde_json::json!({})),
        (
            "users.delete",
            serde_json::json!({ "id": "019a0000-0000-7000-8000-000000000000" }),
        ),
    ]
}

fn assert_refused(err: &anyhow::Error, tool: &str) {
    let text = err.to_string().replace(tool, "");
    assert!(text.contains("permission denied (ref "), "{tool}: {err:#}");
    for role in ["admin", "read-only", "user"] {
        assert!(!text.contains(role), "{tool} refusal names a role: {text}");
    }
}

#[tokio::test]
async fn non_admins_are_refused_every_invite_verb() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, async {
        for role in ["user", "read-only"] {
            for (tool, args) in verbs() {
                let err = dispatch::dispatch(tool, args, &ctx("u_probe", role))
                    .await
                    .expect_err(tool);
                assert_refused(&err, tool);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn an_invited_user_holds_exactly_the_invite_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path)
        .unwrap()
        .execute(
            "INSERT INTO users (id, username, username_lower, password_hash, role, created_at, password_updated_at, updated_at)
             VALUES ('u_admin', 'u_admin', 'u_admin', 'h', 'admin', 't', 't', 't')",
            [],
        )
        .unwrap();
    let (created, listed) = db::with_db_path(path.clone(), async {
        let admin = ctx("u_admin", "admin");
        let created = dispatch::dispatch(
            "users.create",
            serde_json::json!({ "role": "read-only", "note": "for jo" }),
            &admin,
        )
        .await
        .expect("create");
        let listed = dispatch::dispatch("users.list", serde_json::json!({}), &admin)
            .await
            .expect("list");
        (created, listed)
    })
    .await;

    let link = created["value"]["invite"]["link"].as_str().unwrap();
    let token = link.split("#invite=").nth(1).unwrap().to_owned();
    assert!(token.len() >= 64, "{link}");
    assert_eq!(created["value"]["role"], "read-only");
    assert_eq!(created["value"]["state"], "invited");
    let listed_text = listed.to_string();
    assert!(!listed_text.contains(&token), "list leaked the token");
    assert!(!listed_text.contains(&auth::invites::token_hash(&token)));
    let invited = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["state"] == "invited")
        .unwrap();
    assert_eq!(invited["role"], "read-only");
    assert_eq!(invited["invite"]["note"], "for jo");

    db::open_unencrypted(&path).unwrap();
    let redeemed = db::with_thread_db_path(&path, || {
        auth::invites::redeem(&token, "jo", utils::time::now_millis_since_epoch())
    })
    .unwrap();
    assert_eq!(redeemed.user.role, "read-only");

    let err = db::with_db_path(path, async {
        dispatch::dispatch(
            "users.list",
            serde_json::json!({}),
            &ctx(&redeemed.user.id, &redeemed.user.role),
        )
        .await
        .expect_err("neighbouring admin verb")
    })
    .await;
    assert_refused(&err, "users.list");
}

#[tokio::test]
async fn unknown_and_outranking_roles_are_refused_at_create() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, async {
        let admin = ctx("u_admin", "admin");
        for role in ["root", "super-admin", "member"] {
            dispatch::dispatch("users.create", serde_json::json!({ "role": role }), &admin)
                .await
                .expect_err(role);
        }
    })
    .await;
}
