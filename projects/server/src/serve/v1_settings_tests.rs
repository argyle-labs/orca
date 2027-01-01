use std::sync::Arc;
use utils::mime::ContentType;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use contract::ToolCtx;
use contract::api::{Mutation, Singleton};
use contract::channel::Channel;
use contract::config::Config;
use contract::resource::{Method, ResourceDecl};
use rollout::settings::Settings;
use tool_registry::cli::{DaemonEndpoint, exec_gated, parse_op_args};
use tool_registry::resource::{DeleteTool, GetTool, PatchTool, cli_op, openapi, rest_routes};
use tower::ServiceExt as _;
use utils::json::JsonRpcValue;

use crate::mcp::{FederatedTools, RpcCaller, RpcContext, build_tool_ctx, handle_jsonrpc};

struct Channels {
    ctx: ToolCtx,
    pool: ::mcp::client::McpPool,
}

impl Channels {
    fn new() -> Self {
        ::model::ensure_crypto_provider();
        let config = Config::sandboxed();
        let pool = ::mcp::client::McpPool::new_with_db(config.db_path.clone(), &config.env);
        let mut ctx = build_tool_ctx(Arc::new(config));
        ctx.set_owner_cli(true);
        ctx.register_service(DaemonEndpoint::at("http://127.0.0.1:1"));
        Self { ctx, pool }
    }

    async fn rest(&self, method: &str, uri: &str, body: &str) -> (StatusCode, Vec<u8>) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(axum::http::header::CONTENT_TYPE, ContentType::Json.as_str())
            .body(Body::from(body.to_owned()))
            .unwrap();
        let response = dispatch::v1::router(
            Arc::new(self.ctx.clone()),
            super::watch_upgrade,
            super::middleware::reauthenticate,
        )
        .unwrap()
        .oneshot(request)
        .await
        .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, bytes.to_vec())
    }

    async fn mcp(&self, name: &str, arguments: JsonRpcValue) -> JsonRpcValue {
        let request = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        });
        let reply = handle_jsonrpc(
            &request,
            &RpcContext {
                tool_ctx: &self.ctx,
                pool: &self.pool,
            },
            &mut FederatedTools::default(),
            RpcCaller {
                in_daemon: true,
                role: Some("admin"),
                can_mutate: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    async fn cli<T>(&self, argv: &[&str]) -> T::Output
    where
        T: tool_registry::resource::ResourceTool,
        T::Args: clap::Args + clap::FromArgMatches,
    {
        let matches = (cli_op::<T>().build)().try_get_matches_from(argv).unwrap();
        let parsed = parse_op_args::<T>(&matches).unwrap();
        let dry_run = matches
            .try_get_one::<bool>(contract::plan::DRY_RUN_FIELD)
            .ok()
            .flatten()
            .is_some_and(|set| *set);
        let out = exec_gated::<T>(&dispatch::DISPATCHER, parsed, dry_run, None, &self.ctx)
            .await
            .unwrap();
        serde_json::from_value(out).unwrap()
    }

    async fn rest_settings(&self) -> Settings {
        let (status, body) = self.rest("GET", "/v1/settings", "").await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&body).unwrap()
    }

    async fn mcp_settings(&self) -> Settings {
        serde_json::from_value(self.mcp("settings_get", serde_json::json!({})).await).unwrap()
    }

    async fn cli_settings(&self) -> Settings {
        self.cli::<GetTool<Settings>>(&["get"]).await
    }

    async fn every_channel_reads(&self) -> Settings {
        let rest = self.rest_settings().await;
        let mcp = self.mcp_settings().await;
        let cli = self.cli_settings().await;
        assert_eq!(json(&rest), json(&mcp));
        assert_eq!(json(&rest), json(&cli));
        rest
    }
}

fn json(settings: &Settings) -> String {
    serde_json::to_string(settings).unwrap()
}

fn applied(mutation: Mutation<Settings>) -> Settings {
    match mutation {
        Mutation::Applied { value } => value,
        Mutation::Plan { .. } | Mutation::Unknown => panic!("expected an applied mutation"),
    }
}

async fn in_isolated_db<F: Future<Output = ()>>(test: impl FnOnce() -> F) {
    let dir = tempfile::tempdir().unwrap();
    drop(system::host_identity::init(dir.path()));
    db::with_db_path(dir.path().join("orca.db"), test()).await;
}

#[tokio::test]
async fn settings_get_and_patch_agree_over_rest_mcp_and_cli() {
    in_isolated_db(|| async {
        let channels = Channels::new();
        assert_eq!(
            channels.every_channel_reads().await.channel,
            Channel::Stable
        );

        let (status, body) = channels
            .rest("PATCH", "/v1/settings", r#"{"timezone":"America/Chicago"}"#)
            .await;
        assert_eq!(status, StatusCode::OK);
        let rest = applied(serde_json::from_slice(&body).unwrap());
        assert_eq!(json(&rest), json(&channels.every_channel_reads().await));

        let mcp = applied(
            serde_json::from_value(
                channels
                    .mcp("settings_patch", serde_json::json!({ "channel": "beta" }))
                    .await,
            )
            .unwrap(),
        );
        assert_eq!(json(&mcp), json(&channels.every_channel_reads().await));

        let cli = applied(
            channels
                .cli::<PatchTool<Settings>>(&["patch", "--auto-update", "true"])
                .await,
        );
        let read = channels.every_channel_reads().await;
        assert_eq!(json(&cli), json(&read));
        assert_eq!(read.timezone, Some(contract::tz::Tz::AmericaChicago));
        assert_eq!(read.channel, Channel::Beta);
        assert!(read.auto_update);
    })
    .await;
}

#[tokio::test]
async fn dry_run_returns_a_plan_and_changes_nothing() {
    in_isolated_db(|| async {
        let channels = Channels::new();
        let before = channels.every_channel_reads().await;

        let (status, body) = channels
            .rest(
                "PATCH",
                "/v1/settings?dryRun=true",
                r#"{"timezone":"Europe/Oslo"}"#,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let Mutation::<Settings>::Plan { plan } = serde_json::from_slice(&body).unwrap() else {
            panic!("REST dryRun did not return a plan");
        };
        assert!(plan.detailed);
        assert_eq!(plan.changes.len(), 1);
        assert_eq!(plan.changes[0].target, "settings.timezone");

        let mcp: Mutation<Settings> = serde_json::from_value(
            channels
                .mcp(
                    "settings_patch",
                    serde_json::json!({ "timezone": "Europe/Oslo", "dryRun": true }),
                )
                .await,
        )
        .unwrap();
        assert!(matches!(mcp, Mutation::Plan { .. }));

        let cli = channels
            .cli::<PatchTool<Settings>>(&["patch", "--timezone", "Europe/Oslo", "--dry-run"])
            .await;
        assert!(matches!(cli, Mutation::Plan { .. }));

        assert_eq!(json(&before), json(&channels.every_channel_reads().await));
    })
    .await;
}

#[test]
fn the_spec_names_the_settings_schemas() {
    let spec = openapi();
    assert!(spec.has_operation("/v1/settings", "get"));
    assert!(spec.has_operation("/v1/settings", "patch"));
    for name in [
        "Settings",
        "Error",
        "Mutation_for_Settings",
        "PatchArgs_for_Singleton_and_SettingsChanges",
    ] {
        assert!(
            spec.components.schemas.contains_key(name),
            "missing schema {name}: {:?}",
            spec.components.schemas.keys().collect::<Vec<_>>()
        );
    }
    let ops = &spec.paths["/v1/settings"];
    let reply = serde_json::to_value(&ops["get"].responses["200"]).unwrap();
    assert_eq!(
        reply["content"][ContentType::Json.as_str()]["schema"]["$ref"],
        "#/components/schemas/Settings"
    );
    let settings = serde_json::to_value(&spec.components.schemas["Settings"]).unwrap();
    assert_eq!(
        settings["properties"]["timezone"][tool_registry::resource::SINCE_EXTENSION],
        "v1"
    );
}

#[test]
fn every_spec_field_is_recorded_in_the_since_baseline() {
    utils::build_info::set_version(env!("ORCA_VERSION"));
    let recorded = tool_registry::resource::recorded_since();
    let fields = tool_registry::resource::field_paths(&openapi());
    let missing: Vec<&String> = fields
        .keys()
        .filter(|path| !recorded.contains_key(*path))
        .collect();
    let mut by_type: std::collections::BTreeMap<&str, tool_registry::resource::SinceBaseline> =
        std::collections::BTreeMap::new();
    for (path, since) in recorded.iter().chain(&fields) {
        let owner = path.split('.').next().unwrap_or(path);
        by_type
            .entry(owner)
            .or_default()
            .entry(path.clone())
            .or_insert_with(|| since.clone());
    }
    let out = std::env::temp_dir().join("since");
    std::fs::create_dir_all(&out).expect("create the regenerated baseline dir");
    for (owner, entries) in &by_type {
        std::fs::write(
            out.join(format!("{owner}.json")),
            serde_json::to_string_pretty(entries).unwrap_or_default() + "\n",
        )
        .expect("write the regenerated baseline");
    }
    assert!(
        missing.is_empty(),
        "fields missing from projects/tool-registry/spec/since/: {missing:?}; copy the regenerated files from since/ in the temp dir"
    );
}

#[tokio::test]
async fn every_routed_v1_operation_is_in_the_spec() {
    in_isolated_db(|| async {
        let channels = Channels::new();
        let (status, body) = channels.rest("GET", "/v1/openapi.json", "").await;
        assert_eq!(status, StatusCode::OK);
        let served: JsonRpcValue = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            served,
            serde_json::to_value(dispatch::v1::document()).unwrap()
        );
        let declared: Vec<_> = dispatch::routes::entries()
            .filter(|entry| entry.mount.documented())
            .collect();
        assert!(!declared.is_empty());
        for entry in declared {
            assert!(
                served["paths"][entry.path][entry.method.as_str()].is_object(),
                "{} {} is declared but missing from /v1/openapi.json",
                entry.method.as_str(),
                entry.path
            );
        }
        let routes: Vec<_> = rest_routes().collect();
        assert!(!routes.is_empty());
        for route in routes {
            assert!(
                served["paths"][route.path][route.method.http().as_str()].is_object(),
                "{} {} is routed but missing from /v1/openapi.json",
                route.method.http().as_str(),
                route.path
            );
            let uri = route.path.replace("{id}", "x");
            let (status, body) = channels
                .rest(&route.method.http().as_str().to_uppercase(), &uri, "")
                .await;
            assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{uri}");
            if status == StatusCode::NOT_FOUND {
                let decoded_error = serde_json::from_slice::<contract::api::ApiError>(&body);
                assert!(decoded_error.is_ok(), "{uri} is not routed");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn an_unauthorized_watch_is_refused_before_any_upgrade() {
    in_isolated_db(|| async {
        let channels = Channels::new();
        let watched: Vec<_> = rest_routes()
            .filter(|route| {
                matches!(route.method, Method::List)
                    && tool_registry::resource::watch_route(route.path).is_some()
            })
            .collect();
        assert!(!watched.is_empty());
        for route in watched {
            let (status, _) = channels
                .rest("GET", &format!("{}?watch=true", route.path), "")
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{}", route.path);
        }
    })
    .await;
}

#[tokio::test]
async fn the_factory_rejects_a_method_the_resource_did_not_declare() {
    use contract::OrcaTool as _;
    assert!(Settings::require(Method::Get).is_ok());
    for method in [Method::List, Method::Create, Method::Delete] {
        assert!(Settings::require(method).is_err(), "{method:?}");
        assert!(!dispatch::tool_exists(Settings::TOOLS.of(method).name));
    }
    let ctx = Channels::new().ctx;
    let refused = DeleteTool::<Settings>::run(Singleton {}, &ctx)
        .await
        .unwrap_err();
    let oe = refused.downcast_ref::<contract::OrcaError>().unwrap();
    assert_eq!(oe.code.as_deref(), Some("method.undeclared"));
}
