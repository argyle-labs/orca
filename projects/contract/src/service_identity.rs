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
        forget(&name);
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
    let removed = before != g.len();
    drop(g);
    forget(name);
    removed
}

#[cfg(feature = "in-process")]
fn forget(name: &str) {
    MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(name);
}

#[cfg(not(feature = "in-process"))]
const fn forget(_name: &str) {}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
pub enum ProviderLag {
    #[orca(description = "Has not answered yet; contributes no registrations.")]
    Warming,
    #[orca(description = "Missed the deadline; its last known registrations are kept.")]
    TimedOut,
    #[orca(description = "Returned an error; its last known registrations are kept.")]
    Failed,
}

impl ProviderLag {
    pub const WARMING_CODE: &'static str = "service_identity.warming";
    pub const TIMED_OUT_CODE: &'static str = "service_identity.timed_out";
    pub const FAILED_CODE: &'static str = "service_identity.failed";

    #[must_use]
    pub const fn remedy_code(self) -> &'static str {
        match self {
            Self::Warming => Self::WARMING_CODE,
            Self::TimedOut => Self::TIMED_OUT_CODE,
            Self::Failed => Self::FAILED_CODE,
        }
    }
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
        .read_waiting(
            "all",
            PROVIDER_DEADLINE + std::time::Duration::from_millis(500),
            || async { Ok(collect_registrations_live().await) },
        )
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
    in_flight: Arc<utils::single_flight::SingleFlight>,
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
fn in_flight_flag(provider: &str) -> Arc<utils::single_flight::SingleFlight> {
    let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(&memory.entry(provider.to_owned()).or_default().in_flight)
}

#[cfg(feature = "in-process")]
async fn ask(
    backend: Arc<dyn ServiceIdentityProvider>,
    deadline: std::time::Duration,
) -> (String, Answer) {
    let name = backend.name().to_owned();
    let flight = in_flight_flag(&name);
    let call = tokio::spawn(async move {
        let _held = flight.try_enter()?;
        Some(backend.list_registrations().await)
    });
    let answer = match tokio::time::timeout(deadline, call).await {
        Ok(Ok(Some(Ok(v)))) => Answer::Listed(v),
        Ok(Ok(Some(Err(e)))) => Answer::Failed(e),
        Ok(Ok(None)) | Err(_) => Answer::TimedOut,
        Ok(Err(e)) => Answer::Failed(anyhow::anyhow!("provider task panicked: {e}")),
    };
    (name, answer)
}

#[cfg(feature = "in-process")]
async fn collect_registrations_live() -> RegistrationSnapshot {
    collect_within(PROVIDER_DEADLINE).await
}

#[cfg(feature = "in-process")]
async fn collect_within(deadline: std::time::Duration) -> RegistrationSnapshot {
    let mut set = tokio::task::JoinSet::new();
    for backend in backends() {
        set.spawn(ask(backend, deadline));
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
        let known = slot.last_known.is_some();
        let mut error = None;
        let lag = match answer {
            Answer::Listed(v) => {
                slot.last_known = Some(v);
                None
            }
            Answer::TimedOut if known => Some(ProviderLag::TimedOut),
            Answer::Failed(e) => {
                error = Some(e);
                Some(if known {
                    ProviderLag::Failed
                } else {
                    ProviderLag::Warming
                })
            }
            Answer::TimedOut => Some(ProviderLag::Warming),
        };
        if slot.lag != lag {
            log_lag_change(&provider, lag, error.as_ref());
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
fn log_lag_change(provider: &str, lag: Option<ProviderLag>, error: Option<&anyhow::Error>) {
    if let Some(lag) = lag {
        tracing::warn!(
            provider = %provider,
            ?lag,
            error = error.map(|e| scrub::redact_text(&format!("{e:#}"))),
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

    struct Blocking {
        name: &'static str,
        concurrent: Arc<std::sync::atomic::AtomicUsize>,
        peak: Arc<std::sync::atomic::AtomicUsize>,
        release: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    }

    impl ServiceIdentityProvider for Blocking {
        fn name(&self) -> &str {
            self.name
        }

        fn list_registrations(&self) -> BoxFuture<'_, Result<Vec<ServiceRegistration>>> {
            use std::sync::atomic::Ordering;
            let concurrent = Arc::clone(&self.concurrent);
            let peak = Arc::clone(&self.peak);
            let release = Arc::clone(&self.release);
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    let now = concurrent.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    let (released, wake) = &*release;
                    let guard = released.lock().unwrap_or_else(PoisonError::into_inner);
                    drop(
                        wake.wait_while(guard, |released| !*released)
                            .unwrap_or_else(PoisonError::into_inner),
                    );
                    concurrent.fetch_sub(1, Ordering::SeqCst);
                })
                .await?;
                Ok(Vec::new())
            })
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

    #[test]
    fn a_timed_out_provider_keeps_its_last_known_registrations() {
        let listed = remember(vec![(
            "flaky".to_owned(),
            Answer::Listed(vec![registration("flaky", 443)]),
        )]);
        assert_eq!(ports(&listed), vec![443]);
        let snapshot = remember(vec![("flaky".to_owned(), Answer::TimedOut)]);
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
    async fn the_first_cached_read_waits_for_the_partial_result() {
        register_backend(Arc::new(Fixed {
            name: "ready",
            port: 22,
        }));
        register_backend(Arc::new(Hanging("stuck")));
        let snapshot = collect_registrations().await.expect("first read fills");
        assert_eq!(ports(&snapshot), vec![22]);
        assert_eq!(snapshot.lagging.len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stuck_provider_holds_at_most_one_call_in_flight() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let concurrent = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        register_backend(Arc::new(Blocking {
            name: "blocking",
            concurrent: Arc::clone(&concurrent),
            peak: Arc::clone(&peak),
            release: Arc::clone(&release),
        }));
        for _ in 0..4 {
            let snapshot = collect_within(std::time::Duration::from_millis(50)).await;
            assert_eq!(
                snapshot.lagging,
                vec![LaggingProvider {
                    provider: "blocking".to_owned(),
                    lag: ProviderLag::Warming,
                }]
            );
            assert!(concurrent.load(Ordering::SeqCst) <= 1);
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        *release.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        release.1.notify_all();
    }

    #[tokio::test(start_paused = true)]
    async fn re_registering_a_provider_forgets_its_previous_answers() {
        register_backend(Arc::new(Fixed {
            name: "renamed",
            port: 8080,
        }));
        assert_eq!(ports(&collect_registrations_live().await), vec![8080]);
        register_backend(Arc::new(Hanging("renamed")));
        let snapshot = collect_registrations_live().await;
        assert_eq!(ports(&snapshot), Vec::<u16>::new());
        assert_eq!(
            snapshot.lagging,
            vec![LaggingProvider {
                provider: "renamed".to_owned(),
                lag: ProviderLag::Warming,
            }]
        );
    }

    #[test]
    fn a_failed_provider_with_nothing_known_reports_warming_and_logs_the_error() {
        let sink = utils::shared_buffer::SharedBuffer::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let snapshot = tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            remember(vec![(
                "broken".to_owned(),
                Answer::Failed(anyhow::anyhow!("connection refused")),
            )])
        });
        assert_eq!(snapshot.lagging[0].lag, ProviderLag::Warming);
        let log = sink.contents();
        assert!(log.contains("connection refused"), "{log}");
    }

    struct Panicking(&'static str);

    impl ServiceIdentityProvider for Panicking {
        fn name(&self) -> &str {
            self.0
        }

        fn list_registrations(&self) -> BoxFuture<'_, Result<Vec<ServiceRegistration>>> {
            Box::pin(async { std::panic::resume_unwind(Box::new("provider exploded")) })
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panicking_provider_releases_its_in_flight_claim() {
        let deadline = std::time::Duration::from_secs(3);
        for _ in 0..2 {
            let (_, answer) = ask(Arc::new(Panicking("panicking")), deadline).await;
            assert!(matches!(answer, Answer::Failed(_)));
        }
        assert!(!in_flight_flag("panicking").in_flight());
    }

    #[test]
    fn a_provider_error_is_redacted_before_logging() {
        let sink = utils::shared_buffer::SharedBuffer::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            drop(remember(vec![(
                "leaky".to_owned(),
                Answer::Failed(anyhow::anyhow!(
                    "GET https://api.example.com/v1?token=s3cr3tValue123 failed"
                )),
            )]));
        });
        let log = sink.contents();
        assert!(!log.contains("s3cr3tValue123"), "{log}");
        assert!(log.contains("leaky"), "{log}");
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
