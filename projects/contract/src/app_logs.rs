use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Where one app writes its own log files, and how verbose it runs.")]
pub struct AppLogSource {
    #[schemars(description = "App name as the provider spells it, e.g. `bazarr`.")]
    pub app: String,
    #[schemars(description = "Absolute host paths of the app's log files or log directories.")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The log level the app runs at now, e.g. `debug`.")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The level the provider sets when asked to lower verbosity, e.g. `info`."
    )]
    pub quiet_level: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One app's log source, tagged with the provider that declared it.")]
pub struct DeclaredAppLog {
    pub provider: String,
    pub source: AppLogSource,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Set one app's log level.")]
pub struct AppLogLevelArgs {
    pub app: String,
    pub level: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Result of setting an app's log level.")]
pub struct AppLogLevelOutcome {
    pub app: String,
    pub level: String,
    pub ok: bool,
    pub message: String,
}

pub trait AppLogProvider: Send + Sync {
    fn name(&self) -> &str;

    fn sources(&self) -> BoxFuture<'_, Result<Vec<AppLogSource>>>;

    fn set_level(&self, args: AppLogLevelArgs) -> BoxFuture<'_, Result<AppLogLevelOutcome>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn AppLogProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn AppLogProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn AppLogProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn sources() -> Vec<DeclaredAppLog> {
    let mut out = Vec::new();
    for p in providers() {
        match p.sources().await {
            Ok(list) => out.extend(list.into_iter().map(|source| DeclaredAppLog {
                provider: p.name().to_owned(),
                source,
            })),
            Err(e) => tracing::debug!("app_logs '{}' sources: {e:#}", p.name()),
        }
    }
    out
}

pub async fn set_level(provider: &str, args: AppLogLevelArgs) -> Result<AppLogLevelOutcome> {
    let p = providers()
        .into_iter()
        .find(|p| p.name() == provider)
        .ok_or_else(|| anyhow::anyhow!("no app_logs provider named '{provider}'"))?;
    p.set_level(args).await
}

pub const SOURCES_OP: &str = "sources";
pub const SET_LEVEL_OP: &str = "set_level";

pub async fn dispatch_op(
    provider: &dyn AppLogProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        SOURCES_OP => encode_reply(&provider.sources().await.map_err(op_failed)?),
        SET_LEVEL_OP => {
            let out = provider
                .set_level(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        other => Err(op_error(format!("unknown app_logs op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: crate::ups::InvokeThunk) -> Result<()> {
    register_provider(Arc::new(AppLogProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct AppLogProxy {
    name: String,
    invoke: crate::ups::InvokeThunk,
}

#[cfg(feature = "in-process")]
impl AppLogProxy {
    fn call<T: for<'de> Deserialize<'de>>(
        &self,
        op: &'static str,
        args: JsonRpcValue,
    ) -> BoxFuture<'_, Result<T>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        Box::pin(async move {
            let call = crate::invocation_scope::capture("app_logs", &name);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow::anyhow!("app_logs '{name}' {op} task panicked: {e}"))?
                .map_err(|e| {
                    anyhow::anyhow!(
                        "app_logs '{name}' {op} failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("app_logs '{name}' {op} returned invalid JSON: {e}"))
        })
    }
}

#[cfg(feature = "in-process")]
impl AppLogProvider for AppLogProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn sources(&self) -> BoxFuture<'_, Result<Vec<AppLogSource>>> {
        self.call(SOURCES_OP, serde_json::json!({}))
    }

    fn set_level(&self, args: AppLogLevelArgs) -> BoxFuture<'_, Result<AppLogLevelOutcome>> {
        let args = serde_json::to_value(&args).unwrap_or_else(|_| serde_json::json!({}));
        self.call(SET_LEVEL_OP, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeArr;

    impl AppLogProvider for FakeArr {
        fn name(&self) -> &'static str {
            "app-logs-test"
        }
        fn sources(&self) -> BoxFuture<'_, Result<Vec<AppLogSource>>> {
            Box::pin(async {
                Ok(vec![AppLogSource {
                    app: "bazarr".into(),
                    paths: vec!["/srv/bazarr/log".into()],
                    level: Some("debug".into()),
                    quiet_level: Some("info".into()),
                }])
            })
        }
        fn set_level(&self, args: AppLogLevelArgs) -> BoxFuture<'_, Result<AppLogLevelOutcome>> {
            Box::pin(async move {
                Ok(AppLogLevelOutcome {
                    app: args.app,
                    level: args.level,
                    ok: true,
                    message: "set".into(),
                })
            })
        }
    }

    #[tokio::test]
    async fn sources_are_tagged_with_their_provider_and_levels_route() {
        register_provider(Arc::new(FakeArr));
        let found = sources().await;
        assert!(
            found
                .iter()
                .any(|d| d.provider == "app-logs-test" && d.source.app == "bazarr")
        );
        let out = set_level(
            "app-logs-test",
            AppLogLevelArgs {
                app: "bazarr".into(),
                level: "info".into(),
            },
        )
        .await
        .unwrap();
        assert!(out.ok);
        assert!(set_level("nope", out_args()).await.is_err());
        assert!(deregister_provider("app-logs-test"));
    }

    fn out_args() -> AppLogLevelArgs {
        AppLogLevelArgs {
            app: "x".into(),
            level: "info".into(),
        }
    }
}
