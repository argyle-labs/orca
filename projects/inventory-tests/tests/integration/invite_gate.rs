#![expect(
    clippy::disallowed_types,
    reason = "dispatch takes and returns untyped JSON"
)]
use auth as _;
use contract::CallerIdentity;

fn ctx(user_id: &str, role: &str) -> anyhow::Result<contract::ToolCtx> {
    let cfg = std::sync::Arc::new(contract::config::Config::load()?);
    let mut ctx = contract::ToolCtx::new(cfg);
    ctx.set_caller(Some(CallerIdentity {
        user_id: user_id.into(),
        username: user_id.into(),
        role: role.into(),
        can_mutate: false,
    }));
    Ok(ctx)
}

fn verbs() -> [(&'static str, serde_json::Value); 3] {
    [
        (
            "auth.invite.create",
            serde_json::json!({ "grants": ["role:read-only"] }),
        ),
        ("auth.invite.list", serde_json::json!({})),
        (
            "auth.invite.delete",
            serde_json::json!({ "id": "019a0000-0000-7000-8000-000000000000" }),
        ),
    ]
}

fn assert_refused(err: &anyhow::Error, tool: &str) {
    let text = err.to_string();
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
                let err = dispatch::dispatch(tool, args, &ctx("u_probe", role).unwrap())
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
        let admin = ctx("u_admin", "admin").unwrap();
        let created = dispatch::dispatch(
            "auth.invite.create",
            serde_json::json!({ "grants": ["role:read-only"], "note": "for jo" }),
            &admin,
        )
        .await
        .expect("create");
        let listed = dispatch::dispatch("auth.invite.list", serde_json::json!({}), &admin)
            .await
            .expect("list");
        (created, listed)
    })
    .await;

    let link = created["link"].as_str().unwrap();
    let token = link.split("#invite=").nth(1).unwrap().to_owned();
    assert!(token.len() >= 64, "{link}");
    assert_eq!(created["grants"][0]["id"], "role:read-only");
    assert!(created["grants"][0]["preview"].as_str().is_some());
    let listed_text = listed.to_string();
    assert!(!listed_text.contains(&token), "list leaked the token");
    assert!(!listed_text.contains(&auth::invites::token_hash(&token)));
    assert_eq!(listed["invites"][0]["status"], "pending");
    assert_eq!(listed["invites"][0]["grants"][0]["id"], "role:read-only");

    let mut conn = db::open_unencrypted(&path).unwrap();
    let redeemed = auth::invites::redeem(
        &mut conn,
        &token,
        "jo",
        utils::time::now_millis_since_epoch(),
    )
    .unwrap();
    assert_eq!(redeemed.user.role, "read-only");

    let err = db::with_db_path(path, async {
        dispatch::dispatch(
            "auth.invite.list",
            serde_json::json!({}),
            &ctx(&redeemed.user.id, &redeemed.user.role).unwrap(),
        )
        .await
        .expect_err("neighbouring admin verb")
    })
    .await;
    assert_refused(&err, "auth.invite.list");
}

#[tokio::test]
async fn unknown_and_oversized_grants_are_refused_at_create() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, async {
        let admin = ctx("u_admin", "admin").unwrap();
        for grants in [
            serde_json::json!([]),
            serde_json::json!(["service:sonarr:request"]),
            serde_json::json!(["role:super-admin"]),
            serde_json::json!(["role:user", "role:admin"]),
        ] {
            dispatch::dispatch(
                "auth.invite.create",
                serde_json::json!({ "grants": grants }),
                &admin,
            )
            .await
            .expect_err(&grants.to_string());
        }
    })
    .await;
}
