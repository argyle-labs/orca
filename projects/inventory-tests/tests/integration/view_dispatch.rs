#![expect(
    clippy::disallowed_types,
    reason = "dispatch takes and returns untyped JSON"
)]
use contract::CallerIdentity;

const ID: &str = "019a0000-0000-7000-8000-000000000000";

fn admin() -> contract::ToolCtx {
    let cfg = std::sync::Arc::new(contract::config::Config::sandboxed());
    let mut ctx = contract::ToolCtx::new(cfg);
    let caller = CallerIdentity {
        user_id: ID.into(),
        username: "admin".into(),
        role: "admin".into(),
        can_mutate: true,
    };
    ctx.set_verified_caller(Some(caller.clone()));
    ctx.set_caller(Some(caller));
    ctx.set_in_person(true);
    ctx
}

fn views() -> Vec<(&'static str, serde_json::Value)> {
    let none = serde_json::json!({});
    vec![
        ("home.view", none.clone()),
        ("account.credential.overview", none.clone()),
        ("nav.view", none.clone()),
        ("nav.search", serde_json::json!({ "query": "st" })),
        ("topology.view", none.clone()),
        ("topology.node", serde_json::json!({ "nodeId": ID })),
        ("workload.overview", none.clone()),
        ("workload.view", serde_json::json!({ "workloadId": ID })),
        ("backup.overview", none.clone()),
        ("account.overview", none.clone()),
        ("media.overview", none.clone()),
        ("notify.overview", none.clone()),
        ("secret.overview", none.clone()),
        ("plugin.overview", none.clone()),
        ("plugin.view", serde_json::json!({ "name": "nothing-here" })),
        ("change.overview", none.clone()),
        ("rollout.overview", none.clone()),
        ("acquire.overview", none.clone()),
        ("storage.overview", none.clone()),
        ("storage.disk.overview", none.clone()),
        ("storage.mount.overview", none.clone()),
        ("storage.mount.view", serde_json::json!({ "mountId": ID })),
        ("storage.replication.overview", none.clone()),
        ("route.overview", none.clone()),
        ("route.view", serde_json::json!({ "entityId": ID })),
        ("service.overview", none),
        ("service.view", serde_json::json!({ "serviceId": ID })),
        ("log.view", serde_json::json!({ "subjectId": ID })),
        ("action.plan", serde_json::json!({ "offerId": ID })),
        (
            "setting.plan",
            serde_json::json!({ "name": "nothing.here", "value": "x" }),
        ),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Page,
    NotFound,
    NotBuilt,
    Warming,
}

fn answer(out: &anyhow::Result<serde_json::Value>) -> Option<Answer> {
    let Err(e) = out else {
        return Some(Answer::Page);
    };
    let oe = e.downcast_ref::<contract::OrcaError>()?;
    match (oe.kind, oe.code.as_deref()) {
        (contract::ErrorKind::NotFound, _) => Some(Answer::NotFound),
        (contract::ErrorKind::Unavailable, Some("view.not_implemented")) => Some(Answer::NotBuilt),
        (contract::ErrorKind::Unavailable, Some("cache.warming")) => Some(Answer::Warming),
        _ => None,
    }
}

fn expected(verb: &str) -> &'static [Answer] {
    match verb {
        "topology.view" | "topology.node" | "workload.overview" | "workload.view" => {
            &[Answer::Page, Answer::NotFound, Answer::Warming]
        }
        "acquire.overview" => &[Answer::NotBuilt],
        "plugin.view" | "storage.mount.view" | "route.view" | "service.view" | "log.view"
        | "action.plan" | "setting.plan" => &[Answer::NotFound],
        _ => &[Answer::Page],
    }
}

#[tokio::test]
async fn every_view_answers_through_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    dispatch::init().unwrap();
    system::host_identity::init(dir.path()).unwrap();
    db::with_db_path(path, async {
        let ctx = admin();
        for (verb, args) in views() {
            let out = dispatch::dispatch(verb, args, &ctx).await;
            let got = answer(&out);
            assert!(
                got.is_some_and(|a| expected(verb).contains(&a)),
                "{verb} answered {out:?}"
            );
        }
    })
    .await;
}
