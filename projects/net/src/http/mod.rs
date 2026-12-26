use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use utils::json::UpstreamJson;

use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Connection-establishment cap applied to every pooled client (secure and
/// insecure). Bounds a dead endpoint to a fast failure without capping the
/// total request — streaming callers ([`RequestBuilder::send_stream`]) need
/// an unbounded body but still want a bounded *connect*.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Mirror of the rest plugin's 8 MiB response cap. Larger responses are
/// rejected with `HttpError::ResponseTooLarge`.
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
/// Pinned pools one scope may hold; a new pin evicts that scope's
/// least-recently-used pool, so one caller cycling pins never evicts another's.
const MAX_PINNED_POOLS_PER_SCOPE: usize = 8;

#[derive(Debug, Clone, Copy)]
pub enum Tls {
    Verify,
    Insecure,
    Pinned(crate::tls_pin::Fingerprint),
}
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
const RETRY_BASE_DELAY: Duration = Duration::from_millis(200);
const RETRY_MAX_DELAY: Duration = Duration::from_secs(5);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
/// Default-deny: the only request headers carried to a different origin on a
/// redirect. Anything else may be a credential.
const CROSS_ORIGIN_SAFE_HEADERS: &[&str] =
    &["accept", "accept-language", "user-agent", "content-type"];

#[derive(Debug, Error)]
pub enum HttpError {
    #[error("invalid url: {0}")]
    InvalidUrl(String),
    #[error("{}", timed_out(*.connect, *.after_ms))]
    Timeout {
        connect: bool,
        after_ms: Option<u64>,
    },
    #[error("{0}")]
    PinMismatch(String),
    #[error("connect failed: {}", cause_chain(.0))]
    Connect(reqwest::Error),
    #[error("request failed: {}", cause_chain(.0))]
    Request(reqwest::Error),
    #[error("decode response: {0}")]
    Decode(String),
    #[error("redirect: {0}")]
    Redirect(String),
    #[error("build http client: {0}")]
    Build(String),
    #[error("response body exceeded {limit} bytes")]
    ResponseTooLarge { limit: usize },
    #[error("http {status}: {summary}")]
    Status {
        status: u16,
        summary: String,
        response: Box<Response>,
    },
}

impl From<reqwest::Error> for HttpError {
    fn from(e: reqwest::Error) -> Self {
        if let Some(pin) = crate::tls_pin::PinMismatch::find(&e).map(ToString::to_string) {
            return Self::PinMismatch(pin);
        }
        if e.is_timeout() {
            Self::Timeout {
                connect: e.is_connect(),
                after_ms: None,
            }
        } else if e.is_connect() {
            Self::Connect(e.without_url())
        } else {
            Self::Request(e.without_url())
        }
    }
}

impl HttpError {
    #[must_use]
    pub const fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }

    #[must_use]
    pub const fn is_pin_mismatch(&self) -> bool {
        matches!(self, Self::PinMismatch(_))
    }

    #[must_use]
    pub const fn is_connect(&self) -> bool {
        matches!(self, Self::Connect(_) | Self::Timeout { connect: true, .. })
    }

    #[must_use]
    pub const fn is_response_too_large(&self) -> bool {
        matches!(self, Self::ResponseTooLarge { .. })
    }
}

fn timed_out(connect: bool, after_ms: Option<u64>) -> String {
    let what = if connect { "connect" } else { "request" };
    after_ms.map_or_else(
        || format!("{what} timed out"),
        |ms| format!("{what} timed out after {ms}ms"),
    )
}

fn cause_chain(e: &reqwest::Error) -> String {
    let mut parts = vec![e.to_string()];
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        let text = s.to_string();
        if parts.last() != Some(&text) {
            parts.push(text);
        }
        src = s.source();
    }
    parts.join(": ")
}

#[derive(Clone, Default)]
pub struct Client {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

type PinnedPools =
    HashMap<String, std::collections::VecDeque<(crate::tls_pin::Fingerprint, Arc<Pool>)>>;

#[derive(Default)]
struct Inner {
    config: ClientConfig,
    secure: Arc<Pool>,
    insecure: Arc<Pool>,
    pinned: std::sync::Mutex<PinnedPools>,
    #[cfg(test)]
    attempts: std::sync::atomic::AtomicUsize,
    /// When set, retry delays are recorded here instead of slept.
    #[cfg(test)]
    retry_delays: Option<std::sync::Mutex<Vec<Duration>>>,
    /// When set, each redirect hop advances [`Inner::now`] by this much.
    #[cfg(test)]
    hop_cost: Option<Duration>,
    /// When set, the timeout handed to each redirect hop is recorded here.
    #[cfg(test)]
    hop_timeouts: Option<std::sync::Mutex<Vec<Option<Duration>>>>,
    #[cfg(test)]
    skew: std::sync::Mutex<Duration>,
}

/// One lazily built `reqwest::Client`. The build runs on its own thread and
/// publishes to every waiter, so a dropped caller neither cancels it nor lets a
/// retry start a second one.
#[derive(Default)]
struct Pool {
    client: std::sync::OnceLock<reqwest::Client>,
    building: std::sync::Mutex<Option<tokio::sync::watch::Receiver<Option<Built>>>>,
    #[cfg(test)]
    builds: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    dies: std::sync::atomic::AtomicUsize,
}

#[derive(Clone)]
enum Built {
    Client(reqwest::Client),
    Failed(String),
    Panicked(String),
}

/// Client-level transport settings composed into a [`Client`]. These cannot
/// vary per request (reqwest builds them into the pooled client); per-request
/// options live on [`RequestBuilder`].
#[derive(Clone)]
struct ClientConfig {
    connect_timeout: Duration,
    pool_max_idle_per_host: usize,
    pool_idle_timeout: Duration,
    build_wait: Duration,
    #[cfg(test)]
    build_gate: Option<Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>>,
    #[cfg(test)]
    build_done: Option<Arc<tokio::sync::Notify>>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: CONNECT_TIMEOUT,
            pool_max_idle_per_host: 8,
            pool_idle_timeout: Duration::from_secs(30),
            build_wait: DEFAULT_TIMEOUT,
            #[cfg(test)]
            build_gate: None,
            #[cfg(test)]
            build_done: None,
        }
    }
}

/// Composable builder for [`Client`] — start from [`Client::builder`], layer
/// only the settings you need, then [`build`](ClientBuilder::build).
#[derive(Default)]
pub struct ClientBuilder {
    config: ClientConfig,
}

impl std::fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientBuilder").finish_non_exhaustive()
    }
}

impl ClientBuilder {
    /// Cap connection establishment. Bounds a dead endpoint to a fast failure
    /// without capping the (possibly streaming) request body; use a short
    /// value such as `Duration::from_millis(500)` for reachability probes.
    #[must_use]
    pub const fn connect_timeout(mut self, d: Duration) -> Self {
        self.config.connect_timeout = d;
        self
    }

    /// Max idle connections retained per host in the pool.
    #[must_use]
    pub const fn pool_max_idle_per_host(mut self, n: usize) -> Self {
        self.config.pool_max_idle_per_host = n;
        self
    }

    /// How long an idle pooled connection is kept before being dropped.
    #[must_use]
    pub const fn pool_idle_timeout(mut self, d: Duration) -> Self {
        self.config.pool_idle_timeout = d;
        self
    }

    #[must_use]
    pub fn build(self) -> Client {
        tls::ensure_crypto_provider();
        Client {
            inner: Arc::new(Inner {
                config: self.config,
                secure: Arc::default(),
                insecure: Arc::default(),
                pinned: std::sync::Mutex::default(),
                #[cfg(test)]
                attempts: std::sync::atomic::AtomicUsize::default(),
                #[cfg(test)]
                retry_delays: None,
                #[cfg(test)]
                hop_cost: None,
                #[cfg(test)]
                hop_timeouts: None,
                #[cfg(test)]
                skew: std::sync::Mutex::default(),
            }),
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the network seam: the one place an HTTP client is built"
)]
fn reqwest_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
}

#[derive(Debug)]
pub struct UpstreamApi {
    pub headers: reqwest::header::HeaderMap,
    pub tls: Tls,
    pub timeout: Duration,
    pub cookie_store: bool,
}

pub fn upstream_api_client(api: UpstreamApi) -> Result<reqwest::Client, HttpError> {
    tls::ensure_crypto_provider();
    let UpstreamApi {
        headers,
        tls,
        timeout,
        cookie_store,
    } = api;
    let builder = reqwest_builder()
        .redirect(reqwest::redirect::Policy::none())
        .default_headers(headers)
        .connect_timeout(timeout)
        .timeout(timeout)
        .cookie_store(cookie_store)
        .retry(upstream_retry_policy());
    apply_tls(builder, tls)
        .map_err(|e| HttpError::Build(e.to_string()))?
        .build()
        .map_err(HttpError::from)
}

fn apply_tls(
    builder: reqwest::ClientBuilder,
    tls: Tls,
) -> Result<reqwest::ClientBuilder, rustls::Error> {
    Ok(match tls {
        Tls::Verify => builder,
        Tls::Insecure => builder.danger_accept_invalid_certs(true),
        Tls::Pinned(fp) => {
            builder.tls_backend_preconfigured(crate::tls_pin::pinned_client_config(fp)?)
        }
    })
}

const fn idempotent(method: &reqwest::Method) -> bool {
    matches!(
        *method,
        reqwest::Method::GET
            | reqwest::Method::HEAD
            | reqwest::Method::PUT
            | reqwest::Method::DELETE
            | reqwest::Method::OPTIONS
    )
}

const fn transient_status(status: u16) -> bool {
    matches!(status, 429 | 502..=504)
}

fn transient_error(e: &(dyn std::error::Error + 'static)) -> bool {
    !crate::tls_pin::error_chain(e).any(<dyn std::error::Error>::is::<rustls::Error>)
        && crate::tls_pin::error_chain(e).any(|err| {
            dropped_connection(err)
                || err
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(|r| r.is_connect() || r.is_timeout())
        })
}

fn dropped_connection(err: &(dyn std::error::Error + 'static)) -> bool {
    err.downcast_ref::<hyper::Error>()
        .is_some_and(hyper::Error::is_incomplete_message)
        || err.downcast_ref::<std::io::Error>().is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
            )
        })
}

struct AnyHost;

impl PartialEq<&str> for AnyHost {
    fn eq(&self, _: &&str) -> bool {
        true
    }
}

fn upstream_retry_policy() -> reqwest::retry::Builder {
    reqwest::retry::for_host(AnyHost)
        .max_retries_per_request(DEFAULT_MAX_ATTEMPTS - 1)
        .classify_fn(|rr| {
            let transient = rr.status().map_or_else(
                || rr.error().is_some_and(transient_error),
                |s| transient_status(s.as_u16()),
            );
            if idempotent(rr.method()) && transient {
                rr.retryable()
            } else {
                rr.success()
            }
        })
}

pub fn shared() -> &'static Client {
    static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(Client::new)
}

impl Client {
    #[must_use]
    pub fn new() -> Self {
        tls::ensure_crypto_provider();
        Self::default()
    }

    /// Compose a client with non-default transport settings (see
    /// [`ClientBuilder`]). For everything else, prefer [`Client::new`].
    #[must_use]
    pub fn builder() -> ClientBuilder {
        ClientBuilder::default()
    }

    pub fn get(&self, url: impl Into<String>) -> RequestBuilder {
        self.request(reqwest::Method::GET, url)
    }
    pub fn post(&self, url: impl Into<String>) -> RequestBuilder {
        self.request(reqwest::Method::POST, url)
    }
    pub fn put(&self, url: impl Into<String>) -> RequestBuilder {
        self.request(reqwest::Method::PUT, url)
    }
    pub fn patch(&self, url: impl Into<String>) -> RequestBuilder {
        self.request(reqwest::Method::PATCH, url)
    }
    pub fn delete(&self, url: impl Into<String>) -> RequestBuilder {
        self.request(reqwest::Method::DELETE, url)
    }

    /// Start a request for an arbitrary method named by string (`"GET"`,
    /// `"POST"`, custom verbs). The seam the `http.request` capability proxy
    /// uses to relay a delegating plugin's method without the plugin naming
    /// `reqwest::Method`. Errors on a malformed method token.
    pub fn request_str(
        &self,
        method: &str,
        url: impl Into<String>,
    ) -> Result<RequestBuilder, HttpError> {
        let m = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| HttpError::InvalidUrl(format!("bad HTTP method '{method}'")))?;
        Ok(self.request(m, url))
    }

    pub fn raw_request(&self, req: RawRequest) -> Result<RequestBuilder, HttpError> {
        let client = match req.connect_timeout_ms {
            Some(ms) if Duration::from_millis(ms) != self.inner.config.connect_timeout => {
                with_connect_timeout(ms)
            }
            _ => self.clone(),
        };
        let mut builder = client
            .request_str(&req.method, req.url)?
            .insecure(req.insecure);
        if let Some(pin) = req.pin {
            builder = builder.pin(pin);
        }
        if let Some(scope) = req.pool_scope {
            builder = builder.pool_scope(scope);
        }
        for (k, v) in &req.headers {
            builder = builder.header(k, v);
        }
        if !req.body.is_empty() {
            builder = builder.raw_body(req.body);
        }
        if let Some(ms) = req.timeout_ms {
            builder = builder.timeout(Duration::from_millis(ms));
        }
        if let Some(on) = req.retry {
            builder = builder.retry(on);
        }
        Ok(builder)
    }

    fn request(&self, method: reqwest::Method, url: impl Into<String>) -> RequestBuilder {
        RequestBuilder {
            client: self.clone(),
            method,
            url: url.into(),
            headers: HashMap::new(),
            raw_headers: Vec::new(),
            query: Vec::new(),
            body: None,
            insecure: false,
            pin: None,
            pool_scope: None,
            timeout: DEFAULT_TIMEOUT,
            max_body: None,
            follow_redirects: true,
            retry: None,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
        }
    }

    /// Build the pool for `insecure` without sending, bounded by the client's
    /// own build wait rather than any request's timeout.
    pub(crate) async fn ready(&self, insecure: bool) -> Result<(), HttpError> {
        self.pool(insecure, None).await.map(drop)
    }

    async fn pool(
        &self,
        insecure: bool,
        timeout: Option<Duration>,
    ) -> Result<reqwest::Client, HttpError> {
        let tls = if insecure { Tls::Insecure } else { Tls::Verify };
        self.pool_for(tls, "", timeout).await
    }

    async fn pool_for(
        &self,
        tls: Tls,
        scope: &str,
        timeout: Option<Duration>,
    ) -> Result<reqwest::Client, HttpError> {
        let pool = self.inner.pool(tls, scope);
        if let Some(client) = pool.client.get() {
            return Ok(client.clone());
        }
        let rx = match self.join_or_start_build(&pool, tls)? {
            PoolBuild::Ready(client) => return Ok(client),
            PoolBuild::Pending(rx) => rx,
        };
        let wait = timeout.map_or(self.inner.config.build_wait, |t| {
            t.min(self.inner.config.build_wait)
        });
        await_build(rx, wait).await
    }

    fn join_or_start_build(&self, pool: &Arc<Pool>, tls: Tls) -> Result<PoolBuild, HttpError> {
        let mut building = pool
            .building
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(client) = pool.client.get() {
            return Ok(PoolBuild::Ready(client.clone()));
        }
        if let Some(rx) = &*building {
            return Ok(PoolBuild::Pending(rx.clone()));
        }
        let (tx, rx) = tokio::sync::watch::channel(None);
        let inner = Arc::clone(&self.inner);
        let pool = Arc::clone(pool);
        std::thread::Builder::new()
            .name("http-client-build".into())
            .spawn(move || {
                let mut guard = BuildGuard {
                    inner,
                    pool,
                    tx,
                    built: None,
                };
                guard.built = Some(guard.build(tls));
            })
            .map_err(|e| HttpError::Build(format!("spawn build thread: {e}")))?;
        *building = Some(rx.clone());
        drop(building);
        Ok(PoolBuild::Pending(rx))
    }
}

enum PoolBuild {
    Ready(reqwest::Client),
    Pending(tokio::sync::watch::Receiver<Option<Built>>),
}

type BuildTimer = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

fn build_timer(
    wait: Duration,
) -> Result<(BuildTimer, Option<std::sync::mpsc::Sender<()>>), HttpError> {
    let sleep = tokio::runtime::Handle::try_current().ok().and_then(|_| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tokio::time::sleep(wait))).ok()
    });
    if let Some(sleep) = sleep {
        return Ok((Box::pin(sleep), None));
    }
    let (cancel, cancel_rx) = std::sync::mpsc::channel::<()>();
    let (fire, fired) = tokio::sync::oneshot::channel::<()>();
    std::thread::Builder::new()
        .name("http-client-build-wait".into())
        .spawn(move || {
            if cancel_rx.recv_timeout(wait) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                _ = fire.send(());
            }
        })
        .map_err(|e| HttpError::Build(format!("spawn build wait timer: {e}")))?;
    Ok((
        Box::pin(async move {
            _ = fired.await;
        }),
        Some(cancel),
    ))
}

async fn await_build(
    mut rx: tokio::sync::watch::Receiver<Option<Built>>,
    wait: Duration,
) -> Result<reqwest::Client, HttpError> {
    let (fired, cancel_timer) = build_timer(wait)?;
    let ready = std::pin::pin!(rx.wait_for(Option::is_some));
    let outcome = futures_util::future::select(ready, fired).await;
    drop(cancel_timer);
    let built = match outcome {
        futures_util::future::Either::Left((ready, _)) => ready
            .map_err(|_| HttpError::Build("build thread exited".into()))?
            .clone(),
        futures_util::future::Either::Right(_) => {
            return Err(HttpError::Build(format!(
                "client build stalled after {wait:?}"
            )));
        }
    };
    match built {
        Some(Built::Client(client)) => Ok(client),
        Some(Built::Failed(e)) => Err(HttpError::Build(e)),
        Some(Built::Panicked(msg)) => Err(HttpError::Build(format!(
            "reqwest client build panicked: {msg}"
        ))),
        None => Err(HttpError::Build("build thread published no outcome".into())),
    }
}

/// Publishes the build outcome and clears `building` on every exit of the build
/// thread, so a thread that dies outside `catch_unwind` leaves the cell empty
/// and the next caller retries instead of joining a dead receiver.
struct BuildGuard {
    inner: Arc<Inner>,
    pool: Arc<Pool>,
    tx: tokio::sync::watch::Sender<Option<Built>>,
    built: Option<Built>,
}

impl BuildGuard {
    fn build(&self, tls: Tls) -> Built {
        #[cfg(test)]
        self.inner.run_build_hooks(&self.pool);
        self.inner.build_pool(tls)
    }
}

impl Drop for BuildGuard {
    fn drop(&mut self) {
        let pool = &self.pool;
        let mut building = pool
            .building
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(Built::Client(client)) = &self.built {
            drop(pool.client.set(client.clone()));
        }
        *building = None;
        if let Some(built) = self.built.take() {
            self.tx.send_replace(Some(built));
        }
        drop(building);
        #[cfg(test)]
        if let Some(done) = &self.inner.config.build_done {
            done.notify_one();
        }
    }
}

#[cfg(not(test))]
fn clock_now(_inner: &Inner) -> std::time::Instant {
    std::time::Instant::now()
}

#[cfg(test)]
fn clock_now(inner: &Inner) -> std::time::Instant {
    std::time::Instant::now()
        + *inner
            .skew
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Inner {
    fn pool(&self, tls: Tls, scope: &str) -> Arc<Pool> {
        match tls {
            Tls::Verify => Arc::clone(&self.secure),
            Tls::Insecure => Arc::clone(&self.insecure),
            Tls::Pinned(fp) => {
                let mut guard = self
                    .pinned
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let pinned = guard.entry(scope.to_owned()).or_default();
                let hit = pinned
                    .iter()
                    .position(|(k, _)| *k == fp)
                    .and_then(|i| pinned.remove(i));
                let entry = hit.unwrap_or_else(|| (fp, Arc::default()));
                let pool = Arc::clone(&entry.1);
                pinned.push_back(entry);
                if pinned.len() > MAX_PINNED_POOLS_PER_SCOPE {
                    pinned.pop_front();
                }
                drop(guard);
                pool
            }
        }
    }

    #[cfg(test)]
    fn run_build_hooks(&self, pool: &Pool) {
        pool.builds
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(gate) = &self.config.build_gate {
            _ = gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv();
        }
        let dies = &pool.dies;
        if dies
            .fetch_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |n| n.checked_sub(1),
            )
            .is_ok()
        {
            panic!("build thread killed outside catch_unwind");
        }
    }

    fn build_pool(&self, tls: Tls) -> Built {
        let cfg = &self.config;
        let built = std::panic::catch_unwind(|| {
            tls::ensure_crypto_provider();
            let b = reqwest_builder()
                .redirect(reqwest::redirect::Policy::none())
                .pool_max_idle_per_host(cfg.pool_max_idle_per_host)
                .pool_idle_timeout(cfg.pool_idle_timeout)
                .connect_timeout(cfg.connect_timeout);
            apply_tls(b, tls)
                .map_err(|e| e.to_string())?
                .build()
                .map_err(|e| HttpError::from(e).to_string())
        });
        match built {
            Ok(Ok(client)) => Built::Client(client),
            Ok(Err(e)) => Built::Failed(e),
            Err(payload) => Built::Panicked(
                payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_default(),
            ),
        }
    }
}

struct RedirectHop {
    method: reqwest::Method,
    url: url::Url,
    headers: HashMap<String, String>,
    raw_headers: Vec<(String, Vec<u8>)>,
    with_body: bool,
}

impl RedirectHop {
    fn apply_redirect_method(&mut self, status: u16) {
        if status == 303 && self.method != reqwest::Method::HEAD
            || matches!(status, 301 | 302) && self.method == reqwest::Method::POST
        {
            self.method = reqwest::Method::GET;
            self.with_body = false;
        }
        if !self.with_body {
            self.drop_headers(BODY_HEADERS);
        }
    }

    fn drop_headers(&mut self, names: &[&str]) {
        let listed = |k: &str| names.iter().any(|h| k.eq_ignore_ascii_case(h));
        self.headers.retain(|k, _| !listed(k));
        self.raw_headers.retain(|(k, _)| !listed(k));
    }

    fn keep_only(&mut self, names: &[&str]) {
        let listed = |k: &str| names.iter().any(|h| k.eq_ignore_ascii_case(h));
        self.headers.retain(|k, _| listed(k));
        self.raw_headers.retain(|(k, _)| listed(k));
    }
}

fn redirect_target(resp: &reqwest::Response, from: &url::Url) -> Option<url::Url> {
    resp.headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .and_then(|l| from.join(l).ok())
}

pub struct RequestBuilder {
    client: Client,
    method: reqwest::Method,
    url: String,
    headers: HashMap<String, String>,
    raw_headers: Vec<(String, Vec<u8>)>,
    query: Vec<(String, String)>,
    body: Option<Body>,
    insecure: bool,
    pin: Option<crate::tls_pin::Fingerprint>,
    pool_scope: Option<String>,
    timeout: Duration,
    max_body: Option<usize>,
    follow_redirects: bool,
    retry: Option<bool>,
    max_attempts: u32,
}

enum Body {
    Json(UpstreamJson),
    Form(Vec<(String, String)>),
    Bytes(Vec<u8>, &'static str),
    /// Raw body with no implied `Content-Type` — the caller's own headers carry
    /// it (used by the `http.request` capability, which relays a plugin's body
    /// and Content-Type header verbatim).
    Raw(Vec<u8>),
}

impl std::fmt::Debug for RequestBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestBuilder")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

impl RequestBuilder {
    #[must_use]
    pub fn append_header_bytes(mut self, k: impl Into<String>, v: impl Into<Vec<u8>>) -> Self {
        self.raw_headers.push((k.into(), v.into()));
        self
    }
    #[must_use]
    pub fn header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.headers.insert(k.into(), v.into());
        self
    }
    #[must_use]
    pub fn headers<I, K, V>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        self.headers
            .extend(headers.into_iter().map(|(k, v)| (k.into(), v.into())));
        self
    }
    #[must_use]
    pub fn bearer(self, token: impl AsRef<str>) -> Self {
        self.header("Authorization", format!("Bearer {}", token.as_ref()))
    }
    #[must_use]
    pub fn query(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.query.push((k.into(), v.into()));
        self
    }
    #[must_use]
    pub fn json(mut self, body: impl Serialize) -> Self {
        self.body = Some(Body::Json(
            serde_json::to_value(body).unwrap_or(UpstreamJson::Null),
        ));
        self
    }
    #[must_use]
    pub fn form(mut self, fields: Vec<(String, String)>) -> Self {
        self.body = Some(Body::Form(fields));
        self
    }
    #[must_use]
    pub fn bytes(mut self, b: Vec<u8>, content_type: &'static str) -> Self {
        self.body = Some(Body::Bytes(b, content_type));
        self
    }
    /// Set a raw body with no implied `Content-Type` (the caller's headers carry
    /// it). Used by the `http.request` capability to relay a plugin's body
    /// verbatim.
    #[must_use]
    pub fn raw_body(mut self, b: Vec<u8>) -> Self {
        self.body = Some(Body::Raw(b));
        self
    }
    #[must_use]
    pub const fn insecure(mut self, on: bool) -> Self {
        self.insecure = on;
        self
    }
    /// Trust only the certificate with this fingerprint. Requires an https URL;
    /// combining with [`insecure`](Self::insecure) fails with [`HttpError::Build`].
    #[must_use]
    pub const fn pin(mut self, fp: crate::tls_pin::Fingerprint) -> Self {
        self.pin = Some(fp);
        self
    }
    /// Owner of the pinned pool this request uses (e.g. the calling plugin);
    /// pool eviction stays within one scope.
    #[must_use]
    pub fn pool_scope(mut self, scope: impl Into<String>) -> Self {
        self.pool_scope = Some(scope.into());
        self
    }
    #[must_use]
    pub const fn timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }
    #[must_use]
    pub const fn no_timeout(self) -> Self {
        self.timeout(Duration::MAX)
    }
    /// Override the default 8 MiB response cap. Use for legitimate large
    /// payloads (binary releases, container images, backup archives).
    #[must_use]
    pub const fn max_body(mut self, n: usize) -> Self {
        self.max_body = Some(n);
        self
    }
    #[must_use]
    pub const fn follow_redirects(mut self, on: bool) -> Self {
        self.follow_redirects = on;
        self
    }
    #[must_use]
    pub const fn retry(mut self, on: bool) -> Self {
        self.retry = Some(on);
        self
    }
    #[must_use]
    pub fn max_attempts(mut self, n: u32) -> Self {
        self.max_attempts = n.max(1);
        self
    }

    fn retry_enabled(&self) -> bool {
        self.retry.unwrap_or_else(|| idempotent(&self.method))
    }

    fn with_timeout_ms(&self, e: HttpError, total_applied: bool) -> HttpError {
        let HttpError::Timeout {
            connect,
            after_ms: None,
        } = e
        else {
            return e;
        };
        let limit = if connect {
            Some(self.client.inner.config.connect_timeout)
        } else {
            total_applied.then_some(self.timeout)
        };
        HttpError::Timeout {
            connect,
            after_ms: limit.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        }
    }

    async fn dispatch(
        &self,
        extra_headers: &[(&str, &str)],
        apply_timeout: bool,
    ) -> Result<reqwest::Response, HttpError> {
        let deadline = apply_timeout
            .then(|| clock_now(&self.client.inner).checked_add(self.timeout))
            .flatten();
        let attempts = if self.retry_enabled() {
            self.max_attempts
        } else {
            1
        };
        let mut attempt = 1;
        loop {
            #[cfg(test)]
            self.client
                .inner
                .attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let result = self
                .dispatch_once(extra_headers, deadline)
                .await
                .map_err(|e| self.with_timeout_ms(e, deadline.is_some()));
            if attempt >= attempts {
                return result;
            }
            let delay = match &result {
                Ok(resp) if transient_status(resp.status().as_u16()) => {
                    retry_after(resp.headers()).unwrap_or_else(|| backoff(attempt))
                }
                Err(HttpError::Timeout { .. }) => backoff(attempt),
                Err(HttpError::Connect(e)) if transient_error(e) => backoff(attempt),
                Ok(_) | Err(_) => return result,
            };
            if let Some(d) = deadline {
                let left = d.saturating_duration_since(clock_now(&self.client.inner));
                if delay >= left {
                    return result;
                }
            }
            drop(result);
            #[cfg(test)]
            if let Some(delays) = &self.client.inner.retry_delays {
                delays
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(delay);
                attempt += 1;
                continue;
            }
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    async fn build_request(
        &self,
        hop: &RedirectHop,
        timeout: Option<Duration>,
    ) -> Result<reqwest::RequestBuilder, HttpError> {
        let RedirectHop {
            method,
            url,
            headers,
            raw_headers,
            with_body,
        } = hop;
        let tls = match (self.pin, self.insecure) {
            (Some(_), true) => {
                return Err(HttpError::Build(
                    "pin and insecure are mutually exclusive".into(),
                ));
            }
            (Some(_), false) if url.scheme() != "https" => {
                return Err(HttpError::Build("pin requires an https URL".into()));
            }
            (Some(fp), false) => Tls::Pinned(fp),
            (None, true) => Tls::Insecure,
            (None, false) => Tls::Verify,
        };
        let scope = self.pool_scope.as_deref().unwrap_or_default();
        let client = self.client.pool_for(tls, scope, timeout).await?;
        let mut req = client.request(method.clone(), url.clone());
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let mut raw = reqwest::header::HeaderMap::new();
        for (k, v) in raw_headers {
            let name = reqwest::header::HeaderName::from_bytes(k.as_bytes())
                .map_err(|e| HttpError::InvalidUrl(format!("bad header name '{k}': {e}")))?;
            let value = reqwest::header::HeaderValue::from_bytes(v)
                .map_err(|e| HttpError::InvalidUrl(format!("bad header value for '{k}': {e}")))?;
            raw.append(name, value);
        }
        if !raw.is_empty() {
            req = req.headers(raw);
        }
        match self.body.as_ref().filter(|_| *with_body) {
            Some(Body::Json(v)) => {
                req = req.header("Content-Type", "application/json").json(v);
            }
            Some(Body::Form(f)) => {
                req = req.form(f);
            }
            Some(Body::Bytes(b, ct)) => {
                req = req.header("Content-Type", *ct).body(b.clone());
            }
            Some(Body::Raw(b)) => {
                req = req.body(b.clone());
            }
            None => {}
        }
        if let Some(t) = timeout {
            req = req.timeout(t);
        }
        Ok(req)
    }

    async fn dispatch_once(
        &self,
        extra_headers: &[(&str, &str)],
        deadline: Option<std::time::Instant>,
    ) -> Result<reqwest::Response, HttpError> {
        let mut hop = self.first_hop(extra_headers)?;
        for _ in 0..=MAX_REDIRECTS {
            let hop_timeout = self.hop_timeout(deadline)?;
            #[cfg(test)]
            if let Some(t) = &self.client.inner.hop_timeouts {
                t.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(hop_timeout);
            }
            let resp = self.build_request(&hop, hop_timeout).await?.send().await?;
            #[cfg(test)]
            if let Some(cost) = self.client.inner.hop_cost {
                *self
                    .client
                    .inner
                    .skew
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) += cost;
            }
            let status = resp.status().as_u16();
            if !self.follow_redirects || !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok(resp);
            }
            let Some(next) = redirect_target(&resp, &hop.url) else {
                return Ok(resp);
            };
            check_redirect_scheme(&hop.url, &next)?;
            hop.apply_redirect_method(status);
            let cross_origin = !same_origin(&hop.url, &next);
            if cross_origin && hop.with_body && self.body.is_some() {
                return Err(HttpError::Redirect(format!(
                    "refused {status} redirect to {}: would replay the request body cross-origin",
                    next.origin().ascii_serialization()
                )));
            }
            if cross_origin {
                hop.keep_only(CROSS_ORIGIN_SAFE_HEADERS);
            }
            hop.url = next;
        }
        Err(HttpError::Redirect(format!(
            "more than {MAX_REDIRECTS} redirects"
        )))
    }

    fn first_hop(&self, extra_headers: &[(&str, &str)]) -> Result<RedirectHop, HttpError> {
        let mut url =
            url::Url::parse(&self.url).map_err(|e| HttpError::InvalidUrl(e.to_string()))?;
        if !self.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&self.query);
        }
        let mut headers = self.headers.clone();
        for (k, v) in extra_headers {
            headers.insert((*k).to_owned(), (*v).to_owned());
        }
        Ok(RedirectHop {
            method: self.method.clone(),
            url,
            headers,
            raw_headers: self.raw_headers.clone(),
            with_body: true,
        })
    }

    fn hop_timeout(
        &self,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<Duration>, HttpError> {
        let Some(d) = deadline else {
            return Ok(None);
        };
        let left = d.saturating_duration_since(clock_now(&self.client.inner));
        if left.is_zero() {
            return Err(HttpError::Redirect(format!(
                "timeout of {:?} exhausted while following redirects",
                self.timeout
            )));
        }
        Ok(Some(left))
    }

    /// Stream the response body unbuffered. Unlike [`send`](Self::send) /
    /// [`send_bytes`](Self::send_bytes) this applies **no** `max_body` cap and
    /// **no** total-request timeout — it is the terminal for SSE / chunked
    /// upstreams (model token streams, log tails). The caller checks
    /// [`StreamResponse::status`] and drains [`StreamResponse::bytes_stream`].
    pub async fn send_stream(self) -> Result<StreamResponse, HttpError> {
        let resp = self.dispatch(&[], false).await?;
        let status = resp.status().as_u16();
        let headers = flatten_headers(resp.headers());
        Ok(StreamResponse {
            status,
            headers,
            inner: resp,
        })
    }

    /// Send and collect the body as raw bytes. Use for binary downloads
    /// (release assets, checksums, archives). Status / headers / size cap
    /// behavior mirror [`send`](Self::send).
    pub async fn send_bytes(self) -> Result<BytesResponse, HttpError> {
        let resp = self.dispatch(&[], true).await?;
        let status = resp.status().as_u16();
        let headers = flatten_headers(resp.headers());
        let header_pairs = header_pairs(resp.headers());
        let bytes = read_capped(resp, self.max_body.unwrap_or(MAX_RESPONSE_BYTES)).await?;
        if !(200..300).contains(&status) {
            let summary =
                error_summary(&String::from_utf8_lossy(bytes.get(..256).unwrap_or(&bytes)));
            return Err(HttpError::Status {
                status,
                summary: summary.clone(),
                response: Box::new(Response {
                    status,
                    headers,
                    body: ResponseBody::Text { text: summary },
                }),
            });
        }
        Ok(BytesResponse {
            status,
            header_pairs,
            headers,
            body: bytes,
        })
    }

    /// Send and collect the body as raw bytes for **any** status — unlike
    /// [`send`](Self::send) / [`send_bytes`](Self::send_bytes) a non-2xx status
    /// is NOT an error; the caller inspects [`BytesResponse::status`] itself.
    /// This is the terminal a transparent proxy needs (the `http.request`
    /// capability): it must relay 4xx/5xx to the delegating plugin verbatim so
    /// the plugin's own client applies its status semantics. The `max_body` cap
    /// still applies.
    pub async fn send_raw(self) -> Result<BytesResponse, HttpError> {
        let max = self.max_body.unwrap_or(MAX_RESPONSE_BYTES);
        let resp = self.dispatch(&[], true).await?;
        let status = resp.status().as_u16();
        let headers = flatten_headers(resp.headers());
        let header_pairs = header_pairs(resp.headers());
        let bytes = read_capped(resp, max).await?;
        Ok(BytesResponse {
            status,
            headers,
            header_pairs,
            body: bytes,
        })
    }

    pub async fn send(self) -> Result<Response, HttpError> {
        let default_accept =
            !self.headers.contains_key("Accept") && !self.headers.contains_key("accept");
        let accept: &[(&str, &str)] = if default_accept {
            &[("Accept", "application/json")]
        } else {
            &[]
        };
        let resp = self.dispatch(accept, true).await?;
        let status = resp.status().as_u16();
        let headers = flatten_headers(resp.headers());

        let bytes = read_capped(resp, self.max_body.unwrap_or(MAX_RESPONSE_BYTES)).await?;
        let body = ResponseBody::from_bytes(&bytes);
        let response = Response {
            status,
            headers,
            body,
        };

        if !(200..300).contains(&status) {
            return Err(HttpError::Status {
                status,
                summary: response.summary(),
                response: Box::new(response),
            });
        }
        Ok(response)
    }
}

#[derive(Debug, Clone, Default)]
pub struct RawRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: Option<u64>,
    pub insecure: bool,
    pub retry: Option<bool>,
    pub connect_timeout_ms: Option<u64>,
    pub pin: Option<crate::tls_pin::Fingerprint>,
    pub pool_scope: Option<String>,
}

/// Response from [`RequestBuilder::send_bytes`]. Body is the raw byte stream.
#[derive(Debug, Clone)]
pub struct BytesResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    /// Every header in wire order with repeats kept (`Set-Cookie`); filled by
    /// [`RequestBuilder::send_raw`] only.
    pub header_pairs: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub struct StreamResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    inner: reqwest::Response,
}

impl std::fmt::Debug for StreamResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl StreamResponse {
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    #[must_use]
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Drain the entire body to a String. For error bodies on a non-2xx
    /// status — do not use on a long-lived stream you mean to consume chunk
    /// by chunk (that is what [`bytes_stream`](Self::bytes_stream) is for).
    pub async fn text(self) -> Result<String, HttpError> {
        Ok(self.inner.text().await?)
    }

    /// The unbuffered body as a stream of byte chunks. Each item is one
    /// transport chunk or a transport error; no `max_body` cap applies.
    pub fn bytes_stream(self) -> impl Stream<Item = Result<Vec<u8>, HttpError>> {
        self.inner
            .bytes_stream()
            .map(|r| r.map(|b| b.to_vec()).map_err(HttpError::from))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub status: u16,
    pub headers: HashMap<String, String>,
    #[serde(flatten)]
    pub body: ResponseBody,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ResponseBody {
    Json { json: UpstreamJson },
    Text { text: String },
}

impl ResponseBody {
    fn from_bytes(b: &[u8]) -> Self {
        if !b.is_empty()
            && let Ok(v) = serde_json::from_slice::<UpstreamJson>(b)
        {
            return Self::Json { json: v };
        }
        Self::Text {
            text: String::from_utf8_lossy(b).into_owned(),
        }
    }
}

impl Response {
    pub fn json<T: for<'de> Deserialize<'de>>(&self) -> Result<T, HttpError> {
        match &self.body {
            ResponseBody::Json { json } => {
                serde_json::from_value(json.clone()).map_err(|e| HttpError::Decode(e.to_string()))
            }
            ResponseBody::Text { text } => {
                serde_json::from_str(text).map_err(|e| HttpError::Decode(e.to_string()))
            }
        }
    }
    #[must_use]
    pub fn text(&self) -> String {
        match &self.body {
            ResponseBody::Json { json } => json.to_string(),
            ResponseBody::Text { text } => text.clone(),
        }
    }
    fn summary(&self) -> String {
        error_summary(&self.text())
    }
}

fn error_summary(body: &str) -> String {
    let cut = body.floor_char_boundary(256);
    let scrubbed = scrub::scrub_line(body.get(..cut).unwrap_or(body)).into_owned();
    if cut < body.len() {
        format!("{scrubbed}…")
    } else {
        scrubbed
    }
}

#[must_use]
pub fn redact_url(raw: &str) -> String {
    url::Url::parse(raw).map_or_else(
        |_| raw.split(['?', '#']).next().unwrap_or_default().to_owned(),
        |mut u| {
            u.set_query(None);
            u.set_fragment(None);
            u.set_username("")
                .and_then(|()| u.set_password(None))
                .unwrap_or_default();
            u.to_string()
        },
    )
}

fn with_connect_timeout(ms: u64) -> Client {
    static CLIENTS: std::sync::OnceLock<std::sync::Mutex<HashMap<u64, Client>>> =
        std::sync::OnceLock::new();
    CLIENTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(ms)
        .or_insert_with(|| {
            Client::builder()
                .connect_timeout(Duration::from_millis(ms))
                .build()
        })
        .clone()
}

fn backoff(attempt: u32) -> Duration {
    let exp = RETRY_BASE_DELAY.saturating_mul(1 << attempt.saturating_sub(1).min(16));
    let capped = exp.min(RETRY_MAX_DELAY);
    let ms = u64::try_from(capped.as_millis()).unwrap_or(u64::MAX);
    Duration::from_millis(ms / 2 + rand::random_range(0..=ms / 2))
}

fn retry_after(h: &reqwest::header::HeaderMap) -> Option<Duration> {
    h.get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(|secs| Duration::from_secs(secs).min(MAX_RETRY_AFTER))
}

const BODY_HEADERS: &[&str] = &[
    "content-length",
    "content-encoding",
    "transfer-encoding",
    "content-type",
];

/// Scheme, host and effective port; `https://h` and `https://h:443` match.
fn same_origin(a: &url::Url, b: &url::Url) -> bool {
    a.origin() == b.origin()
}

fn check_redirect_scheme(from: &url::Url, to: &url::Url) -> Result<(), HttpError> {
    if !matches!(to.scheme(), "http" | "https") {
        return Err(HttpError::Redirect(format!(
            "refused redirect to scheme '{}'",
            to.scheme()
        )));
    }
    if from.scheme() == "https" && to.scheme() == "http" {
        return Err(HttpError::Redirect("refused https→http redirect".into()));
    }
    Ok(())
}

async fn read_capped(resp: reqwest::Response, limit: usize) -> Result<Vec<u8>, HttpError> {
    read_within(resp, limit)
        .await?
        .ok_or(HttpError::ResponseTooLarge { limit })
}

pub async fn read_within(
    mut resp: reqwest::Response,
    limit: usize,
) -> reqwest::Result<Option<Vec<u8>>> {
    if resp
        .content_length()
        .is_some_and(|n| u64::try_from(limit).is_ok_and(|limit| n > limit))
    {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(
        resp.content_length()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
    );
    while let Some(chunk) = resp.chunk().await? {
        if out.len() + chunk.len() > limit {
            return Ok(None);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(Some(out))
}

fn header_pairs(h: &reqwest::header::HeaderMap) -> Vec<(String, String)> {
    h.iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
        .collect()
}

fn flatten_headers(h: &reqwest::header::HeaderMap) -> HashMap<String, String> {
    let mut out = HashMap::with_capacity(h.len());
    for (k, v) in h {
        let v = v.to_str().unwrap_or("").to_owned();
        out.entry(k.as_str().to_owned())
            .and_modify(|prev: &mut String| {
                prev.push_str(", ");
                prev.push_str(&v);
            })
            .or_insert(v);
    }
    out
}

#[cfg(test)]
/// The build thread blocks until the returned sender sends or drops;
/// `Notify` fires once the outcome is published.
pub(crate) fn gated_client(
    build_wait: Option<Duration>,
) -> (
    Client,
    std::sync::mpsc::Sender<()>,
    Arc<tokio::sync::Notify>,
) {
    let (gate, gate_rx) = std::sync::mpsc::channel();
    let done = Arc::new(tokio::sync::Notify::new());
    let mut b = Client::builder();
    b.config.build_gate = Some(Arc::new(std::sync::Mutex::new(gate_rx)));
    b.config.build_done = Some(Arc::clone(&done));
    if let Some(wait) = build_wait {
        b.config.build_wait = wait;
    }
    (b.build(), gate, done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn block_on<F: Future>(fut: F) -> F::Output {
        struct Unpark(std::thread::Thread);
        impl std::task::Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cx = std::task::Context::from_waker(&waker);
        let mut fut = std::pin::pin!(fut);
        loop {
            if let std::task::Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
                return out;
            }
            std::thread::park();
        }
    }

    #[tokio::test]
    async fn a_cancelled_build_is_awaited_not_restarted() {
        let (client, gate, _done) = gated_client(None);
        let mut first = Box::pin(client.pool(false, None));
        let pending =
            std::future::poll_fn(|cx| std::task::Poll::Ready(first.as_mut().poll(cx).is_pending()))
                .await;
        assert!(pending, "first caller is mid-build");
        drop(first);
        gate.send(()).unwrap();
        drop(gate);
        let (a, b) = tokio::join!(client.pool(false, None), client.pool(false, None));
        a.unwrap();
        b.unwrap();
        client.pool(false, None).await.unwrap();
        let builds = client
            .inner
            .secure
            .builds
            .load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(builds, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_build_times_out_then_later_calls_succeed() {
        let (client, gate, done) = gated_client(Some(Duration::from_millis(50)));
        let err = client.pool(false, None).await.unwrap_err();
        assert!(err.to_string().contains("stalled after 50ms"), "{err}");
        gate.send(()).unwrap();
        done.notified().await;
        assert!(client.inner.secure.client.get().is_some());
        client.pool(false, None).await.unwrap();
        let builds = client
            .inner
            .secure
            .builds
            .load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(builds, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_short_request_timeout_bounds_the_build_wait() {
        let (client, _gate, _done) = gated_client(None);
        let err = client
            .pool(false, Some(Duration::from_millis(50)))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("stalled after 50ms"), "{err}");
    }

    #[tokio::test]
    async fn a_dead_build_thread_is_retried() {
        let client = Client::new();
        client
            .inner
            .secure
            .dies
            .store(1, std::sync::atomic::Ordering::SeqCst);
        assert!(client.pool(false, None).await.is_err());
        client.pool(false, None).await.unwrap();
        let builds = client
            .inner
            .secure
            .builds
            .load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(builds, 2);
    }

    #[test]
    fn a_runtime_without_timers_bounds_the_build_wait_on_a_thread() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let (client, _gate, _done) = gated_client(None);
        let err = rt
            .block_on(client.pool(false, Some(Duration::ZERO)))
            .unwrap_err();
        assert!(err.to_string().contains("stalled after 0ns"), "{err}");
    }

    #[test]
    fn pool_builds_without_a_tokio_runtime() {
        assert!(tokio::runtime::Handle::try_current().is_err());
        block_on(Client::new().pool(false, None)).unwrap();
    }

    async fn flaky(server: &MockServer, verb: &str, first: ResponseTemplate, fails: u64) {
        Mock::given(method(verb))
            .respond_with(first)
            .up_to_n_times(fails)
            .mount(server)
            .await;
        Mock::given(method(verb))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn get_retries_transient_status_then_succeeds() {
        let server = MockServer::start().await;
        flaky(&server, "GET", ResponseTemplate::new(503), 2).await;
        let resp = Client::new().get(server.uri()).send().await.unwrap();
        assert_eq!(resp.status, 200);
    }

    #[tokio::test]
    async fn retry_gives_up_after_max_attempts() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(502))
            .expect(2)
            .mount(&server)
            .await;
        let err = Client::new()
            .get(server.uri())
            .max_attempts(2)
            .send()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::Status { status: 502, .. }));
    }

    async fn delays_before_success(status: u16, retry_after: &str) -> Vec<Duration> {
        let server = MockServer::start().await;
        flaky(
            &server,
            "GET",
            ResponseTemplate::new(status).insert_header("Retry-After", retry_after),
            1,
        )
        .await;
        let client = Client {
            inner: Arc::new(Inner {
                retry_delays: Some(std::sync::Mutex::default()),
                ..Default::default()
            }),
        };
        let resp = client.get(server.uri()).no_timeout().send().await.unwrap();
        assert_eq!(resp.status, 200);
        client
            .inner
            .retry_delays
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn too_many_requests_honors_retry_after() {
        let delays = delays_before_success(429, "1").await;
        assert_eq!(delays.len(), 1);
        assert!(delays[0] >= Duration::from_secs(1));
    }

    #[tokio::test]
    async fn retry_after_is_capped_without_a_deadline() {
        assert_eq!(delays_before_success(503, "86400").await, [MAX_RETRY_AFTER]);
    }

    #[tokio::test]
    async fn refused_connection_is_transient() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        tls::ensure_crypto_provider();
        let err = reqwest_builder()
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap_err();
        assert!(transient_error(&err), "got: {err:?}");
    }

    #[tokio::test]
    async fn dropped_connection_is_retried_by_the_upstream_client() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&accepts);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                drop(tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await);
            }
        });
        let upstream = upstream_api_client(UpstreamApi {
            headers: reqwest::header::HeaderMap::new(),
            tls: Tls::Verify,
            timeout: Duration::from_secs(5),
            cookie_store: false,
        })
        .unwrap();
        let err = upstream
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap_err();
        assert!(transient_error(&err), "got: {err:?}");
        assert_eq!(
            accepts.load(std::sync::atomic::Ordering::SeqCst),
            usize::try_from(DEFAULT_MAX_ATTEMPTS).unwrap()
        );
    }

    async fn raw_server(response: &'static [u8]) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            drop(tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await);
            drop(tokio::io::AsyncWriteExt::write_all(&mut sock, response).await);
            std::future::pending::<()>().await;
        });
        format!("http://{addr}/")
    }

    async fn read_raw(response: &'static [u8], limit: usize) -> Option<Vec<u8>> {
        tls::ensure_crypto_provider();
        let url = raw_server(response).await;
        let client = reqwest_builder().build().unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            read_within(client.get(url).send().await.unwrap(), limit).await
        })
        .await
        .unwrap()
        .unwrap()
    }

    #[tokio::test]
    async fn read_within_rejects_a_declared_length_over_the_limit_before_the_body() {
        let body = read_raw(b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\n", 8).await;
        assert_eq!(body, None);
    }

    #[tokio::test]
    async fn read_within_rejects_a_stream_that_overflows_on_a_later_chunk() {
        let body = read_raw(
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\n{\"dat\r\nb\r\na\":[1,2,3]}\r\n0\r\n\r\n",
            8,
        )
        .await;
        assert_eq!(body, None);
    }

    #[tokio::test]
    async fn read_within_accepts_a_stream_of_exactly_the_limit() {
        let body = read_raw(
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n4\r\nabcd\r\n4\r\nefgh\r\n0\r\n\r\n",
            8,
        )
        .await;
        assert_eq!(body.as_deref(), Some(b"abcdefgh".as_slice()));
    }

    #[tokio::test]
    async fn read_within_rejects_a_stream_one_byte_over_the_limit() {
        let body = read_raw(
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n4\r\nabcd\r\n5\r\nefghi\r\n0\r\n\r\n",
            8,
        )
        .await;
        assert_eq!(body, None);
    }

    #[tokio::test]
    async fn read_within_accepts_a_declared_length_of_exactly_the_limit() {
        let body = read_raw(b"HTTP/1.1 200 OK\r\ncontent-length: 8\r\n\r\nabcdefgh", 8).await;
        assert_eq!(body.as_deref(), Some(b"abcdefgh".as_slice()));
    }

    #[tokio::test]
    async fn post_not_retried_by_default() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
        let err = Client::new().post(server.uri()).send().await.unwrap_err();
        assert!(matches!(err, HttpError::Status { status: 503, .. }));
    }

    #[tokio::test]
    async fn post_retries_when_opted_in() {
        let server = MockServer::start().await;
        flaky(&server, "POST", ResponseTemplate::new(503), 1).await;
        let resp = Client::new()
            .post(server.uri())
            .retry(true)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
    }

    #[tokio::test]
    async fn raw_request_carries_retry_flag() {
        let server = MockServer::start().await;
        flaky(&server, "POST", ResponseTemplate::new(504), 1).await;
        let resp = Client::new()
            .raw_request(RawRequest {
                method: "POST".into(),
                url: server.uri(),
                retry: Some(true),
                connect_timeout_ms: Some(2000),
                ..Default::default()
            })
            .unwrap()
            .send_raw()
            .await
            .unwrap();
        assert_eq!(resp.status, 200);
    }

    #[tokio::test]
    async fn retries_stay_within_total_deadline() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "3600"))
            .mount(&server)
            .await;
        let client = Client {
            inner: Arc::new(Inner {
                retry_delays: Some(std::sync::Mutex::default()),
                ..Default::default()
            }),
        };
        let err = client
            .get(server.uri())
            .timeout(MAX_RETRY_AFTER / 2)
            .max_attempts(10)
            .send()
            .await
            .unwrap_err();
        assert!(
            matches!(err, HttpError::Status { status: 429, .. }),
            "{err}"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
        assert!(
            client
                .inner
                .retry_delays
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn connect_error_is_retried_within_deadline() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let client = Client {
            inner: Arc::new(Inner {
                retry_delays: Some(std::sync::Mutex::default()),
                ..Default::default()
            }),
        };
        let err = client
            .get(format!("http://127.0.0.1:{port}/"))
            .timeout(Duration::from_mins(1))
            .send()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::Connect(_)));
        assert!(
            client
                .inner
                .attempts
                .load(std::sync::atomic::Ordering::SeqCst)
                >= 2
        );
    }

    #[tokio::test]
    async fn get_returns_parsed_json() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/items"))
            .and(query_param("page", "1"))
            .and(header("Authorization", "Bearer abc"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": true})))
            .mount(&server)
            .await;

        let c = Client::new();
        let r = c
            .get(format!("{}/items", server.uri()))
            .bearer("abc")
            .query("page", "1")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        let v: UpstreamJson = r.json().unwrap();
        assert_eq!(v["ok"], true);
    }

    #[tokio::test]
    async fn post_with_json_body() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/items"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": 7})))
            .mount(&server)
            .await;
        let r = Client::new()
            .post(format!("{}/items", server.uri()))
            .json(serde_json::json!({"name": "a"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 201);
    }

    #[tokio::test]
    async fn non_2xx_returns_status_error_with_envelope() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/missing"))
            .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
            .mount(&server)
            .await;
        let err = Client::new()
            .get(format!("{}/missing", server.uri()))
            .send()
            .await
            .unwrap_err();
        let HttpError::Status {
            status, response, ..
        } = err
        else {
            panic!("expected Status");
        };
        assert_eq!(status, 404);
        assert_eq!(response.status, 404);
        assert!(matches!(response.body, ResponseBody::Text { .. }));
    }

    #[tokio::test]
    async fn put_patch_delete_dispatch_correct_methods() {
        let server = MockServer::start().await;
        for m in ["PUT", "PATCH", "DELETE"] {
            Mock::given(method(m))
                .and(path("/resource"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"m": m})))
                .mount(&server)
                .await;
        }
        let c = Client::new();
        let url = format!("{}/resource", server.uri());
        assert_eq!(c.put(&url).send().await.unwrap().status, 200);
        assert_eq!(c.patch(&url).send().await.unwrap().status, 200);
        assert_eq!(c.delete(&url).send().await.unwrap().status, 200);
    }

    #[tokio::test]
    async fn headers_iter_applies_multiple_headers() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/h"))
            .and(header("X-A", "1"))
            .and(header("X-B", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_string(""))
            .mount(&server)
            .await;
        let r = Client::new()
            .get(format!("{}/h", server.uri()))
            .headers([("X-A", "1"), ("X-B", "2")])
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
    }

    #[tokio::test]
    async fn append_header_bytes_keeps_repeats_and_non_utf8() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = sock.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            buf
        });
        Client::new()
            .get(format!("http://{addr}/h"))
            .append_header_bytes("x-a", b"1".to_vec())
            .append_header_bytes("x-a", b"2".to_vec())
            .append_header_bytes("x-b", vec![0xe9])
            .send_raw()
            .await
            .unwrap();
        let req = server.await.unwrap();
        let has = |needle: &[u8]| req.windows(needle.len()).any(|w| w == needle);
        assert!(has(b"x-a: 1\r\n"));
        assert!(has(b"x-a: 2\r\n"));
        assert!(has(b"x-b: \xe9\r\n"));
    }

    #[tokio::test]
    async fn form_body_is_url_encoded() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/f"))
            .and(wiremock::matchers::body_string("k=v&x=y"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&server)
            .await;
        let r = Client::new()
            .post(format!("{}/f", server.uri()))
            .form(vec![("k".into(), "v".into()), ("x".into(), "y".into())])
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
    }

    #[tokio::test]
    async fn bytes_body_uses_supplied_content_type() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/b"))
            .and(header("Content-Type", "application/octet-stream"))
            .and(wiremock::matchers::body_bytes(vec![1u8, 2, 3]))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&server)
            .await;
        let r = Client::new()
            .post(format!("{}/b", server.uri()))
            .bytes(vec![1, 2, 3], "application/octet-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
    }

    #[tokio::test]
    async fn unanswered_request_is_a_timeout_with_its_limit() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = Client::new();
        client.pool(false, None).await.unwrap();
        let err = client
            .get(format!("http://127.0.0.1:{port}/?apikey=SECRET"))
            .timeout(Duration::from_millis(20))
            .retry(false)
            .send()
            .await
            .unwrap_err();
        drop(listener);
        assert!(err.is_timeout() && !err.is_connect(), "{err:?}");
        assert_eq!(err.to_string(), "request timed out after 20ms");
    }

    #[test]
    fn timeout_text_names_the_phase_and_limit() {
        let t = |connect, after_ms| HttpError::Timeout { connect, after_ms }.to_string();
        assert_eq!(t(false, Some(5)), "request timed out after 5ms");
        assert_eq!(t(true, Some(7)), "connect timed out after 7ms");
        assert_eq!(t(false, None), "request timed out");
    }

    #[tokio::test]
    async fn refused_connection_names_the_cause() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let err = Client::new()
            .get(format!("http://127.0.0.1:{port}/"))
            .retry(false)
            .send()
            .await
            .unwrap_err();
        assert!(err.is_connect() && !err.is_timeout(), "{err:?}");
        let text = err.to_string().to_lowercase();
        assert!(text.starts_with("connect failed: "), "{text}");
        assert!(text.contains("refused"), "{text}");
    }

    #[tokio::test]
    async fn transport_error_does_not_leak_query_secrets() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let err = Client::new()
            .get(format!("http://127.0.0.1:{port}/api?apikey=SECRET"))
            .query("token", "SECRET")
            .send()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::Connect(_)));
        assert!(!format!("{err}").contains("SECRET"), "{err}");
        assert!(!format!("{err:?}").contains("SECRET"), "{err:?}");
    }

    #[tokio::test]
    async fn invalid_url_returns_invalid_url_error() {
        let err = Client::new().get("not a url").send().await.unwrap_err();
        assert!(matches!(err, HttpError::InvalidUrl(_)));
    }

    #[tokio::test]
    async fn response_too_large_when_body_exceeds_cap() {
        let server = MockServer::start().await;
        let big = "x".repeat(1024);
        Mock::given(method("GET"))
            .and(path("/big"))
            .respond_with(ResponseTemplate::new(200).set_body_string(big))
            .mount(&server)
            .await;
        let err = Client::new()
            .get(format!("{}/big", server.uri()))
            .max_body(100)
            .send()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::ResponseTooLarge { .. }));
    }

    #[tokio::test]
    async fn send_bytes_returns_raw_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/bin"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![9u8, 8, 7]))
            .mount(&server)
            .await;
        let r = Client::new()
            .get(format!("{}/bin", server.uri()))
            .send_bytes()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, vec![9, 8, 7]);
    }

    #[tokio::test]
    async fn send_bytes_status_error_on_non_2xx() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/nope"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let err = Client::new()
            .get(format!("{}/nope", server.uri()))
            .send_bytes()
            .await
            .unwrap_err();
        let HttpError::Status { status, .. } = err else {
            panic!("expected Status");
        };
        assert_eq!(status, 500);
    }

    #[tokio::test]
    async fn send_bytes_too_large_when_over_cap() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/big2"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0u8; 1024]))
            .mount(&server)
            .await;
        let err = Client::new()
            .get(format!("{}/big2", server.uri()))
            .max_body(10)
            .send_bytes()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::ResponseTooLarge { .. }));
    }

    fn reply_once(listener: &std::net::TcpListener, reply: &str) {
        use std::io::{Read, Write};
        let Ok((mut sock, _)) = listener.accept() else {
            return;
        };
        let mut buf = [0u8; 1024];
        if sock.read(&mut buf).is_ok() && sock.write_all(reply.as_bytes()).is_ok() {
            sock.flush().ok();
        }
    }

    fn chunked_reply(chunks: usize) -> String {
        let mut reply = String::from("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        for _ in 0..chunks {
            _ = write!(reply, "40\r\n{}\r\n", "y".repeat(64));
        }
        reply.push_str("0\r\n\r\n");
        reply
    }

    #[tokio::test]
    async fn send_raw_caps_chunked_body_without_content_length() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || reply_once(&listener, &chunked_reply(4)));
        let err = Client::new()
            .get(format!("http://{addr}/"))
            .max_body(100)
            .send_raw()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::ResponseTooLarge { limit: 100 }));
    }

    #[tokio::test]
    async fn insecure_and_timeout_builders_compose() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/x"))
            .respond_with(ResponseTemplate::new(200).set_body_string(""))
            .mount(&server)
            .await;
        let client = Client::new();
        client.ready(true).await.unwrap();
        let r = client
            .get(format!("{}/x", server.uri()))
            .insecure(true)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
    }

    #[test]
    fn response_summary_scrubs_secrets() {
        let r = Response {
            status: 401,
            headers: HashMap::new(),
            body: ResponseBody::Text {
                text: r#"{"token":"s3cr3t","msg":"denied"}"#.into(),
            },
        };
        let s = r.summary();
        assert!(!s.contains("s3cr3t"), "{s}");
        assert!(s.contains("denied"), "{s}");
    }

    #[test]
    fn response_summary_truncates_on_char_boundary() {
        let r = Response {
            status: 500,
            headers: HashMap::new(),
            body: ResponseBody::Text {
                text: "é".repeat(200),
            },
        };
        assert!(r.summary().ends_with('…'));
    }

    #[test]
    fn redact_url_drops_query_and_userinfo() {
        assert_eq!(
            redact_url("wss://u:pw@h.lan:8443/ws?token=abc#f"),
            "wss://h.lan:8443/ws"
        );
        assert_eq!(redact_url("not a url?key=1"), "not a url");
    }

    #[test]
    fn response_summary_truncates_long_text() {
        let long = "a".repeat(300);
        let r = Response {
            status: 200,
            headers: HashMap::new(),
            body: ResponseBody::Text { text: long },
        };
        let s = r.summary();
        assert!(s.ends_with('…'));
        assert_eq!(s.chars().count(), 257);
    }

    #[test]
    fn response_json_decodes_text_body_holding_json() {
        let r = Response {
            status: 200,
            headers: HashMap::new(),
            body: ResponseBody::Text {
                text: r#"{"n":42}"#.into(),
            },
        };
        let v: UpstreamJson = r.json().unwrap();
        assert_eq!(v["n"], 42);
    }

    #[test]
    fn response_json_decode_error_when_invalid() {
        let r = Response {
            status: 200,
            headers: HashMap::new(),
            body: ResponseBody::Text {
                text: "not json".into(),
            },
        };
        let res: Result<UpstreamJson, _> = r.json();
        assert!(matches!(res, Err(HttpError::Decode(_))));
    }

    #[test]
    fn response_text_serializes_json_body() {
        let r = Response {
            status: 200,
            headers: HashMap::new(),
            body: ResponseBody::Json {
                json: serde_json::json!({"a": 1}),
            },
        };
        assert_eq!(r.text(), r#"{"a":1}"#);
    }

    #[tokio::test]
    async fn text_response_when_not_json() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/raw"))
            .respond_with(ResponseTemplate::new(200).set_body_string("hello"))
            .mount(&server)
            .await;
        let r = Client::new()
            .get(format!("{}/raw", server.uri()))
            .send()
            .await
            .unwrap();
        assert!(matches!(r.body, ResponseBody::Text { .. }));
        assert_eq!(r.text(), "hello");
    }

    async fn redirect_to(from: &MockServer, to: String, code: u16) {
        Mock::given(path("/start"))
            .respond_with(ResponseTemplate::new(code).insert_header("Location", to))
            .mount(from)
            .await;
    }

    #[tokio::test]
    async fn cross_origin_redirect_strips_credential_headers() {
        let a = MockServer::start().await;
        let b = MockServer::start().await;
        redirect_to(&a, format!("{}/land", b.uri()), 302).await;
        Mock::given(path("/land"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&b)
            .await;
        let r = Client::new()
            .get(format!("{}/start", a.uri()))
            .header("x-api-key", "k")
            .header("X-CSRF-Token", "c")
            .header("x-auth-token", "t")
            .header("Proxy-Authorization", "p")
            .bearer("abc")
            .header("User-Agent", "orca-test")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        let reqs = b.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        let h = &reqs[0].headers;
        for k in [
            "x-api-key",
            "x-csrf-token",
            "x-auth-token",
            "proxy-authorization",
            "authorization",
        ] {
            assert!(h.get(k).is_none(), "{k} leaked cross-origin");
        }
        assert_eq!(h.get("user-agent").unwrap(), "orca-test");
        assert_eq!(h.get("accept").unwrap(), "application/json");
    }

    #[tokio::test]
    async fn same_origin_redirect_keeps_headers() {
        let a = MockServer::start().await;
        redirect_to(&a, "/land".into(), 307).await;
        Mock::given(method("POST"))
            .and(path("/land"))
            .and(header("x-api-key", "k"))
            .and(wiremock::matchers::body_string("payload"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&a)
            .await;
        let r = Client::new()
            .post(format!("{}/start", a.uri()))
            .header("x-api-key", "k")
            .bytes(b"payload".to_vec(), "text/plain")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
    }

    #[tokio::test]
    async fn redirect_loop_is_capped() {
        let a = MockServer::start().await;
        redirect_to(&a, "/start".into(), 302).await;
        let err = Client::new()
            .get(format!("{}/start", a.uri()))
            .send()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::Redirect(_)), "{err}");
        assert_eq!(
            a.received_requests().await.unwrap().len(),
            MAX_REDIRECTS + 1
        );
    }

    #[test]
    fn https_to_http_redirect_refused() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        assert!(check_redirect_scheme(&u("https://a/x"), &u("http://a/y")).is_err());
        assert!(check_redirect_scheme(&u("http://a/x"), &u("file:///etc/passwd")).is_err());
        assert!(check_redirect_scheme(&u("http://a/x"), &u("https://b/y")).is_ok());
        assert!(check_redirect_scheme(&u("https://a/x"), &u("https://b/y")).is_ok());
    }

    #[test]
    fn default_port_is_same_origin() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        assert!(same_origin(&u("https://h/a"), &u("https://h:443/b")));
        assert!(same_origin(&u("http://h/a"), &u("http://h:80/b")));
        assert!(!same_origin(&u("http://h/a"), &u("http://h:81/b")));
        assert!(!same_origin(&u("http://h/a"), &u("https://h/b")));
        assert!(!same_origin(&u("https://h/a"), &u("https://g/b")));
    }

    async fn assert_rewritten_to_bare_get(code: u16) {
        let a = MockServer::start().await;
        redirect_to(&a, "/land".into(), code).await;
        Mock::given(method("GET"))
            .and(path("/land"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&a)
            .await;
        let r = Client::new()
            .post(format!("{}/start", a.uri()))
            .header("Content-Encoding", "gzip")
            .bytes(b"payload".to_vec(), "text/plain")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        let reqs = a.received_requests().await.unwrap();
        let land = &reqs[1];
        assert!(land.body.is_empty());
        for k in ["content-type", "content-encoding", "transfer-encoding"] {
            assert!(land.headers.get(k).is_none(), "{k} kept on {code} GET");
        }
        assert!(land.headers.get("content-length").is_none_or(|v| v == "0"));
    }

    #[tokio::test]
    async fn see_other_rewrites_to_get_without_body() {
        assert_rewritten_to_bare_get(303).await;
    }

    #[tokio::test]
    async fn post_302_rewrites_to_get_without_body() {
        assert_rewritten_to_bare_get(302).await;
    }

    #[tokio::test]
    async fn relative_cross_port_location_strips_credentials() {
        let a = MockServer::start().await;
        let b = MockServer::start().await;
        let port = b.address().port();
        redirect_to(&a, format!("//127.0.0.1:{port}/land"), 302).await;
        Mock::given(path("/land"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&b)
            .await;
        Client::new()
            .get(format!("{}/start", a.uri()))
            .header("x-api-key", "k")
            .send()
            .await
            .unwrap();
        let reqs = b.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].headers.get("x-api-key").is_none());
    }

    #[tokio::test]
    async fn timeout_is_total_across_redirect_hops() {
        let a = MockServer::start().await;
        Mock::given(path("/start"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/start"))
            .mount(&a)
            .await;
        let client = Client {
            inner: Arc::new(Inner {
                hop_cost: Some(Duration::from_secs(40)),
                hop_timeouts: Some(std::sync::Mutex::default()),
                ..Default::default()
            }),
        };
        let err = client
            .get(format!("{}/start", a.uri()))
            .timeout(Duration::from_secs(100))
            .send()
            .await
            .unwrap_err();
        assert!(
            matches!(&err, HttpError::Redirect(m) if m.contains("exhausted")),
            "{err}"
        );
        assert_eq!(a.received_requests().await.unwrap().len(), 3);
        let hops = client.inner.hop_timeouts.as_ref().unwrap().lock().unwrap();
        assert_eq!(hops.len(), 3, "{hops:?}");
        for (hop, (max, min)) in hops.iter().zip([(100, 60), (60, 20), (20, 0)]) {
            let hop = hop.unwrap();
            assert!(
                hop <= Duration::from_secs(max) && hop > Duration::from_secs(min),
                "{hops:?}"
            );
        }
        drop(hops);
    }

    #[tokio::test]
    async fn cross_origin_307_with_body_refused() {
        let a = MockServer::start().await;
        let b = MockServer::start().await;
        redirect_to(&a, format!("{}/land", b.uri()), 307).await;
        let err = Client::new()
            .post(format!("{}/start", a.uri()))
            .bytes(b"payload".to_vec(), "text/plain")
            .send()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::Redirect(_)), "{err}");
        assert!(b.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn no_follow_returns_first_response_with_every_set_cookie() {
        let a = MockServer::start().await;
        Mock::given(path("/login"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", "/")
                    .append_header("Set-Cookie", "session=s1; Path=/; HttpOnly")
                    .append_header(
                        "Set-Cookie",
                        "remember_token=r1; Expires=Wed, 21 Oct 2026 07:28:00 GMT",
                    ),
            )
            .mount(&a)
            .await;
        let r = Client::new()
            .post(format!("{}/login", a.uri()))
            .raw_body(b"u=x".to_vec())
            .follow_redirects(false)
            .send_raw()
            .await
            .unwrap();
        assert_eq!(r.status, 302);
        let cookies: Vec<&str> = r
            .header_pairs
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(
            cookies,
            [
                "session=s1; Path=/; HttpOnly",
                "remember_token=r1; Expires=Wed, 21 Oct 2026 07:28:00 GMT"
            ]
        );
        assert!(
            r.header_pairs
                .iter()
                .any(|(k, v)| k == "location" && v == "/")
        );
        assert_eq!(a.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn send_raw_follows_by_default() {
        let a = MockServer::start().await;
        redirect_to(&a, "/land".into(), 302).await;
        Mock::given(path("/land"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&a)
            .await;
        let r = Client::new()
            .get(format!("{}/start", a.uri()))
            .send_raw()
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"ok");
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;
    use crate::tls_pin::Fingerprint;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn answer_ok(acceptor: tokio_rustls::TlsAcceptor, tcp: tokio::net::TcpStream) {
        let Ok(mut tls) = acceptor.accept(tcp).await else {
            return;
        };
        let mut buf = [0u8; 4096];
        drop(tls.read(&mut buf).await);
        drop(
            tls.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await,
        );
        drop(tls.shutdown().await);
    }

    async fn tls_server()
    -> anyhow::Result<(String, Fingerprint, Arc<std::sync::atomic::AtomicUsize>)> {
        let (der, signing_key) = pki::self_signed_cert(vec!["localhost".into()])?;
        let fp = Fingerprint::of_der(&der);
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der().to_vec()),
        );
        let cfg = tls::server_config(tls::TlsVersions::Tls12And13)?
            .with_no_client_auth()
            .with_single_cert(vec![der], key)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&accepts);
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(answer_ok(acceptor.clone(), tcp));
            }
        });
        Ok((format!("https://localhost:{}/", addr.port()), fp, accepts))
    }

    #[tokio::test]
    async fn matching_pin_connects_to_self_signed_server() -> anyhow::Result<()> {
        let (url, fp, _) = tls_server().await?;
        let resp = Client::new().get(&url).pin(fp).send_bytes().await?;
        assert_eq!(resp.body, b"ok");
        Ok(())
    }

    #[tokio::test]
    async fn wrong_pin_is_classified_as_pin_mismatch_not_connect() -> anyhow::Result<()> {
        let (url, _, _) = tls_server().await?;
        let wrong = Fingerprint::parse(&"00".repeat(32))?;
        let err = Client::new()
            .get(&url)
            .pin(wrong)
            .retry(false)
            .send_bytes()
            .await
            .unwrap_err();
        assert!(err.is_pin_mismatch() && !err.is_connect(), "got: {err:?}");
        Ok(())
    }

    #[tokio::test]
    async fn cert_failure_is_attempted_once_by_both_clients() -> anyhow::Result<()> {
        let (url, _, accepts) = tls_server().await?;
        let err = Client::new().get(&url).send_bytes().await.unwrap_err();
        assert!(err.is_connect(), "got: {err:?}");
        assert_eq!(accepts.load(std::sync::atomic::Ordering::SeqCst), 1);
        let upstream = upstream_api_client(UpstreamApi {
            headers: reqwest::header::HeaderMap::new(),
            tls: Tls::Verify,
            timeout: Duration::from_secs(5),
            cookie_store: false,
        })?;
        let err = upstream.get(&url).send().await.unwrap_err();
        assert!(!transient_error(&err), "got: {err:?}");
        assert_eq!(accepts.load(std::sync::atomic::Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn pin_rejects_http_url_and_insecure() {
        let fp = Fingerprint::parse(&"00".repeat(32)).unwrap();
        let err = Client::new()
            .get("http://127.0.0.1:1/")
            .pin(fp)
            .retry(false)
            .send_bytes()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::Build(_)), "got: {err:?}");
        let err = Client::new()
            .get("https://127.0.0.1:1/")
            .pin(fp)
            .insecure(true)
            .retry(false)
            .send_bytes()
            .await
            .unwrap_err();
        assert!(matches!(err, HttpError::Build(_)), "got: {err:?}");
    }

    #[test]
    fn pinned_pools_are_bounded_per_scope() {
        let client = Client::new();
        let fp = |i: usize| Fingerprint::of_der(&i.to_le_bytes());
        let b = client.inner.pool(Tls::Pinned(fp(1000)), "b");
        for i in 0..20 {
            client.inner.pool(Tls::Pinned(fp(i)), "a");
            assert!(client.inner.pinned.lock().unwrap()["a"].len() <= MAX_PINNED_POOLS_PER_SCOPE);
        }
        assert!(Arc::ptr_eq(
            &b,
            &client.inner.pool(Tls::Pinned(fp(1000)), "b")
        ));
        let a0 = client.inner.pool(Tls::Pinned(fp(0)), "a");
        assert!(Arc::ptr_eq(
            &a0,
            &client.inner.pool(Tls::Pinned(fp(0)), "a")
        ));
        assert!(!Arc::ptr_eq(
            &a0,
            &client.inner.pool(Tls::Pinned(fp(0)), "b")
        ));
    }
}
