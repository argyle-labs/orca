use std::sync::{Arc, LazyLock, PoisonError, RwLock};
#[cfg(feature = "in-process")]
use utils::json::JsonRpcValue;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(
    description = "A typed capability a service exposes from the core, declared at registration. \"Primitives from core\" — the generic building blocks core owns, never opaque JSON."
)]
pub enum ServicePrimitive {
    #[schemars(description = "A reachable HTTP(S) API surface. `path` e.g. `\"/api/v3\"`.")]
    HttpApi { path: String },
    #[schemars(description = "A webhook/callback the service can emit.")]
    Webhook { event: String },
    #[schemars(description = "A metrics endpoint (prometheus etc). `path` e.g. `\"/metrics\"`.")]
    Metrics { path: String },
    #[schemars(description = "A health/readiness probe. `path` e.g. `\"/ping\"`.")]
    Health { path: String },
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[schemars(
    description = "One service identity a plugin registers at runtime, bound to an endpoint.\n\nThis is a wire + FFI shape (crosses the JSON proxy and, later, gossip) — keep it additive: every non-essential field is `#[serde(default, …)]` so an older peer's payload still deserializes."
)]
pub struct ServiceRegistration {
    #[schemars(
        description = "Logical role/type, e.g. `\"sonarr\"`, `\"adguard\"`. A free string owned by the plugin; core does not enumerate roles."
    )]
    pub role: String,
    #[schemars(
        description = "Host or IP the service is reached at. Correlated against a peer's hostname and every known network address, the same resolution [`crate::topology::TopologyClaim::runs_on`] gets."
    )]
    pub host: String,
    #[schemars(
        description = "Port the service listens on — the join key against a claim's endpoints."
    )]
    pub port: u16,
    #[schemars(description = "Provider that registered this (registry key component + display).")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub primitives: Vec<ServicePrimitive>,
}

pub trait ServiceIdentityProvider: Send + Sync {
    fn name(&self) -> &str;

    fn list_registrations(&self) -> BoxFuture<'_, Result<Vec<ServiceRegistration>>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn ServiceIdentityProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_backend(backend: Arc<dyn ServiceIdentityProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = backend.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|b| b.name() == name) {
        *slot = backend;
    } else {
        g.push(backend);
    }
}

pub fn backends() -> Vec<Arc<dyn ServiceIdentityProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_backend(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|b| b.name() != name);
    before != g.len()
}

pub async fn collect_registrations() -> Option<Vec<ServiceRegistration>> {
    #[cfg(feature = "in-process")]
    {
        REGISTRATIONS
            .read("all", || async { Ok(collect_registrations_live().await) })
            .await
            .value
            .as_deref()
            .cloned()
    }
    #[cfg(not(feature = "in-process"))]
    {
        Some(collect_registrations_live().await)
    }
}

#[cfg(feature = "in-process")]
static REGISTRATIONS: LazyLock<crate::swr::Swr<Vec<ServiceRegistration>>> =
    LazyLock::new(|| crate::swr::Swr::new(std::time::Duration::from_secs(30)));

async fn collect_registrations_live() -> Vec<ServiceRegistration> {
    let mut out = Vec::new();
    for backend in backends() {
        match backend.list_registrations().await {
            Ok(mut v) => out.append(&mut v),
            Err(e) => tracing::warn!(
                provider = %backend.name(),
                error = %e,
                "service_identity provider failed",
            ),
        }
    }
    out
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

pub const LIST_OP: &str = "list_registrations";

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_backend(Arc::new(ServiceIdentityProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct ServiceIdentityProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl ServiceIdentityProvider for ServiceIdentityProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn list_registrations(&self) -> BoxFuture<'_, Result<Vec<ServiceRegistration>>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        Box::pin(async move {
            let call = crate::invocation_scope::capture("service_identity", &name);
            let out =
                tokio::task::spawn_blocking(move || invoke(LIST_OP, serde_json::json!({}), call))
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("service_identity '{name}' invoke task panicked: {e}")
                    })?
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "service_identity '{name}' invoke failed: {}",
                            crate::render_invoke_error(&e)
                        )
                    })?;
            serde_json::from_value(out).map_err(|e| {
                anyhow::anyhow!("service_identity '{name}' returned invalid JSON: {e}")
            })
        })
    }
}
