//! Cap-backed HTTP transport for **delegated** (subprocess) plugins.
//!
//! A progenitor-generated client normally links `reqwest` (+ rustls + hyper) —
//! the single largest source of plugin bloat. But the codegen
//! (`plugin_toolkit_build::openapi`) rewrites every emitted path to
//! `::plugin_toolkit::{reqwest, progenitor_client, api_client}`, so we own what
//! those names resolve to. Under the `delegated-http` feature they resolve to
//! the **minimal, cap-backed contract** in this module instead of the real
//! crates: the generated client keeps compiling unchanged, but every request
//! executes through the `http.request` capability
//! ([`crate::runtime::http_request`]) — orca's one HTTP/TLS stack — so the
//! plugin links none of it.
//!
//! This is *not* a reqwest clone. It implements only the surface our generated
//! code actually uses (Client/RequestBuilder/Request/Response + a `header`
//! module; ResponseValue/Error/ClientHooks/… on the progenitor side). We define
//! the contract; the generated code follows it.

/// The `::plugin_toolkit::reqwest` surface a generated client needs.
pub mod reqwest {
    pub use super::header;
    use super::header::{HeaderMap, HeaderValue};

    /// Transport error. The generated code only formats it; callers branch on
    /// [`Error::is_timeout`] / [`Error::is_connect`].
    #[derive(Debug)]
    pub struct Error(pub String, pub(crate) Option<TransportKind>);
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum TransportKind {
        Timeout,
        Connect,
        BodyTooLarge,
        EnvelopeTooLarge,
    }
    impl Error {
        pub fn new(message: impl Into<String>) -> Self {
            Self(message.into(), None)
        }
        #[must_use]
        pub fn is_timeout(&self) -> bool {
            self.1 == Some(TransportKind::Timeout)
        }
        #[must_use]
        pub fn is_connect(&self) -> bool {
            self.1 == Some(TransportKind::Connect)
        }
    }
    impl From<anyhow::Error> for Error {
        fn from(e: anyhow::Error) -> Self {
            let kind = e
                .downcast_ref::<crate::capsink::HttpTransportError>()
                .and_then(|t| {
                    if t.is_timeout() {
                        Some(TransportKind::Timeout)
                    } else if t.is_connect() {
                        Some(TransportKind::Connect)
                    } else if t.is_body_too_large() {
                        Some(TransportKind::BodyTooLarge)
                    } else {
                        None
                    }
                });
            Self(e.to_string(), kind)
        }
    }
    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0)
        }
    }
    impl std::error::Error for Error {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            match self.1 {
                Some(TransportKind::BodyTooLarge) => Some(&crate::envelope::BodyTooLarge),
                Some(TransportKind::EnvelopeTooLarge) => Some(&crate::envelope::EnvelopeTooLarge),
                _ => None,
            }
        }
    }

    /// `reqwest::Result` alias used in generated signatures.
    pub type Result<T> = std::result::Result<T, Error>;

    /// HTTP status code. Only the ops the generated code + progenitor shim call.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct StatusCode(pub u16);
    impl StatusCode {
        pub const SWITCHING_PROTOCOLS: Self = Self(101);
        #[must_use]
        pub const fn as_u16(&self) -> u16 {
            self.0
        }
        #[must_use]
        pub fn is_success(&self) -> bool {
            (200..300).contains(&self.0)
        }
    }

    /// A built request: method + url + headers + body, ready to hand to the
    /// capability. Opaque to the generated code (it only `build()`s and passes
    /// it to `exec`).
    #[derive(Debug, Clone)]
    pub struct Request {
        pub(crate) method: String,
        pub(crate) url: String,
        pub(crate) headers: HeaderMap,
        pub(crate) body: Vec<u8>,
        pub(crate) max_body_bytes: Option<u64>,
        pub(crate) follow_redirects: bool,
        pub(crate) timeout: Option<::std::time::Duration>,
    }

    /// A response the generated code inspects (`status()`, `headers()`) and the
    /// progenitor shim consumes (`bytes()`/`text()`/`json()`). Fully buffered —
    /// the capability returns the whole body.
    #[derive(Debug, Clone)]
    pub struct Response {
        pub(crate) status: StatusCode,
        pub(crate) headers: HeaderMap,
        pub(crate) body: Vec<u8>,
    }
    impl Response {
        #[must_use]
        pub const fn status(&self) -> StatusCode {
            self.status
        }
        #[must_use]
        pub const fn headers(&self) -> &HeaderMap {
            &self.headers
        }
        pub fn bytes(self) -> impl ::std::future::Future<Output = Result<Vec<u8>>> {
            ::std::future::ready(Ok(self.body))
        }
        pub fn text(self) -> impl ::std::future::Future<Output = Result<String>> {
            ::std::future::ready(Ok(String::from_utf8_lossy(&self.body).into_owned()))
        }
        /// Consume the whole body without erroring (used by the progenitor shim
        /// to buffer before deserialize).
        pub(crate) fn into_parts(self) -> (StatusCode, HeaderMap, Vec<u8>) {
            (self.status, self.headers, self.body)
        }
        /// Same, public for the `api_client` submodule's envelope rewrite.
        #[must_use]
        pub fn into_parts_pub(self) -> (StatusCode, HeaderMap, Vec<u8>) {
            (self.status, self.headers, self.body)
        }
        /// Rebuild a response from parts (envelope rewrite in `api_client`).
        #[must_use]
        pub const fn from_parts(status: StatusCode, headers: HeaderMap, body: Vec<u8>) -> Self {
            Self {
                status,
                headers,
                body,
            }
        }
    }

    /// The client. Carries per-connection defaults (insecure TLS) that the
    /// capability honors; the actual transport is orca's.
    #[derive(Debug, Clone, Default)]
    pub struct Client {
        pub(crate) insecure: bool,
        pub(crate) default_headers: HeaderMap,
        pub(crate) base_origin: std::sync::Arc<std::sync::OnceLock<String>>,
        pub(crate) timeout: Option<::std::time::Duration>,
        pub(crate) connect_timeout: Option<::std::time::Duration>,
    }
    impl Client {
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }
        pub fn get(&self, url: impl Into<String>) -> RequestBuilder {
            self.request("GET", url)
        }
        pub fn post(&self, url: impl Into<String>) -> RequestBuilder {
            self.request("POST", url)
        }
        pub fn put(&self, url: impl Into<String>) -> RequestBuilder {
            self.request("PUT", url)
        }
        pub fn patch(&self, url: impl Into<String>) -> RequestBuilder {
            self.request("PATCH", url)
        }
        pub fn delete(&self, url: impl Into<String>) -> RequestBuilder {
            self.request("DELETE", url)
        }
        fn request(&self, method: &str, url: impl Into<String>) -> RequestBuilder {
            let url = url.into();
            let same_origin = super::origin(&url)
                .is_some_and(|o| self.base_origin.get_or_init(|| o.clone()) == &o);
            RequestBuilder {
                insecure: self.insecure,
                method: method.to_owned(),
                url,
                headers: if same_origin {
                    self.default_headers.clone()
                } else {
                    HeaderMap::new()
                },
                body: Vec::new(),
                max_body_bytes: None,
                follow_redirects: true,
                timeout: self.timeout,
                connect_timeout: self.connect_timeout,
                error: None,
            }
        }
        /// Execute a built request over the `http.request` capability. This is
        /// the single point where a delegated plugin performs I/O — through
        /// orca, never a local socket.
        pub fn execute(
            &self,
            request: Request,
        ) -> impl ::std::future::Future<Output = Result<Response>> {
            ::std::future::ready(self.perform(request))
        }

        pub(crate) fn perform(&self, request: Request) -> Result<Response> {
            let req = crate::abi::HttpRequest {
                method: request.method,
                url: request.url,
                headers: request
                    .headers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.0.clone()))
                    .collect(),
                body: request.body,
                timeout_ms: request
                    .timeout
                    .or(self.timeout)
                    .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
                insecure: self.insecure,
                max_body_bytes: request.max_body_bytes,
                follow_redirects: request.follow_redirects,
                connect_timeout_ms: self
                    .connect_timeout
                    .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
                retry: None,
                pin_sha256: None,
            };
            let resp = crate::capsink::http_request(&req).map_err(Error::from)?;
            let mut headers = HeaderMap::new();
            for (k, v) in resp.headers {
                headers.append_str(&k, &v);
            }
            Ok(Response {
                status: StatusCode(resp.status),
                headers,
                body: resp.body,
            })
        }
    }

    /// `ClientBuilder::new().build()` — used by the generated `Client::new`.
    #[derive(Debug, Default)]
    pub struct ClientBuilder {
        insecure: bool,
        default_headers: HeaderMap,
        timeout: Option<::std::time::Duration>,
        connect_timeout: Option<::std::time::Duration>,
    }
    impl ClientBuilder {
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }
        #[must_use]
        pub const fn danger_accept_invalid_certs(mut self, on: bool) -> Self {
            self.insecure = on;
            self
        }
        /// Default headers sent on every request built from this client.
        #[must_use]
        pub fn default_headers(mut self, headers: HeaderMap) -> Self {
            self.default_headers = headers;
            self
        }
        #[must_use]
        pub const fn connect_timeout(mut self, dur: ::std::time::Duration) -> Self {
            self.connect_timeout = Some(dur);
            self
        }
        #[must_use]
        pub const fn timeout(mut self, dur: ::std::time::Duration) -> Self {
            self.timeout = Some(dur);
            self
        }
        pub fn build(self) -> Result<Client> {
            Ok(Client {
                insecure: self.insecure,
                default_headers: self.default_headers,
                base_origin: std::sync::Arc::default(),
                timeout: self.timeout,
                connect_timeout: self.connect_timeout,
            })
        }
    }

    /// Fluent request builder — the subset progenitor emits (`header`,
    /// `headers`, `query`, `json`, `body`, `build`). Errors are deferred to
    /// `build()` (matching reqwest's fallible-builder ergonomics).
    #[derive(Debug)]
    pub struct RequestBuilder {
        insecure: bool,
        method: String,
        url: String,
        headers: HeaderMap,
        body: Vec<u8>,
        max_body_bytes: Option<u64>,
        follow_redirects: bool,
        timeout: Option<::std::time::Duration>,
        connect_timeout: Option<::std::time::Duration>,
        error: Option<String>,
    }
    impl RequestBuilder {
        #[must_use]
        pub fn header(mut self, name: impl IntoHeaderName, value: HeaderValue) -> Self {
            self.headers.push(name.into_header_name(), value);
            self
        }
        #[must_use]
        pub fn headers(mut self, map: HeaderMap) -> Self {
            for (k, v) in map {
                self.headers.push(k, v);
            }
            self
        }
        #[must_use]
        pub const fn timeout(mut self, dur: ::std::time::Duration) -> Self {
            self.timeout = Some(dur);
            self
        }
        #[must_use]
        pub fn query<T: super::serialize::ToQuery>(mut self, params: &T) -> Self {
            match params.to_query_string() {
                Ok(q) if !q.is_empty() => {
                    let sep = if self.url.contains('?') { '&' } else { '?' };
                    self.url = format!("{}{sep}{q}", self.url);
                }
                Ok(_) => {}
                Err(e) => self.error = Some(e),
            }
            self
        }
        #[must_use]
        pub fn json<T: ::serde::Serialize>(mut self, body: &T) -> Self {
            match ::serde_json::to_vec(body) {
                Ok(b) => {
                    self.headers.append_str("content-type", "application/json");
                    self.body = b;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
            self
        }
        #[must_use]
        pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
            self.body = body.into();
            self
        }
        #[must_use]
        pub const fn max_body(mut self, bytes: u64) -> Self {
            self.max_body_bytes = Some(bytes);
            self
        }
        #[must_use]
        pub const fn follow_redirects(mut self, on: bool) -> Self {
            self.follow_redirects = on;
            self
        }
        /// Set a form-urlencoded body (progenitor's `RequestBuilderExt::form`).
        #[must_use]
        pub fn form_urlencoded<T: super::serialize::ToQuery>(mut self, form: &T) -> Self {
            match form.to_query_string() {
                Ok(q) => {
                    self.headers
                        .append_str("content-type", "application/x-www-form-urlencoded");
                    self.body = q.into_bytes();
                }
                Err(e) => self.error = Some(e),
            }
            self
        }
        pub fn build(self) -> Result<Request> {
            if let Some(e) = self.error {
                return Err(Error::new(e));
            }
            Ok(Request {
                method: self.method,
                url: self.url,
                headers: self.headers,
                body: self.body,
                max_body_bytes: self.max_body_bytes,
                follow_redirects: self.follow_redirects,
                timeout: self.timeout,
            })
        }
        #[doc(hidden)]
        #[must_use]
        pub const fn insecure(&self) -> bool {
            self.insecure
        }
        /// Build + execute over the `http.request` capability. Mirrors reqwest's
        /// `RequestBuilder::send` so hand-written plugin code (e.g. proxmox's
        /// service-liveness probes) that calls `client.get(url).send()` compiles
        /// and routes through orca unchanged. Reuses [`Client::execute`], carrying
        /// this builder's `insecure` flag.
        pub fn send(self) -> impl ::std::future::Future<Output = Result<Response>> {
            ::std::future::ready(self.perform())
        }

        fn perform(self) -> Result<Response> {
            let insecure = self.insecure;
            let connect_timeout = self.connect_timeout;
            let request = self.build()?;
            Client {
                insecure,
                connect_timeout,
                ..Client::default()
            }
            .perform(request)
        }
    }

    /// Header names accepted by [`RequestBuilder::header`] — a `HeaderName` or a
    /// `&str`/`String`, so both generated call shapes compile.
    pub trait IntoHeaderName {
        fn into_header_name(self) -> String;
    }
    impl IntoHeaderName for header::HeaderName {
        fn into_header_name(self) -> String {
            self.0
        }
    }
    impl IntoHeaderName for &str {
        fn into_header_name(self) -> String {
            self.to_owned()
        }
    }
    impl IntoHeaderName for String {
        fn into_header_name(self) -> String {
            self
        }
    }
}

/// A minimal `reqwest::header` surface (`HeaderMap`/`HeaderName`/`HeaderValue`
/// + the well-known names the generated code references).
pub mod header {
    /// Ordered header list — repeats preserved, case-insensitive lookup.
    #[derive(Debug, Clone, Default)]
    pub struct HeaderMap(Vec<(String, HeaderValue)>);
    impl IntoIterator for HeaderMap {
        type Item = (String, HeaderValue);
        type IntoIter = std::vec::IntoIter<(String, HeaderValue)>;
        fn into_iter(self) -> Self::IntoIter {
            self.0.into_iter()
        }
    }
    impl HeaderMap {
        #[must_use]
        pub const fn new() -> Self {
            Self(Vec::new())
        }
        #[must_use]
        pub fn with_capacity(n: usize) -> Self {
            Self(Vec::with_capacity(n))
        }
        pub fn append(&mut self, name: HeaderName, value: HeaderValue) {
            self.push(name.0, value);
        }
        pub fn insert(&mut self, name: HeaderName, value: HeaderValue) {
            self.remove(&name.0);
            self.push(name.0, value);
        }
        pub(crate) fn append_str(&mut self, name: &str, value: &str) {
            self.push(name.to_owned(), HeaderValue(value.to_owned(), false));
        }
        pub(crate) fn push(&mut self, mut name: String, mut value: HeaderValue) {
            name.make_ascii_lowercase();
            if is_sensitive_name(&name) {
                value.1 = true;
            }
            self.0.push((name, value));
        }
        pub fn get(&self, name: impl AsRef<str>) -> Option<&HeaderValue> {
            let n = name.as_ref().to_ascii_lowercase();
            self.0.iter().find(|(k, _)| *k == n).map(|(_, v)| v)
        }
        pub fn remove(&mut self, name: impl AsRef<str>) {
            let n = name.as_ref().to_ascii_lowercase();
            self.0.retain(|(k, _)| *k != n);
        }
        pub fn iter(&self) -> impl Iterator<Item = (&String, &HeaderValue)> {
            self.0.iter().map(|(k, v)| (k, v))
        }
    }

    /// A header name. Only the constructors the generated code uses.
    #[derive(Debug, Clone)]
    pub struct HeaderName(pub(crate) String);
    impl HeaderName {
        #[must_use]
        pub fn from_static(s: &'static str) -> Self {
            Self(s.to_ascii_lowercase())
        }
        /// Construct from runtime bytes (used by `ApiClientBuilder::header`).
        /// Rejects non-UTF-8; header-name grammar is enforced upstream.
        pub fn from_bytes(b: &[u8]) -> Result<Self, InvalidHeaderValue> {
            let s = std::str::from_utf8(b).map_err(|_| InvalidHeaderValue)?;
            Ok(Self(s.to_ascii_lowercase()))
        }
        #[must_use]
        pub fn as_str(&self) -> &str {
            &self.0
        }
    }

    /// A header value. `to_str` is fallible in reqwest; here values are always
    /// valid UTF-8 (we build them from strings), so it never errors.
    #[derive(Clone)]
    pub struct HeaderValue(pub(crate) String, pub(crate) bool);
    impl HeaderValue {
        #[must_use]
        pub fn from_static(s: &'static str) -> Self {
            Self(s.to_owned(), false)
        }
        pub fn to_str(&self) -> Result<&str, InvalidHeaderValue> {
            Ok(&self.0)
        }
        pub const fn set_sensitive(&mut self, on: bool) {
            self.1 = on;
        }
        #[must_use]
        pub const fn is_sensitive(&self) -> bool {
            self.1
        }
    }
    impl std::str::FromStr for HeaderValue {
        type Err = InvalidHeaderValue;
        fn from_str(s: &str) -> Result<Self, InvalidHeaderValue> {
            Ok(Self(s.to_owned(), false))
        }
    }
    impl std::fmt::Debug for HeaderValue {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            if self.1 {
                f.write_str("Sensitive")
            } else {
                std::fmt::Debug::fmt(&self.0, f)
            }
        }
    }

    const SENSITIVE_NAMES: &[&str] = &[
        "authorization",
        "proxy-authorization",
        "cookie",
        "set-cookie",
        "x-api-key",
    ];

    fn is_sensitive_name(name: &str) -> bool {
        SENSITIVE_NAMES.contains(&name) || ::scrub::is_sensitive_key(name)
    }

    /// Placeholder error type for the fallible header constructors.
    #[derive(Debug, Clone, Copy)]
    pub struct InvalidHeaderValue;
    impl std::fmt::Display for InvalidHeaderValue {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "invalid header value")
        }
    }
    impl std::error::Error for InvalidHeaderValue {}

    /// Well-known header names the generated code references by constant.
    pub const ACCEPT: &str = "accept";
    pub const CONTENT_TYPE: &str = "content-type";
    pub const CONTENT_LENGTH: &str = "content-length";
}

/// Query/form serialization helper — turns progenitor's `QueryParam`s (single,
/// slice, or array) and form structs into a urlencoded string via serde_urlencoded-free manual join.
pub mod serialize {
    /// Anything the shim can render into a `k=v&…` string. Implemented for the
    /// single `QueryParam`s and the slices/arrays progenitor passes to `.query`.
    pub trait ToQuery {
        fn to_query_string(&self) -> Result<String, String>;
    }
}

/// The `::plugin_toolkit::progenitor_client` surface a generated client needs.
pub mod progenitor_client {
    use super::header::HeaderMap;
    use super::reqwest::{Error as ReqError, Request, Response, StatusCode};
    use utils::json::UpstreamJson;

    /// Buffered body stream stand-in (generated byte endpoints). Holds the whole
    /// body — the capability already buffered it.
    #[derive(Debug)]
    pub struct ByteStream(pub Vec<u8>);
    impl ByteStream {
        #[must_use]
        pub fn into_inner(self) -> Vec<u8> {
            self.0
        }
    }

    /// Operation metadata passed to the hooks (id only — we don't use it).
    #[derive(Debug, Clone, Copy)]
    pub struct OperationInfo {
        pub operation_id: &'static str,
    }

    /// A `k=v` query parameter as progenitor emits it: `QueryParam::new(name,
    /// &value)`. Rendered by [`super::serialize::ToQuery`] on the slice.
    #[derive(Debug)]
    pub struct QueryParam<'a> {
        name: &'a str,
        pairs: Result<Vec<(String, String)>, String>,
    }
    impl<'a> QueryParam<'a> {
        pub fn new<T: ::serde::Serialize>(name: &'a str, value: &T) -> Self {
            let pairs = ::serde_json::to_value(value)
                .map_err(|e| e.to_string())
                .and_then(|v| query_pairs(name, v));
            QueryParam { name, pairs }
        }
    }

    fn query_pairs(name: &str, v: UpstreamJson) -> Result<Vec<(String, String)>, String> {
        match v {
            UpstreamJson::Null => Ok(Vec::new()),
            UpstreamJson::Array(items) => items
                .into_iter()
                .filter(|i| !i.is_null())
                .map(|i| scalar(name, i).map(|s| (name.to_owned(), s)))
                .collect(),
            UpstreamJson::Object(fields) => fields
                .into_iter()
                .filter(|(_, f)| !f.is_null())
                .map(|(k, f)| scalar(&k, f).map(|s| (k, s)))
                .collect(),
            v @ (UpstreamJson::Bool(_) | UpstreamJson::Number(_) | UpstreamJson::String(_)) => {
                scalar(name, v).map(|s| vec![(name.to_owned(), s)])
            }
        }
    }

    fn scalar(name: &str, v: UpstreamJson) -> Result<String, String> {
        match v {
            UpstreamJson::String(s) => Ok(s),
            UpstreamJson::Bool(b) => Ok(b.to_string()),
            UpstreamJson::Number(n) => Ok(n.to_string()),
            other @ (UpstreamJson::Null | UpstreamJson::Array(_) | UpstreamJson::Object(_)) => {
                Err(format!("unsupported nested value for `{name}`: {other}"))
            }
        }
    }

    impl super::serialize::ToQuery for QueryParam<'_> {
        fn to_query_string(&self) -> Result<String, String> {
            let pairs = self
                .pairs
                .as_ref()
                .map_err(|e| format!("query param `{}`: {e}", self.name))?;
            Ok(pairs
                .iter()
                .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
                .collect::<Vec<_>>()
                .join("&"))
        }
    }
    impl super::serialize::ToQuery for [QueryParam<'_>] {
        fn to_query_string(&self) -> Result<String, String> {
            let parts = self
                .iter()
                .map(super::serialize::ToQuery::to_query_string)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(parts
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("&"))
        }
    }
    impl<const N: usize> super::serialize::ToQuery for [QueryParam<'_>; N] {
        fn to_query_string(&self) -> Result<String, String> {
            self.as_slice().to_query_string()
        }
    }

    fn urlencode(s: &str) -> String {
        crate::url::encode(s)
    }

    /// Client identity hooks progenitor generates an impl of.
    pub trait ClientInfo<Inner> {
        #[must_use]
        fn api_version() -> &'static str {
            "1"
        }
        fn baseurl(&self) -> &str;
        fn client(&self) -> &super::reqwest::Client;
        fn inner(&self) -> &Inner;
    }

    /// progenitor emits `impl ClientHooks for &Client`, whose supertrait bound is
    /// `&Client: ClientInfo`, but only generates `impl ClientInfo for Client`.
    /// Real `progenitor-client` closes that gap with this blanket forward for
    /// shared references, so mirror it here or the generated `exec` override
    /// fails to resolve `ClientInfo` on `&Client`.
    impl<Inner, T: ClientInfo<Inner>> ClientInfo<Inner> for &T {
        fn api_version() -> &'static str {
            T::api_version()
        }
        fn baseurl(&self) -> &str {
            (**self).baseurl()
        }
        fn client(&self) -> &super::reqwest::Client {
            (**self).client()
        }
        fn inner(&self) -> &Inner {
            (**self).inner()
        }
    }

    pub trait ClientHooks<Inner = ()>: ClientInfo<Inner> {
        fn pre<E>(
            &self,
            _req: &mut Request,
            _info: &OperationInfo,
        ) -> impl ::std::future::Future<Output = Result<(), Error<E>>> {
            ::std::future::ready(Ok(()))
        }
        fn post<E>(
            &self,
            _result: &super::reqwest::Result<Response>,
            _info: &OperationInfo,
        ) -> impl ::std::future::Future<Output = Result<(), Error<E>>> {
            ::std::future::ready(Ok(()))
        }
        fn exec(
            &self,
            request: Request,
            _info: &OperationInfo,
        ) -> impl ::std::future::Future<Output = super::reqwest::Result<Response>> {
            self.client().execute(request)
        }
    }

    /// A typed, status-and-header-bearing response wrapper — progenitor's
    /// `ResponseValue<T>`. `from_response` buffers + deserializes.
    #[derive(Debug)]
    pub struct ResponseValue<T> {
        inner: T,
        status: StatusCode,
        headers: HeaderMap,
    }
    impl<T: ::serde::de::DeserializeOwned> ResponseValue<T> {
        pub fn from_response<E>(
            response: Response,
        ) -> impl ::std::future::Future<Output = Result<Self, Error<E>>> {
            ::std::future::ready(Self::decode(response))
        }

        fn decode<E>(response: Response) -> Result<Self, Error<E>> {
            let (status, headers, body) = response.into_parts();
            let inner = ::serde_json::from_slice(&body)
                .map_err(|e| Error::InvalidResponsePayload(body, e.to_string()))?;
            Ok(Self {
                inner,
                status,
                headers,
            })
        }
    }
    impl ResponseValue<()> {
        #[must_use]
        pub fn empty(response: Response) -> Self {
            let (status, headers, _) = response.into_parts();
            Self {
                inner: (),
                status,
                headers,
            }
        }
    }
    impl ResponseValue<ByteStream> {
        #[must_use]
        pub fn stream(response: Response) -> Self {
            let (status, headers, body) = response.into_parts();
            Self {
                inner: ByteStream(body),
                status,
                headers,
            }
        }
    }
    impl<T> ResponseValue<T> {
        pub const fn new(inner: T, status: StatusCode, headers: HeaderMap) -> Self {
            Self {
                inner,
                status,
                headers,
            }
        }
        pub fn into_inner(self) -> T {
            self.inner
        }
        pub const fn status(&self) -> StatusCode {
            self.status
        }
        pub const fn headers(&self) -> &HeaderMap {
            &self.headers
        }
    }

    pub enum Error<E = ()> {
        /// A request could not be executed (capability/transport failure).
        CommunicationError(ReqError),
        /// The body did not match the expected schema.
        InvalidResponsePayload(Vec<u8>, String),
        /// A status with no matching generated arm; carries the raw response.
        UnexpectedResponse(Response),
        /// A typed error response the generated code decoded.
        ErrorResponse(ResponseValue<E>),
    }
    impl<E> Error<E> {
        pub const fn status(&self) -> Option<StatusCode> {
            match self {
                Self::UnexpectedResponse(r) => Some(r.status()),
                Self::ErrorResponse(rv) => Some(rv.status()),
                Self::CommunicationError(_) | Self::InvalidResponsePayload(..) => None,
            }
        }
    }
    impl<E> From<ReqError> for Error<E> {
        fn from(e: ReqError) -> Self {
            Self::CommunicationError(e)
        }
    }
    impl<E> std::fmt::Display for Error<E> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::CommunicationError(e) => write!(f, "communication error: {e}"),
                Self::InvalidResponsePayload(_, e) => write!(f, "invalid response payload: {e}"),
                Self::UnexpectedResponse(r) => write!(f, "unexpected response: {}", r.status().0),
                Self::ErrorResponse(rv) => write!(f, "error response: {}", rv.status().0),
            }
        }
    }
    impl<E> std::fmt::Debug for Error<E> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{self}")
        }
    }
    impl<E> std::error::Error for Error<E> {}

    /// Percent-encode a path segment (progenitor's `encode_path`).
    #[must_use]
    pub fn encode_path(pc: &str) -> String {
        crate::url::encode(pc)
    }

    /// Progenitor's form extension on the request builder.
    pub trait RequestBuilderExt {
        fn form_urlencoded<T: ::serde::Serialize>(
            self,
            form: &T,
        ) -> super::reqwest::Result<super::reqwest::RequestBuilder>;
    }
}

pub mod api_client {
    use super::header::{HeaderMap, HeaderName, HeaderValue};
    use super::reqwest::{Client, Request, Response, Result};
    use ::anyhow::{Context, Result as AnyResult};

    #[derive(Debug, Default)]
    pub struct ApiClientBuilder {
        headers: HeaderMap,
        insecure: bool,
        timeout: Option<::std::time::Duration>,
    }

    impl ApiClientBuilder {
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Add a default header sent on every request. Returns `Err` on bytes
        /// invalid in an HTTP header — the final wire guard, matching the real
        /// builder.
        pub fn header(mut self, name: &str, value: impl AsRef<str>) -> AnyResult<Self> {
            let name = HeaderName::from_bytes(name.as_bytes())
                .with_context(|| format!("invalid HTTP header name: {name:?}"))?;
            let mut v = value
                .as_ref()
                .parse::<HeaderValue>()
                .with_context(|| format!("invalid HTTP header value for {}", name.as_str()))?;
            v.set_sensitive(true);
            self.headers.insert(name, v);
            Ok(self)
        }

        /// `Authorization: Bearer <token>` shorthand.
        pub fn bearer(self, token: impl AsRef<str>) -> AnyResult<Self> {
            self.header("authorization", format!("Bearer {}", token.as_ref()))
        }

        pub fn basic(
            self,
            user: impl AsRef<str>,
            password: &::utils::secret::Secret<String>,
        ) -> AnyResult<Self> {
            let user = user.as_ref();
            if user.contains(':') {
                ::anyhow::bail!("basic auth user-id must not contain ':'");
            }
            let creds =
                ::utils::secret::Secret::new(format!("{user}:{}", password.expose_secret()));
            let value = ::utils::secret::Secret::new(format!(
                "Basic {}",
                ::utils::encoding::base64_encode(creds.expose_secret().as_bytes())
            ));
            self.header("authorization", value.expose_secret())
        }

        /// Skip TLS verification (self-signed homelab endpoints). Forwarded to
        /// the capability's `insecure` flag so orca's client honors it.
        #[must_use]
        pub const fn insecure(mut self, on: bool) -> Self {
            self.insecure = on;
            self
        }

        #[must_use]
        pub const fn timeout(mut self, dur: ::std::time::Duration) -> Self {
            self.timeout = Some(dur);
            self
        }

        /// Accepted for parity; no-op (orca's client owns the cookie jar).
        #[must_use]
        pub const fn cookie_store(self, _on: bool) -> Self {
            self
        }

        /// Materialise the cap-backed [`Client`] with default headers + insecure
        /// pre-attached. No crypto-provider install needed — no local TLS stack.
        pub fn build(self) -> AnyResult<Client> {
            let mut b = super::reqwest::ClientBuilder::new()
                .default_headers(self.headers)
                .danger_accept_invalid_certs(self.insecure);
            if let Some(t) = self.timeout {
                b = b.connect_timeout(t).timeout(t);
            }
            b.build()
                .map_err(|e| ::anyhow::anyhow!("build delegated client: {e}"))
        }
    }

    pub fn exec_peeling_envelope(
        client: &Client,
        request: Request,
        key: &str,
    ) -> impl ::std::future::Future<Output = Result<Response>> {
        ::std::future::ready(exec_peeled(client, request, key))
    }

    pub(super) fn exec_peeled(
        client: &Client,
        mut request: Request,
        key: &str,
    ) -> Result<Response> {
        request.max_body_bytes = u64::try_from(crate::envelope::MAX_ENVELOPE_BYTES).ok();
        let resp = client.perform(request).map_err(|e| {
            if e.1 == Some(super::reqwest::TransportKind::BodyTooLarge) {
                super::reqwest::Error(
                    crate::envelope::EnvelopeTooLarge.to_string(),
                    Some(super::reqwest::TransportKind::EnvelopeTooLarge),
                )
            } else {
                e
            }
        })?;
        let (status, mut headers, body) = resp.into_parts_pub();
        let is_json = headers
            .get(super::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.contains("json"));
        if !status.is_success() || !is_json {
            return Ok(Response::from_parts(status, headers, body));
        }
        match crate::envelope::peel_envelope(&body, key) {
            Some(inner) => {
                headers.remove(super::header::CONTENT_LENGTH);
                Ok(Response::from_parts(status, headers, inner))
            }
            None => Ok(Response::from_parts(status, headers, body)),
        }
    }
}

fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host_port.is_empty() {
        return None;
    }
    let host_port = host_port.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => ":80",
        "https" => ":443",
        _ => "",
    };
    let host_port = if !default_port.is_empty() && !host_port.ends_with(']') {
        host_port
            .strip_suffix(default_port)
            .map(str::to_owned)
            .unwrap_or(host_port)
    } else {
        host_port
    };
    Some(format!("{scheme}://{host_port}"))
}

#[cfg(test)]
mod tests {
    use super::progenitor_client::QueryParam;
    use super::serialize::ToQuery;

    fn q<T: ::serde::Serialize>(name: &str, v: &T) -> String {
        QueryParam::new(name, v).to_query_string().unwrap()
    }

    #[test]
    fn max_body_carried_to_request() -> anyhow::Result<()> {
        let client = super::reqwest::Client::new();
        let req = client.get("http://x/").max_body(1 << 26).build()?;
        assert_eq!(req.max_body_bytes, Some(1 << 26));
        let req = client.get("http://x/").build()?;
        assert_eq!(req.max_body_bytes, None);
        let req = client.get("http://x/").follow_redirects(false).build()?;
        assert!(!req.follow_redirects);
        assert!(client.get("http://x/").build()?.follow_redirects);
        Ok(())
    }

    fn over_cap_error(
        expected_cap: Option<u64>,
        exec: impl FnOnce() -> super::reqwest::Result<super::reqwest::Response>,
    ) -> super::reqwest::Error {
        crate::capsink::with_cap_sink(
            Box::new(move |_: &str, json: &str| {
                let sent: crate::abi::HttpRequest = serde_json::from_str(json).unwrap();
                assert_eq!(sent.max_body_bytes, expected_cap);
                let marker = crate::capsink::ERROR_KIND_MARKER;
                Err(format!(
                    "{marker}{}{marker}response body exceeded",
                    plugin_proto::HTTP_BODY_TOO_LARGE
                ))
            }),
            exec,
        )
        .unwrap_err()
    }

    fn source_is<T: std::error::Error + 'static>(err: &super::reqwest::Error) -> bool {
        std::error::Error::source(err).is_some_and(<dyn std::error::Error>::is::<T>)
    }

    #[test]
    fn envelope_exec_caps_the_body_and_types_the_overflow() {
        let client = super::reqwest::Client::new();
        let req = client.get("http://x/").build().unwrap();
        let err = over_cap_error(
            u64::try_from(crate::envelope::MAX_ENVELOPE_BYTES).ok(),
            || super::api_client::exec_peeled(&client, req, "data"),
        );
        assert!(source_is::<crate::envelope::EnvelopeTooLarge>(&err));
    }

    #[test]
    fn plain_body_cap_overflow_is_not_an_envelope_overflow() {
        let client = super::reqwest::Client::new();
        let req = client.get("http://x/").max_body(8).build().unwrap();
        let err = over_cap_error(Some(8), || client.perform(req));
        assert!(!source_is::<crate::envelope::EnvelopeTooLarge>(&err));
        assert!(source_is::<crate::envelope::BodyTooLarge>(&err));
    }

    #[test]
    fn client_builder_carries_timeouts() -> anyhow::Result<()> {
        let t = ::std::time::Duration::from_secs(7);
        let c = super::reqwest::ClientBuilder::new()
            .connect_timeout(t / 7)
            .timeout(t)
            .build()?;
        assert_eq!(c.timeout, Some(t));
        assert_eq!(c.connect_timeout, Some(t / 7));
        let c = super::api_client::ApiClientBuilder::new()
            .timeout(t)
            .build()?;
        assert_eq!(c.timeout, Some(t));
        Ok(())
    }

    fn authed_client() -> super::reqwest::Client {
        super::api_client::ApiClientBuilder::new()
            .bearer("t0k")
            .unwrap()
            .build()
            .unwrap()
    }

    fn auth_of(client: &super::reqwest::Client, url: &str) -> Option<String> {
        client
            .get(url)
            .build()
            .unwrap()
            .headers
            .get("authorization")
            .map(|v| v.to_str().unwrap().to_owned())
    }

    #[test]
    fn default_auth_sent_same_origin() {
        let client = authed_client();
        assert_eq!(
            auth_of(&client, "https://api.lan/v1/a").as_deref(),
            Some("Bearer t0k")
        );
        assert_eq!(
            auth_of(&client, "HTTPS://API.lan:443/v1/b?x=1").as_deref(),
            Some("Bearer t0k")
        );
    }

    #[test]
    fn default_auth_withheld_off_origin() {
        let client = authed_client();
        auth_of(&client, "https://api.lan/v1/a");
        for url in [
            "https://evil.example/steal",
            "http://api.lan/v1/a",
            "https://api.lan:8443/v1/a",
            "https://api.lan.evil.example/",
            "https://api.lan@evil.example/",
            "/relative",
        ] {
            assert_eq!(auth_of(&client, url), None, "{url}");
        }
    }

    #[test]
    fn origin_normalizes() {
        assert_eq!(
            super::origin("https://u:p@Host.lan:443/p").as_deref(),
            Some("https://host.lan")
        );
        assert_eq!(
            super::origin("http://[::1]:80/").as_deref(),
            Some("http://[::1]")
        );
        assert_eq!(super::origin("nope"), None);
    }

    #[test]
    fn array_repeats_key() {
        assert_eq!(
            q("library_id", &vec!["L", "M"]),
            "library_id=L&library_id=M"
        );
    }

    #[test]
    fn reserved_chars_encoded() {
        assert_eq!(q("search", &"a b&c=d/é"), "search=a%20b%26c%3Dd%2F%C3%A9");
    }

    #[test]
    fn empty_array_emits_nothing() {
        assert_eq!(q("library_id", &Vec::<String>::new()), "");
    }

    #[test]
    fn bool_renders_plain() {
        assert_eq!(q("unpaged", &true), "unpaged=true");
        assert_eq!(q("unpaged", &false), "unpaged=false");
    }

    #[test]
    fn option_none_omitted() {
        assert_eq!(q("page", &None::<i32>), "");
        assert_eq!(q("page", &Some(3)), "page=3");
    }

    #[test]
    fn nested_value_rejected() {
        let p = QueryParam::new("x", &vec![vec![1]]);
        assert!(p.to_query_string().is_err());
    }

    #[test]
    fn slice_joins_and_skips_empty() {
        let none: Option<i32> = None;
        let ps = [
            QueryParam::new("a", &vec!["1", "2"]),
            QueryParam::new("b", &none),
            QueryParam::new("c", &true),
        ];
        assert_eq!(ps.to_query_string().unwrap(), "a=1&a=2&c=true");
    }

    #[test]
    fn object_flattens_to_fields() {
        let v = ::serde_json::json!({"a": 1, "b": "x"});
        assert_eq!(q("ignored", &v), "a=1&b=x");
    }

    #[test]
    fn empty_string_kept() {
        assert_eq!(q("s", &""), "s=");
    }

    #[test]
    fn null_in_array_skipped() {
        assert_eq!(q("k", &vec![Some(1), None]), "k=1");
    }

    #[test]
    fn nested_error_single_prefix() {
        let e = QueryParam::new("x", &vec![vec![1]])
            .to_query_string()
            .unwrap_err();
        assert_eq!(e.matches("query param").count(), 1, "{e}");
    }

    #[test]
    fn query_error_fails_build() {
        let rb = super::reqwest::Client::new()
            .get("http://h/p")
            .query(&QueryParam::new("x", &vec![vec![1]]));
        assert!(rb.build().is_err());
    }

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => v,
            std::task::Poll::Pending => panic!("delegated request pending"),
        }
    }

    fn captured_wire(send: impl FnOnce()) -> String {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let sink_seen = std::sync::Arc::clone(&seen);
        crate::capsink::with_cap_sink(
            Box::new(move |_: &str, json: &str| {
                *sink_seen.lock().unwrap() = json.to_owned();
                Ok(r#"{"status":200,"headers":[],"body":""}"#.to_owned())
            }),
            send,
        );
        seen.lock().unwrap().clone()
    }

    #[test]
    fn sensitive_header_values_never_debug_print() -> anyhow::Result<()> {
        let mut map = super::header::HeaderMap::new();
        for name in [
            "authorization",
            "Proxy-Authorization",
            "cookie",
            "set-cookie",
            "X-Api-Key",
        ] {
            map.append(
                super::header::HeaderName::from_bytes(name.as_bytes())?,
                "hunter2".parse::<super::header::HeaderValue>()?,
            );
        }
        let mut custom = "hunter2".parse::<super::header::HeaderValue>()?;
        custom.set_sensitive(true);
        map.append(super::header::HeaderName::from_static("x-custom"), custom);
        map.append(
            super::header::HeaderName::from_static("accept"),
            super::header::HeaderValue::from_static("application/json"),
        );
        let out = format!("{map:?}");
        assert!(!out.contains("hunter2"), "{out}");
        assert!(out.contains("application/json"), "{out}");
        let req = super::reqwest::Client::new()
            .get("http://x/")
            .headers(map)
            .build()?;
        assert!(!format!("{req:?}").contains("hunter2"));
        Ok(())
    }

    #[test]
    fn client_timeout_reaches_the_wire() -> anyhow::Result<()> {
        let client = super::reqwest::ClientBuilder::new()
            .timeout(::std::time::Duration::from_secs(7))
            .connect_timeout(::std::time::Duration::from_secs(3))
            .build()?;
        let wire = captured_wire(|| {
            block_on(client.get("http://x/").send()).unwrap();
        });
        assert!(wire.contains("\"timeout_ms\":7000"), "{wire}");
        assert!(wire.contains("\"connect_timeout_ms\":3000"), "{wire}");
        Ok(())
    }

    #[test]
    fn request_timeout_overrides_client_default() -> anyhow::Result<()> {
        let client = super::reqwest::ClientBuilder::new()
            .timeout(::std::time::Duration::from_secs(7))
            .build()?;
        let wire = captured_wire(|| {
            let req = client
                .get("http://x/")
                .timeout(::std::time::Duration::from_secs(2))
                .build()
                .unwrap();
            block_on(client.execute(req)).unwrap();
        });
        assert!(wire.contains("\"timeout_ms\":2000"), "{wire}");
        Ok(())
    }

    #[test]
    fn basic_auth_sets_header_and_redacts() -> anyhow::Result<()> {
        let client = super::api_client::ApiClientBuilder::new()
            .basic("alice", &::utils::secret::Secret::new("s3cret".to_owned()))?
            .build()?;
        assert!(!format!("{client:?}").contains("s3cret"));
        assert!(!format!("{client:?}").contains("YWxpY2U6czNjcmV0"));
        let wire = captured_wire(|| {
            block_on(client.get("http://x/").send()).unwrap();
        });
        assert!(wire.contains("Basic YWxpY2U6czNjcmV0"), "{wire}");
        Ok(())
    }

    #[test]
    fn basic_rejects_colon_in_user() {
        assert!(
            super::api_client::ApiClientBuilder::new()
                .basic("al:ice", &::utils::secret::Secret::new("p".to_owned()))
                .is_err()
        );
    }

    #[test]
    fn repeated_authorization_yields_one_header() -> anyhow::Result<()> {
        let client = super::api_client::ApiClientBuilder::new()
            .bearer("tok-xyz")?
            .basic("alice", &::utils::secret::Secret::new("s3cret".to_owned()))?
            .build()?;
        let wire = captured_wire(|| {
            block_on(client.get("http://x/").send()).unwrap();
        });
        assert!(!wire.contains("tok-xyz"), "{wire}");
        assert_eq!(wire.matches("Basic YWxpY2U6czNjcmV0").count(), 1, "{wire}");
        Ok(())
    }

    #[test]
    fn header_map_insert_replaces_case_insensitively() -> anyhow::Result<()> {
        let mut map = super::header::HeaderMap::new();
        map.append(
            super::header::HeaderName::from_static("x-a"),
            super::header::HeaderValue::from_static("1"),
        );
        map.insert(
            super::header::HeaderName::from_bytes(b"X-A")?,
            super::header::HeaderValue::from_static("2"),
        );
        assert_eq!(map.iter().count(), 1);
        assert_eq!(map.get("x-a").unwrap().to_str()?, "2");
        Ok(())
    }

    #[test]
    fn scrub_keyword_headers_are_sensitive() -> anyhow::Result<()> {
        let mut map = super::header::HeaderMap::new();
        for name in [
            "x-auth-token",
            "X-Vault-Token",
            "x-gitea-token",
            "x-client-secret",
        ] {
            map.append(
                super::header::HeaderName::from_bytes(name.as_bytes())?,
                "hunter2".parse::<super::header::HeaderValue>()?,
            );
        }
        assert!(map.iter().all(|(_, v)| v.is_sensitive()));
        assert!(!format!("{map:?}").contains("hunter2"));
        Ok(())
    }

    fn failed_send(reply: String) -> super::reqwest::Error {
        crate::capsink::with_cap_sink(Box::new(move |_: &str, _: &str| Err(reply.clone())), || {
            block_on(super::reqwest::Client::new().get("http://x/").send()).unwrap_err()
        })
    }

    #[test]
    fn transport_error_reports_timeout_and_connect_kinds() {
        let m = crate::capsink::ERROR_KIND_MARKER;
        let err = failed_send(format!(
            "{m}{}{m}http.request: request timed out after 5ms",
            plugin_proto::HTTP_TIMEOUT
        ));
        assert!(err.is_timeout() && !err.is_connect());
        assert!(
            err.to_string().ends_with("request timed out after 5ms"),
            "{err}"
        );
        let err = failed_send(format!("{m}{}{m}refused", plugin_proto::HTTP_CONNECT));
        assert!(err.is_connect() && !err.is_timeout());
        let err = failed_send("boom".into());
        assert!(!err.is_timeout() && !err.is_connect());
    }
}
