use std::sync::{Arc, LazyLock, PoisonError, RwLock};
#[cfg(feature = "in-process")]
use utils::json::JsonRpcValue;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Severity ladder for an ingested notification. Matches the store's ladder (`info < warn < error < critical`); the `system` reconcile maps across."
)]
pub enum Severity {
    Info,
    Warn,
    Error,
    Critical,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A remediation link carried by an ingested notification. All fields optional; an all-`None` link means \"no fix\". Maps onto the store's `Fix`."
)]
pub struct FixLink {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "External page that documents or performs the fix.")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Diagnostics provider that owns an in-orca repair (pairs with `repair_id`)."
    )]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "`RepairSpec` id to invoke via `diagnostics.repair`.")]
    pub repair_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Canonical unit coordinate the fix acts on (pairs with `action`).")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Action verb to run against `unit`.")]
    pub action: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One notification pulled from an external source by [`NotificationSource::poll`]."
)]
pub struct Ingested {
    #[schemars(
        description = "The source's own id for this notification — the handle passed back to [`NotificationSource::dismiss_at_source`]. Also the per-source dedup key."
    )]
    pub source_ref: String,
    pub severity: Severity,
    #[serde(default)]
    #[schemars(
        description = "Whether the user can act on it (drives audience + surfaces the fix link)."
    )]
    pub actionable: bool,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<FixLink>,
}

pub trait NotificationSource: Send + Sync {
    fn name(&self) -> &str;

    fn poll(&self) -> BoxFuture<'_, Result<Vec<Ingested>>>;

    fn dismiss_at_source(&self, _source_ref: &str) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn supports_dismiss_at_source(&self) -> bool {
        true
    }
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn NotificationSource>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_source(source: Arc<dyn NotificationSource>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = source.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|s| s.name() == name) {
        *slot = source;
    } else {
        g.push(source);
    }
}

pub fn sources() -> Vec<Arc<dyn NotificationSource>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

#[must_use]
pub fn source(name: &str) -> Option<Arc<dyn NotificationSource>> {
    sources().into_iter().find(|s| s.name() == name)
}

pub fn deregister_source(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|s| s.name() != name);
    before != g.len()
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub const POLL_OP: &str = "poll";
pub const DISMISS_OP: &str = "dismiss_at_source";

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_source(Arc::new(SourceProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct SourceProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl NotificationSource for SourceProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn poll(&self) -> BoxFuture<'_, Result<Vec<Ingested>>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        Box::pin(async move {
            let call = crate::invocation_scope::capture("notification_source", &name);
            let out =
                tokio::task::spawn_blocking(move || invoke(POLL_OP, serde_json::json!({}), call))
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("notification_source '{name}' poll task panicked: {e}")
                    })?
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "notification_source '{name}' poll failed: {}",
                            crate::render_invoke_error(&e)
                        )
                    })?;
            serde_json::from_value(out).map_err(|e| {
                anyhow::anyhow!("notification_source '{name}' poll returned invalid JSON: {e}")
            })
        })
    }

    fn dismiss_at_source(&self, source_ref: &str) -> BoxFuture<'_, Result<()>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        let args = serde_json::json!({ "sourceRef": source_ref });
        Box::pin(async move {
            let call = crate::invocation_scope::capture("notification_source", &name);
            tokio::task::spawn_blocking(move || invoke(DISMISS_OP, args, call))
                .await
                .map_err(|e| {
                    anyhow::anyhow!("notification_source '{name}' dismiss task panicked: {e}")
                })?
                .map_err(|e| {
                    anyhow::anyhow!(
                        "notification_source '{name}' dismiss_at_source failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingested_round_trips_camel_case_and_skips_absent_optionals() {
        let ing = Ingested {
            source_ref: "42".into(),
            severity: Severity::Error,
            actionable: true,
            title: "array degraded".into(),
            body: None,
            fix: None,
        };
        let v = serde_json::to_value(&ing).unwrap();
        assert_eq!(v["sourceRef"], "42");
        assert_eq!(v["severity"], "error");
        assert_eq!(v["actionable"], true);
        assert!(v.get("body").is_none());
        assert!(v.get("fix").is_none());
        let back: Ingested = serde_json::from_value(v).unwrap();
        assert_eq!(back, ing);
    }

    #[test]
    fn registry_replaces_in_place_and_deregisters() {
        struct S(&'static str);
        impl NotificationSource for S {
            fn name(&self) -> &str {
                self.0
            }
            fn poll(&self) -> BoxFuture<'_, Result<Vec<Ingested>>> {
                Box::pin(async { Ok(vec![]) })
            }
        }
        register_source(Arc::new(S("src-a@test")));
        register_source(Arc::new(S("src-a@test")));
        assert_eq!(
            sources()
                .iter()
                .filter(|s| s.name() == "src-a@test")
                .count(),
            1,
            "re-register must replace in place, not duplicate"
        );
        assert!(source("src-a@test").is_some());
        assert!(deregister_source("src-a@test"));
        assert!(source("src-a@test").is_none());
    }

    struct NoopSource;

    impl NotificationSource for NoopSource {
        fn name(&self) -> &'static str {
            "noop"
        }
        fn poll(&self) -> BoxFuture<'_, Result<Vec<Ingested>>> {
            Box::pin(async { Ok(vec![]) })
        }
    }

    #[test]
    fn default_supports_dismiss_at_source_is_true() {
        assert!(NoopSource.supports_dismiss_at_source());
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn default_dismiss_at_source_is_ok_noop() {
        NoopSource.dismiss_at_source("x").await.unwrap();
    }
}
