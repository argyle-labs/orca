use std::sync::{Arc, LazyLock, PoisonError, RwLock};
#[cfg(feature = "in-process")]
use utils::json::JsonRpcValue;

use anyhow::Result;

use crate::BoxFuture;

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A typed capability a service exposes from the core, declared at registration. \"Primitives from core\" — the generic building blocks core owns, never opaque JSON."
)]
#[orca(tag = "kind")]
pub enum ServicePrimitive {
    #[orca(description = "A reachable HTTP(S) API surface. `path` e.g. `\"/api/v3\"`.")]
    HttpApi { path: String },
    #[orca(description = "A webhook/callback the service can emit.")]
    Webhook { event: String },
    #[orca(description = "A metrics endpoint (prometheus etc). `path` e.g. `\"/metrics\"`.")]
    Metrics { path: String },
    #[orca(description = "A health/readiness probe. `path` e.g. `\"/ping\"`.")]
    Health { path: String },
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "One service identity a plugin registers at runtime, bound to an endpoint.\n\nThis is a wire + FFI shape (crosses the JSON proxy and, later, gossip) — keep it additive: every non-essential field is `#[serde(default, …)]` so an older peer's payload still deserializes."
)]
pub struct ServiceRegistration {
    #[orca(
        description = "Logical role/type, e.g. `\"sonarr\"`, `\"adguard\"`. A free string owned by the plugin; core does not enumerate roles."
    )]
    pub role: String,
    #[orca(
        description = "Host or IP the service is reached at. Correlated against a peer's hostname and every known network address, the same resolution [`crate::topology::TopologyClaim::runs_on`] gets."
    )]
    pub host: String,
    #[orca(
        description = "Port the service listens on — the join key against a claim's endpoints."
    )]
    pub port: u16,
    #[orca(description = "Provider that registered this (registry key component + display).")]
    pub provider: String,
    #[orca(optional)]
    pub version: Option<String>,
    #[orca(default, skip_if = "Vec::is_empty")]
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

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
pub enum ProviderLag {
    #[orca(description = "Has not answered yet; contributes no registrations.")]
    Warming,
    #[orca(description = "Missed the deadline; its last known registrations are kept.")]
    TimedOut,
    #[orca(description = "Returned an error; its last known registrations are kept.")]
    Failed,
}

#[derive::orca_struct(eq)]
pub struct LaggingProvider {
    pub provider: String,
    pub lag: ProviderLag,
}

#[derive::orca_struct(
    eq,
    description = "Every provider's registrations that answered, plus the providers that did not."
)]
pub struct RegistrationSnapshot {
    pub registrations: Vec<ServiceRegistration>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub lagging: Vec<LaggingProvider>,
}

#[cfg(feature = "in-process")]
pub const PROVIDER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);

#[cfg(feature = "in-process")]
pub async fn collect_registrations() -> Option<RegistrationSnapshot> {
    REGISTRATIONS
        .read("all", || async { Ok(collect_registrations_live().await) })
        .await
        .value
        .as_deref()
        .cloned()
}

#[cfg(feature = "in-process")]
static REGISTRATIONS: LazyLock<crate::swr::Swr<RegistrationSnapshot>> =
    LazyLock::new(|| crate::swr::Swr::new(std::time::Duration::from_secs(30)));

#[cfg(feature = "in-process")]
#[derive(Default)]
struct ProviderMemory {
    last_known: Option<Vec<ServiceRegistration>>,
    lag: Option<ProviderLag>,
}

#[cfg(feature = "in-process")]
static MEMORY: LazyLock<std::sync::Mutex<std::collections::HashMap<String, ProviderMemory>>> =
    LazyLock::new(Default::default);

#[cfg(feature = "in-process")]
enum Answer {
    Listed(Vec<ServiceRegistration>),
    TimedOut,
    Failed(anyhow::Error),
}

#[cfg(feature = "in-process")]
async fn ask(backend: Arc<dyn ServiceIdentityProvider>) -> (String, Answer) {
    let answer = match tokio::time::timeout(PROVIDER_DEADLINE, backend.list_registrations()).await {
        Ok(Ok(v)) => Answer::Listed(v),
        Ok(Err(e)) => Answer::Failed(e),
        Err(_) => Answer::TimedOut,
    };
    (backend.name().to_owned(), answer)
}

#[cfg(feature = "in-process")]
async fn collect_registrations_live() -> RegistrationSnapshot {
    let mut set = tokio::task::JoinSet::new();
    for backend in backends() {
        set.spawn(ask(backend));
    }
    let mut answers = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(answer) => answers.push(answer),
            Err(e) => tracing::warn!(error = %e, "service_identity provider task failed"),
        }
    }
    answers.sort_by(|a, b| a.0.cmp(&b.0));
    remember(answers)
}

#[cfg(feature = "in-process")]
fn remember(answers: Vec<(String, Answer)>) -> RegistrationSnapshot {
    let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
    let mut snapshot = RegistrationSnapshot {
        registrations: Vec::new(),
        lagging: Vec::new(),
    };
    for (provider, answer) in answers {
        let slot = memory.entry(provider.clone()).or_default();
        let lag = match answer {
            Answer::Listed(v) => {
                slot.last_known = Some(v);
                None
            }
            Answer::TimedOut if slot.last_known.is_some() => Some(ProviderLag::TimedOut),
            Answer::TimedOut => Some(ProviderLag::Warming),
            Answer::Failed(e) => {
                tracing::debug!(provider = %provider, error = %e, "service_identity provider failed");
                Some(ProviderLag::Failed)
            }
        };
        if slot.lag != lag {
            log_lag_change(&provider, lag);
            slot.lag = lag;
        }
        if let Some(v) = &slot.last_known {
            snapshot.registrations.extend(v.iter().cloned());
        }
        if let Some(lag) = lag {
            snapshot.lagging.push(LaggingProvider { provider, lag });
        }
    }
    drop(memory);
    snapshot
}

#[cfg(feature = "in-process")]
fn log_lag_change(provider: &str, lag: Option<ProviderLag>) {
    if let Some(lag) = lag {
        tracing::warn!(
            provider = %provider,
            ?lag,
            deadline_secs = PROVIDER_DEADLINE.as_secs(),
            "service_identity provider lagging",
        );
    } else {
        tracing::info!(provider = %provider, "service_identity provider answering again");
    }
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

#[cfg(all(test, feature = "in-process"))]
mod tests {
    use super::*;

    struct Fixed {
        name: &'static str,
        port: u16,
    }

    impl ServiceIdentityProvider for Fixed {
        fn name(&self) -> &str {
            self.name
        }

        fn list_registrations(&self) -> BoxFuture<'_, Result<Vec<ServiceRegistration>>> {
            let reg = registration(self.name, self.port);
            Box::pin(async move { Ok(vec![reg]) })
        }
    }

    struct Hanging(&'static str);

    impl ServiceIdentityProvider for Hanging {
        fn name(&self) -> &str {
            self.0
        }

        fn list_registrations(&self) -> BoxFuture<'_, Result<Vec<ServiceRegistration>>> {
            Box::pin(std::future::pending())
        }
    }

    fn registration(provider: &str, port: u16) -> ServiceRegistration {
        ServiceRegistration {
            role: provider.to_owned(),
            host: "10.0.0.1".to_owned(),
            port,
            provider: provider.to_owned(),
            version: None,
            primitives: Vec::new(),
        }
    }

    fn ports(snapshot: &RegistrationSnapshot) -> Vec<u16> {
        snapshot.registrations.iter().map(|r| r.port).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_provider_does_not_block_the_others() {
        register_backend(Arc::new(Fixed {
            name: "answers",
            port: 80,
        }));
        register_backend(Arc::new(Hanging("hangs")));
        let started = tokio::time::Instant::now();
        let snapshot = collect_registrations_live().await;
        assert!(started.elapsed() <= PROVIDER_DEADLINE);
        assert_eq!(ports(&snapshot), vec![80]);
        assert_eq!(
            snapshot.lagging,
            vec![LaggingProvider {
                provider: "hangs".to_owned(),
                lag: ProviderLag::Warming,
            }]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_provider_keeps_its_last_known_registrations() {
        register_backend(Arc::new(Fixed {
            name: "flaky",
            port: 443,
        }));
        assert_eq!(ports(&collect_registrations_live().await), vec![443]);
        register_backend(Arc::new(Hanging("flaky")));
        let snapshot = collect_registrations_live().await;
        assert_eq!(ports(&snapshot), vec![443]);
        assert_eq!(
            snapshot.lagging,
            vec![LaggingProvider {
                provider: "flaky".to_owned(),
                lag: ProviderLag::TimedOut,
            }]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_cached_read_serves_a_partial_result_once_filled() {
        register_backend(Arc::new(Fixed {
            name: "ready",
            port: 22,
        }));
        register_backend(Arc::new(Hanging("stuck")));
        let snapshot = loop {
            if let Some(snapshot) = collect_registrations().await {
                break snapshot;
            }
            tokio::time::sleep(PROVIDER_DEADLINE).await;
        };
        assert_eq!(ports(&snapshot), vec![22]);
        assert_eq!(snapshot.lagging.len(), 1);
    }

    #[test]
    fn a_lagging_provider_is_logged_once_per_state_change() {
        let sink = utils::shared_buffer::SharedBuffer::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            for _ in 0..5 {
                drop(remember(vec![("slow".to_owned(), Answer::TimedOut)]));
            }
        });
        let log = sink.contents();
        assert_eq!(log.matches("provider lagging").count(), 1, "{log}");
        assert!(log.contains("slow"), "{log}");
    }
}
