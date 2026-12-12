use std::sync::{Arc, Mutex};

use contract::{CallerIdentity, RemoteExec};
use system::service_instance::{EndpointRow, endpoint_db};

const HERE: &str = "sys-here";
const ALLOWS: &str = "sys-allows";
const REFUSES: &str = "sys-refuses";

struct OriginsExec {
    calls: Mutex<Vec<(String, String, bool)>>,
}

#[async_trait::async_trait]
impl RemoteExec for OriginsExec {
    #[expect(clippy::disallowed_types, reason = "RemoteExec carries wire JSON")]
    async fn exec(
        &self,
        peer: &str,
        tool: &str,
        args: serde_json::Value,
        _caller: Option<CallerIdentity>,
        _cid: Option<String>,
    ) -> anyhow::Result<serde_json::Value> {
        let dry_run = args.get("dryRun") == Some(&serde_json::json!(true));
        self.calls
            .lock()
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .push((peer.into(), tool.into(), dry_run));
        if peer == REFUSES && tool == "service.instance.endpoint.delete" {
            anyhow::bail!("permission denied: requires role admin on {peer}");
        }
        Ok(serde_json::json!({
            "id": args.get("id"), "changed": true, "dryRun": dry_run, "endpoints": [],
        }))
    }
}

fn foreign_endpoint(instance_id: &str, origin: &str) -> anyhow::Result<String> {
    let id = utils::id::new();
    db::service_endpoints::upsert(
        &db::open_default()?,
        &db::service_endpoints::ServiceEndpointRow {
            id: id.clone(),
            instance_id: instance_id.into(),
            url: format!("https://{origin}.example"),
            protocol: "http".into(),
            tags: Vec::new(),
            label: None,
            origin_system_id: origin.into(),
        },
    )?;
    Ok(id)
}

#[tokio::test]
async fn an_origin_that_refuses_the_delete_stops_it_before_anything_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    let exec = Arc::new(OriginsExec {
        calls: Mutex::new(Vec::new()),
    });
    let mut ctx =
        contract::ToolCtx::new(Arc::new(contract::config::Config::load().expect("config")));
    let svc: Arc<dyn RemoteExec> = Arc::<OriginsExec>::clone(&exec);
    ctx.register_service(svc);

    db::with_db_path(path, async {
        let conn = db::open_default().unwrap();
        db::settings::set(&conn, db::config_store::LOCAL_SYSTEM_ID_SETTING, HERE).unwrap();
        endpoint_db::insert(&EndpointRow {
            name: "ollama/main".into(),
            host: String::new(),
            runtime: String::new(),
            method: String::new(),
            routes: plugin_toolkit::route::Routes::default(),
            enabled: true,
        })
        .unwrap();
        let (instance_id, _) = endpoint_db::find_key("ollama/main").unwrap().unwrap();
        let endpoints = [
            foreign_endpoint(&instance_id, ALLOWS).unwrap(),
            foreign_endpoint(&instance_id, REFUSES).unwrap(),
        ];

        let err = dispatch::dispatch(
            "service.instance.delete",
            serde_json::json!({ "name": "ollama/main" }),
            &ctx,
        )
        .await
        .expect_err("an origin refused the delete");

        let text = format!("{err:#}");
        assert!(
            text.contains("the delete was refused; nothing was deleted (ref "),
            "{text}"
        );
        for leak in [REFUSES, ALLOWS, instance_id.as_str(), "role", "admin"] {
            assert!(!text.contains(leak), "{leak} leaked: {text}");
        }
        let calls = exec.calls.lock().unwrap().clone();
        assert!(
            calls.iter().all(|(_, _, dry_run)| *dry_run),
            "a delete was applied before every origin allowed it: {calls:?}"
        );
        for id in &endpoints {
            assert!(db::service_endpoints::get(&conn, id).unwrap().is_some());
        }
        assert!(endpoint_db::find_key("ollama/main").unwrap().is_some());
    })
    .await;
}

#[tokio::test]
async fn a_wire_preview_flag_is_rejected_rather_than_turning_the_delete_into_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::load().expect("config")));

    db::with_db_path(path, async {
        let conn = db::open_default().unwrap();
        db::settings::set(&conn, db::config_store::LOCAL_SYSTEM_ID_SETTING, HERE).unwrap();
        endpoint_db::insert(&EndpointRow {
            name: "ollama/main".into(),
            host: String::new(),
            runtime: String::new(),
            method: String::new(),
            routes: plugin_toolkit::route::Routes::default(),
            enabled: true,
        })
        .unwrap();
        let (instance_id, _) = endpoint_db::find_key("ollama/main").unwrap().unwrap();
        let id = foreign_endpoint(&instance_id, HERE).unwrap();

        let err = dispatch::dispatch(
            "service.instance.endpoint.delete",
            serde_json::json!({ "id": id, "preview": true }),
            &ctx,
        )
        .await
        .expect_err("preview is not a field of the delete");

        assert!(
            format!("{err:#}").contains("unknown field(s) `preview`"),
            "{err:#}"
        );
        assert!(db::service_endpoints::get(&conn, &id).unwrap().is_some());
    })
    .await;
}
