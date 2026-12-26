use crate::logging::Redacted;
use anyhow::{Context, Result, bail};
use reqwest::{
    Client, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

/// Shared connect+request timeout for plugin-built HTTP clients. Matches
/// progenitor's generated default so swapping a typed-client default
/// constructor for `new_with_client` is behaviour-preserving.
pub const DEFAULT_TIMEOUT_SECS: u64 = 15;

/// Composable `reqwest::Client` builder for plugin transports.
///
/// Holds the set of headers to send by default, a self-signed-cert
/// allow flag, and a uniform timeout. `build()` produces a
/// `reqwest::Client` ready to hand to a progenitor-generated
/// `Client::new_with_client`.
#[derive(Debug)]
pub struct ApiClientBuilder {
    headers: HeaderMap,
    insecure: bool,
    timeout: Duration,
    cookie_store: bool,
}

impl Default for ApiClientBuilder {
    fn default() -> Self {
        Self {
            headers: HeaderMap::new(),
            insecure: false,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            cookie_store: false,
        }
    }
}

impl ApiClientBuilder {
    /// New builder with no headers, TLS verification on, default timeout.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a default header sent on every request. Marks the value
    /// sensitive so debug formatting can't leak it. Returns `Err` if the
    /// header name or value contains bytes that aren't valid in an HTTP
    /// header (newlines, NULs, etc.) — the caller's config should be
    /// validated upstream, this is the final wire guard.
    pub fn header(mut self, name: &str, value: impl AsRef<str>) -> Result<Self> {
        let name = HeaderName::from_bytes(name.as_bytes())
            .with_context(|| format!("invalid HTTP header name: {name:?}"))?;
        let mut v = HeaderValue::from_str(value.as_ref())
            .with_context(|| format!("invalid HTTP header value for {name}"))?;
        v.set_sensitive(true);
        self.headers.insert(name, v);
        Ok(self)
    }

    /// `Authorization: Bearer <token>` shorthand.
    pub fn bearer(self, token: impl AsRef<str>) -> Result<Self> {
        self.header("authorization", format!("Bearer {}", token.as_ref()))
    }

    pub fn basic(
        self,
        user: impl AsRef<str>,
        password: &::utils::secret::Secret<String>,
    ) -> Result<Self> {
        let user = user.as_ref();
        if user.contains(':') {
            bail!("basic auth user-id must not contain ':'");
        }
        let creds = ::utils::secret::Secret::new(format!("{user}:{}", password.expose_secret()));
        let value = ::utils::secret::Secret::new(format!(
            "Basic {}",
            ::utils::encoding::base64_encode(creds.expose_secret().as_bytes())
        ));
        self.header("authorization", value.expose_secret())
    }

    /// Skip TLS certificate verification. Required for homelab Proxmox
    /// nodes and any other endpoint behind a self-signed cert.
    #[must_use]
    pub const fn insecure(mut self, on: bool) -> Self {
        self.insecure = on;
        self
    }

    /// Override the connect+request timeout. Defaults to
    /// `DEFAULT_TIMEOUT_SECS`.
    #[must_use]
    pub const fn timeout(mut self, dur: Duration) -> Self {
        self.timeout = dur;
        self
    }

    /// Persist cookies across requests. Required for session-cookie
    /// auth flows (e.g. *arr `/login` form post).
    #[must_use]
    pub const fn cookie_store(mut self, on: bool) -> Self {
        self.cookie_store = on;
        self
    }

    /// Materialise the `reqwest::Client`.
    pub fn build(self) -> Result<Client> {
        // reqwest links `rustls-no-provider`, so a process-default rustls
        // `CryptoProvider` must be installed before the first `Client::build`
        // or reqwest panics (non-unwinding → aborts the host process). orca
        // core installs one at startup, but a plugin cdylib carries its own
        // copy of rustls' statics: the host's install never reaches the
        // plugin's provider slot. Install one here, idempotently, so every
        // plugin building a client through this toolkit is self-sufficient.
        tls::ensure_crypto_provider();
        let Self {
            headers,
            insecure,
            timeout,
            cookie_store,
        } = self;
        net::http::reqwest_builder()
            .default_headers(headers)
            .danger_accept_invalid_certs(insecure)
            .connect_timeout(timeout)
            .timeout(timeout)
            .cookie_store(cookie_store)
            .retry(retry_policy())
            .build()
            .context("build reqwest client")
    }
}

struct AnyHost;

impl PartialEq<&str> for AnyHost {
    fn eq(&self, _: &&str) -> bool {
        true
    }
}

fn retry_policy() -> reqwest::retry::Builder {
    reqwest::retry::for_host(AnyHost)
        .max_retries_per_request(2)
        .classify_fn(|rr| {
            let idempotent = matches!(
                *rr.method(),
                reqwest::Method::GET
                    | reqwest::Method::HEAD
                    | reqwest::Method::PUT
                    | reqwest::Method::DELETE
                    | reqwest::Method::OPTIONS
            );
            let transient = rr.status().map_or_else(
                || rr.error().is_some(),
                |s| matches!(s.as_u16(), 429 | 502 | 503 | 504),
            );
            if idempotent && transient {
                rr.retryable()
            } else {
                rr.success()
            }
        })
}

// ── Response envelope unwrapping ─────────────────────────────────────────────

pub async fn exec_with_unwrapper(
    client: &Client,
    request: reqwest::Request,
    key: &str,
) -> reqwest::Result<reqwest::Response> {
    let resp = client
        .execute(request)
        .await
        .map_err(reqwest::Error::without_url)?;

    let is_json = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("json"));
    if !resp.status().is_success() || !is_json {
        return Ok(resp);
    }

    let status = resp.status();
    let mut headers = resp.headers().clone();
    let body = resp.bytes().await.map_err(reqwest::Error::without_url)?;

    let Some(inner) = serde_json::from_slice::<HashMap<String, Box<RawValue>>>(&body)
        .ok()
        .and_then(|mut envelope| envelope.remove(key))
    else {
        return Ok(rebuild(status, headers, body.to_vec()));
    };
    headers.remove(reqwest::header::CONTENT_LENGTH);
    Ok(rebuild(status, headers, inner.get().as_bytes().to_vec()))
}

/// Reassemble a `reqwest::Response` from parts + an owned body. Used only by
/// [`exec_with_unwrapper`]; the progenitor client reads status, headers, and
/// bytes, so dropping the original URL/extensions is immaterial.
fn rebuild(status: reqwest::StatusCode, headers: HeaderMap, body: Vec<u8>) -> reqwest::Response {
    let mut resp = http::Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    reqwest::Response::from(resp)
}

// ── Credentials ────────────────────────────────────────────────────────────

/// Static API key (e.g. *arr's `config.xml > ApiKey`, ntfy access token).
/// Wraps the secret in [`Redacted`] so `Debug` never reveals it and memory
/// is zeroed on drop.
pub struct ApiKey(Redacted<String>);

impl ApiKey {
    #[must_use]
    pub const fn new(key: String) -> Self {
        Self(Redacted::new(key))
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ApiKey").field(&self.0).finish()
    }
}

/// Browser-style username + password credentials for form-based login
/// flows (e.g. *arr `/login`). Password is wrapped in [`Redacted`].
pub struct Credentials {
    pub username: String,
    password: Redacted<String>,
}

impl Credentials {
    #[must_use]
    pub const fn new(username: String, password: String) -> Self {
        Self {
            username,
            password: Redacted::new(password),
        }
    }

    #[must_use]
    pub fn expose_password(&self) -> &str {
        self.password.expose()
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &self.password)
            .finish()
    }
}

// ── Multipart form login ───────────────────────────────────────────────────

#[derive(Debug)]
pub struct LoginSession {
    client: Client,
}

impl LoginSession {
    #[must_use]
    pub fn into_inner(self) -> Client {
        self.client
    }

    #[must_use]
    pub const fn client(&self) -> &Client {
        &self.client
    }
}

pub async fn multipart_form_login(
    base_url: &str,
    login_path: &str,
    creds: &Credentials,
) -> Result<LoginSession> {
    let client = ApiClientBuilder::new().cookie_store(true).build()?;
    let url = Url::parse(base_url)
        .and_then(|u| u.join(login_path))
        .context("invalid base_url")?;
    let form = reqwest::multipart::Form::new()
        .text("username", creds.username.clone())
        .text("password", creds.expose_password().to_owned())
        .text("rememberMe", "on");
    let resp = client
        .post(url)
        .multipart(form)
        .send()
        .await
        .context("login request failed")?;
    let status = resp.status();
    if !status.is_success() && !status.is_redirection() {
        bail!(
            "login failed: HTTP {} from /{login_path} (body bytes: {})",
            status,
            resp.bytes().await.map_or(0, |b| b.len())
        );
    }
    Ok(LoginSession { client })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn install_crypto() {
        tls::ensure_crypto_provider();
    }

    #[test]
    fn rejects_header_name_with_invalid_bytes() {
        let err = ApiClientBuilder::new()
            .header("X-Bad Name", "ok")
            .unwrap_err();
        assert!(err.to_string().contains("invalid HTTP header name"));
    }

    #[test]
    fn rejects_header_value_with_newline() {
        let err = ApiClientBuilder::new()
            .header("authorization", "Bearer abc\nXSS")
            .unwrap_err();
        assert!(err.to_string().contains("invalid HTTP header value"));
    }

    #[test]
    fn builds_with_no_headers() {
        install_crypto();
        assert!(ApiClientBuilder::new().build().is_ok());
    }

    #[tokio::test]
    async fn header_is_attached_to_outgoing_requests() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/probe"))
            .and(header("x-api-key", "abc-123"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let http = ApiClientBuilder::new()
            .header("x-api-key", "abc-123")
            .unwrap()
            .build()
            .unwrap();
        let r = http
            .get(format!("{}/probe", server.uri()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    #[tokio::test]
    async fn unwraps_data_envelope_on_success_json() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": {"version": "9.1.9"}})),
            )
            .mount(&server)
            .await;
        let client = ApiClientBuilder::new().build().unwrap();
        let req = client.get(format!("{}/v", server.uri())).build().unwrap();
        let resp = exec_with_unwrapper(&client, req, "data").await.unwrap();
        assert_eq!(resp.text().await.unwrap(), r#"{"version":"9.1.9"}"#);
    }

    #[tokio::test]
    async fn unwraps_data_envelope_wrapping_an_array() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/list"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": [1, 2, 3]})),
            )
            .mount(&server)
            .await;
        let client = ApiClientBuilder::new().build().unwrap();
        let req = client
            .get(format!("{}/list", server.uri()))
            .build()
            .unwrap();
        let resp = exec_with_unwrapper(&client, req, "data").await.unwrap();
        assert_eq!(resp.text().await.unwrap(), "[1,2,3]");
    }

    #[tokio::test]
    async fn passes_through_body_without_the_key() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/raw"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"version": "1.0"})),
            )
            .mount(&server)
            .await;
        let client = ApiClientBuilder::new().build().unwrap();
        let req = client.get(format!("{}/raw", server.uri())).build().unwrap();
        let resp = exec_with_unwrapper(&client, req, "data").await.unwrap();
        assert_eq!(resp.text().await.unwrap(), r#"{"version":"1.0"}"#);
    }

    #[tokio::test]
    async fn passes_through_error_responses_untouched() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/err"))
            .respond_with(
                ResponseTemplate::new(500).set_body_json(serde_json::json!({"data": "ignored"})),
            )
            .mount(&server)
            .await;
        let client = ApiClientBuilder::new().build().unwrap();
        let req = client.get(format!("{}/err", server.uri())).build().unwrap();
        let resp = exec_with_unwrapper(&client, req, "data").await.unwrap();
        assert_eq!(resp.status(), 500);
        assert_eq!(resp.text().await.unwrap(), r#"{"data":"ignored"}"#);
    }

    #[tokio::test]
    async fn idempotent_request_retries_transient_status() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let client = ApiClientBuilder::new().build().unwrap();
        let resp = client.get(server.uri()).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
    }

    #[tokio::test]
    async fn post_is_not_retried() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
        let client = ApiClientBuilder::new().build().unwrap();
        let resp = client.post(server.uri()).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 503);
    }

    #[tokio::test]
    async fn bearer_shorthand_attaches_authorization_header() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/probe"))
            .and(header("authorization", "Bearer tok-xyz"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let http = ApiClientBuilder::new()
            .bearer("tok-xyz")
            .unwrap()
            .build()
            .unwrap();
        let r = http
            .get(format!("{}/probe", server.uri()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    #[tokio::test]
    async fn basic_attaches_authorization_header_and_redacts() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/probe"))
            .and(header("authorization", "Basic YWxpY2U6czNjcmV0"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let builder = ApiClientBuilder::new()
            .basic("alice", &::utils::secret::Secret::new("s3cret".to_owned()))
            .unwrap();
        let dbg = format!("{builder:?}");
        assert!(
            !dbg.contains("YWxpY2U6czNjcmV0") && !dbg.contains("s3cret"),
            "{dbg}"
        );
        let http = builder.build().unwrap();
        let r = http
            .get(format!("{}/probe", server.uri()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }

    #[test]
    fn basic_rejects_colon_in_user() {
        assert!(
            ApiClientBuilder::new()
                .basic("al:ice", &::utils::secret::Secret::new("p".to_owned()))
                .is_err()
        );
    }

    #[test]
    fn bearer_then_basic_yields_one_authorization() {
        let b = ApiClientBuilder::new()
            .bearer("tok-xyz")
            .unwrap()
            .basic("alice", &::utils::secret::Secret::new("s3cret".to_owned()))
            .unwrap();
        assert_eq!(b.headers.get_all("authorization").iter().count(), 1);
        assert_eq!(b.headers["authorization"], "Basic YWxpY2U6czNjcmV0");
    }
}
