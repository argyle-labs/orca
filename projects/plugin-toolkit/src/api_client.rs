use crate::authorization::{Authorization, SensitiveHeaders, reject_authorization_header};
use crate::envelope::{EnvelopeTooLarge, MAX_ENVELOPE_BYTES, peel_envelope};
use crate::logging::Redacted;
use anyhow::{Context, Result, bail};
use reqwest::{
    Client, Url,
    header::{HeaderMap, HeaderValue},
};
use std::fmt;
use std::time::Duration;
use utils::secret::Secret;

pub use reqwest::header::HeaderName;

pub const DEFAULT_TIMEOUT_SECS: u64 = 15;

#[derive(Debug)]
pub struct ApiClientBuilder {
    headers: HeaderMap,
    authorization: Authorization,
    insecure: bool,
    timeout: Duration,
    cookie_store: bool,
}

impl Default for ApiClientBuilder {
    fn default() -> Self {
        Self {
            headers: HeaderMap::new(),
            authorization: Authorization::default(),
            insecure: false,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            cookie_store: false,
        }
    }
}

impl ApiClientBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn header(mut self, name: &str, value: impl AsRef<str>) -> Result<Self> {
        reject_authorization_header(name)?;
        self.headers.insert_sensitive(name, value.as_ref())?;
        Ok(self)
    }

    #[must_use]
    pub fn bearer(mut self, token: &Secret<String>) -> Self {
        self.authorization.set_bearer(token);
        self
    }

    pub fn basic_auth(mut self, user: &Secret<String>, pass: &Secret<String>) -> Result<Self> {
        self.authorization.set_basic(user, pass)?;
        Ok(self)
    }

    pub fn custom_authorization(
        mut self,
        name: &HeaderName,
        template: &'static str,
        token: &Secret<String>,
    ) -> Result<Self> {
        self.authorization
            .set_template(name.as_str(), template, token)?;
        Ok(self)
    }

    #[must_use]
    pub const fn insecure(mut self, on: bool) -> Self {
        self.insecure = on;
        self
    }

    #[must_use]
    pub const fn timeout(mut self, dur: Duration) -> Self {
        self.timeout = dur;
        self
    }

    #[must_use]
    pub const fn cookie_store(mut self, on: bool) -> Self {
        self.cookie_store = on;
        self
    }

    pub fn build(self) -> Result<Client> {
        let Self {
            mut headers,
            authorization,
            insecure,
            timeout,
            cookie_store,
        } = self;
        authorization.apply(&mut headers)?;
        net::http::upstream_api_client(net::http::UpstreamApi {
            headers,
            tls: if insecure {
                net::http::Tls::Insecure
            } else {
                net::http::Tls::Verify
            },
            timeout,
            cookie_store,
        })
        .context("build reqwest client")
    }
}

impl SensitiveHeaders for HeaderMap {
    fn insert_sensitive(&mut self, name: &str, value: &str) -> Result<()> {
        let name = HeaderName::from_bytes(name.as_bytes())
            .with_context(|| format!("invalid HTTP header name: {name:?}"))?;
        let mut value = HeaderValue::from_str(value)
            .with_context(|| format!("invalid HTTP header value for {name}"))?;
        value.set_sensitive(true);
        self.insert(name, value);
        Ok(())
    }
}

pub async fn exec_peeling_envelope(
    client: &Client,
    request: reqwest::Request,
    key: &str,
) -> reqwest::Result<reqwest::Response> {
    exec_peeling_within(client, request, key, MAX_ENVELOPE_BYTES).await
}

async fn exec_peeling_within(
    client: &Client,
    request: reqwest::Request,
    key: &str,
    limit: usize,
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
    let Some(body) = net::http::read_within(resp, limit)
        .await
        .map_err(reqwest::Error::without_url)?
    else {
        return envelope_too_large(status).await;
    };
    match peel_envelope(&body, key) {
        Some(inner) => {
            headers.remove(reqwest::header::CONTENT_LENGTH);
            Ok(rebuild(status, headers, inner.into()))
        }
        None => Ok(rebuild(status, headers, body.into())),
    }
}

async fn envelope_too_large(status: reqwest::StatusCode) -> reqwest::Result<reqwest::Response> {
    rebuild(status, HeaderMap::new(), envelope_too_large_body())
        .bytes()
        .await
        .map_err(reqwest::Error::without_url)
        .map(|_| rebuild(status, HeaderMap::new(), envelope_too_large_body()))
}

fn envelope_too_large_body() -> reqwest::Body {
    let chunk: Result<Vec<u8>, EnvelopeTooLarge> = Err(EnvelopeTooLarge);
    reqwest::Body::wrap_stream(futures_util::stream::once(std::future::ready(chunk)))
}

fn rebuild(
    status: reqwest::StatusCode,
    headers: HeaderMap,
    body: reqwest::Body,
) -> reqwest::Response {
    let mut resp = http::Response::new(body);
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    reqwest::Response::from(resp)
}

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
    use crate::authorization::tests::secret;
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
            .header("x-api-key", "abc\nXSS")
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
        let resp = exec_peeling_envelope(&client, req, "data").await.unwrap();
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
        let resp = exec_peeling_envelope(&client, req, "data").await.unwrap();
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
        let resp = exec_peeling_envelope(&client, req, "data").await.unwrap();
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
        let resp = exec_peeling_envelope(&client, req, "data").await.unwrap();
        assert_eq!(resp.status(), 500);
        assert_eq!(resp.text().await.unwrap(), r#"{"data":"ignored"}"#);
    }

    fn is_envelope_too_large(err: &reqwest::Error) -> bool {
        std::iter::successors(std::error::Error::source(err), |e| e.source())
            .any(<dyn std::error::Error>::is::<EnvelopeTooLarge>)
    }

    async fn envelope_server(body: ResponseTemplate) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(body.insert_header(
                http::header::CONTENT_TYPE,
                utils::mime::ContentType::Json.as_str(),
            ))
            .mount(&server)
            .await;
        server
    }

    async fn exec_within(uri: &str, limit: usize) -> reqwest::Result<reqwest::Response> {
        let client = ApiClientBuilder::new().build().unwrap();
        let req = client.get(uri).build().unwrap();
        exec_peeling_within(&client, req, "data", limit).await
    }

    #[tokio::test]
    async fn body_of_exactly_the_cap_is_accepted() {
        install_crypto();
        let body = br#"{"data":[1]}"#;
        let server =
            envelope_server(ResponseTemplate::new(200).set_body_bytes(body.to_vec())).await;
        let resp = exec_within(&server.uri(), body.len()).await.unwrap();
        assert_eq!(resp.text().await.unwrap(), "[1]");
    }

    #[tokio::test]
    async fn body_over_the_cap_is_rejected_at_execute() {
        install_crypto();
        let server = envelope_server(
            ResponseTemplate::new(200).set_body_bytes(br#"{"data":[1,2,3]}"#.to_vec()),
        )
        .await;
        let err = exec_within(&server.uri(), 4).await.unwrap_err();
        assert!(is_envelope_too_large(&err), "{err:?}");
        assert!(err.url().is_none(), "{err:?}");
    }

    #[tokio::test]
    async fn envelope_too_large_errors_eagerly() {
        let err = envelope_too_large(reqwest::StatusCode::OK)
            .await
            .unwrap_err();
        assert!(is_envelope_too_large(&err), "{err:?}");
    }

    #[tokio::test]
    async fn declared_length_over_the_cap_is_rejected_before_the_body() {
        install_crypto();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            tokio::io::AsyncReadExt::read(&mut sock, &mut buf)
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::write_all(
                &mut sock,
                b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 9\r\n\r\n",
            )
            .await
            .unwrap();
            std::future::pending::<()>().await;
        });
        let err = tokio::time::timeout(
            Duration::from_secs(2),
            exec_within(&format!("http://{addr}/"), 8),
        )
        .await
        .unwrap()
        .unwrap_err();
        server.abort();
        assert!(is_envelope_too_large(&err), "{err:?}");
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        install_crypto();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/from"))
            .respond_with(ResponseTemplate::new(302).insert_header("location", "/to"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/to"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
        let client = ApiClientBuilder::new().build().unwrap();
        let resp = client
            .get(format!("{}/from", server.uri()))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 302);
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
            .and(header(http::header::AUTHORIZATION, "Bearer tok-xyz"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let http = ApiClientBuilder::new()
            .bearer(&secret("tok-xyz"))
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
            .and(header(
                http::header::AUTHORIZATION,
                "Basic YWxpY2U6czNjcmV0",
            ))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let builder = ApiClientBuilder::new()
            .basic_auth(&secret("alice"), &secret("s3cret"))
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
    fn header_rejects_authorization_name() {
        let err = ApiClientBuilder::new()
            .header("Authorization", "Bearer x")
            .unwrap_err();
        assert!(err.to_string().contains("bearer"), "{err}");
    }

    #[test]
    fn bearer_with_newline_fails_at_build() {
        install_crypto();
        assert!(
            ApiClientBuilder::new()
                .bearer(&secret("tok\r\nX-Evil: 1"))
                .build()
                .is_err()
        );
    }

    #[test]
    fn bearer_then_basic_yields_one_authorization() {
        let mut headers = HeaderMap::new();
        let mut auth = Authorization::default();
        auth.set_bearer(&secret("tok-xyz"));
        auth.set_basic(&secret("alice"), &secret("s3cret")).unwrap();
        auth.apply(&mut headers).unwrap();
        assert_eq!(
            headers.get_all(http::header::AUTHORIZATION).iter().count(),
            1
        );
        assert_eq!(
            headers[http::header::AUTHORIZATION],
            "Basic YWxpY2U6czNjcmV0"
        );
    }

    fn built_header_is_sensitive(builder: ApiClientBuilder, value: &str) {
        install_crypto();
        let dbg = format!("{:?}", builder.build().unwrap());
        assert!(dbg.contains("Sensitive") && !dbg.contains(value), "{dbg}");
    }

    #[test]
    fn bearer_header_is_sensitive() {
        built_header_is_sensitive(
            ApiClientBuilder::new().bearer(&secret("tok-xyz")),
            "tok-xyz",
        );
    }

    #[test]
    fn basic_header_is_sensitive() {
        let builder = ApiClientBuilder::new()
            .basic_auth(&secret("alice"), &secret("s3cret"))
            .unwrap();
        built_header_is_sensitive(builder, "YWxpY2U6czNjcmV0");
    }

    #[test]
    fn custom_authorization_header_is_sensitive() {
        let builder = ApiClientBuilder::new()
            .custom_authorization(
                &HeaderName::from_static("x-emby-token"),
                "Token {}",
                &secret("tok-xyz"),
            )
            .unwrap();
        built_header_is_sensitive(builder, "tok-xyz");
    }

    #[test]
    fn builder_debug_hides_bearer_token() {
        let b = ApiClientBuilder::new().bearer(&secret("tok-xyz"));
        let dbg = format!("{b:?}");
        assert!(!dbg.contains("tok-xyz"), "{dbg}");
    }
}
