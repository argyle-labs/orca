use anyhow::Result;
use contract::resource::Method;
use dispatch::cli::{DaemonClient, DaemonEndpoint, FrameFn};
use std::future::Future;
use std::pin::Pin;
use tool_registry::resource::V1Call;
use utils::json::JsonRpcValue;
use utils::secret::Secret;

#[derive(Debug, Clone)]
pub struct HttpDaemonClient {
    env_token: Option<Secret<String>>,
}

impl HttpDaemonClient {
    pub fn install(env_token: Option<Secret<String>>) {
        dispatch::cli::set_daemon_client(Box::new(Self { env_token }));
    }

    fn credential(&self, daemon: &DaemonEndpoint) -> Option<(&'static str, String)> {
        resolve_credential(
            daemon.state_dir(),
            self.env_token.as_ref().map(|t| t.expose_secret().as_str()),
        )
    }

    fn authorized(
        &self,
        daemon: &DaemonEndpoint,
        req: net::http::RequestBuilder,
    ) -> net::http::RequestBuilder {
        match self.credential(daemon) {
            Some((name, value)) => req.header(name, value),
            None => req,
        }
    }
}

fn read_session_id(dir: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join("session")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn read_loopback_token(dir: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join("secrets").join("loopback.token")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn bearer(token: &str) -> (&'static str, String) {
    ("authorization", format!("Bearer {token}"))
}

fn resolve_credential(
    dir: Option<&std::path::Path>,
    env_token: Option<&str>,
) -> Option<(&'static str, String)> {
    dir.and_then(read_session_id)
        .map(|sid| ("cookie", format!("orca_session={sid}")))
        .or_else(|| {
            env_token
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(bearer)
        })
        .or_else(|| dir.and_then(read_loopback_token).map(|tok| bearer(&tok)))
}

fn api_error(status: u16, text: &str) -> anyhow::Error {
    serde_json::from_str::<contract::api::ApiError>(text).map_or_else(
        |_| anyhow::anyhow!("local daemon returned {status}: {}", text.trim()),
        |api| contract::OrcaError::new(api.code, api.message).into(),
    )
}

impl DaemonClient for HttpDaemonClient {
    fn call<'a>(
        &'a self,
        daemon: &'a DaemonEndpoint,
        call: V1Call,
        correlation_id: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Result<JsonRpcValue>> + Send + 'a>> {
        Box::pin(async move {
            let url = format!("{}{}", daemon.url(), call.path);
            let http = net::http::shared();
            let mut req = match call.method {
                Method::List | Method::Get => http.get(&url),
                Method::Create => http.post(&url),
                Method::Patch | Method::BulkPatch => http.patch(&url),
                Method::Delete => http.delete(&url),
                Method::Upsert => http.put(&url),
            };
            for (key, value) in call.query {
                req = req.query(key, value);
            }
            if let Some(body) = call.body {
                req = req.json(body);
            }
            if let Some(cid) = correlation_id {
                req = req.header("x-correlation-id", cid);
            }
            let resp = self
                .authorized(daemon, local_request(req))
                .send_raw()
                .await
                .map_err(|e| anyhow::anyhow!("{url}: {e}"))?;
            let text = String::from_utf8_lossy(&resp.body).into_owned();
            if !(200..300).contains(&resp.status) {
                return Err(api_error(resp.status, &text));
            }
            serde_json::from_str(&text)
                .map_err(|e| anyhow::anyhow!("decode {} reply: {e} (body: {text})", call.path))
        })
    }

    fn watch<'a>(
        &'a self,
        daemon: &'a DaemonEndpoint,
        call: V1Call,
        frames: &'a mut FrameFn<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            use futures_util::StreamExt;
            use tokio_tungstenite::tungstenite::Message;
            use tokio_tungstenite::tungstenite::client::IntoClientRequest;

            let query: Vec<String> = call
                .query
                .iter()
                .map(|(key, value)| {
                    format!("{}={}", utils::url::encode(key), utils::url::encode(value))
                })
                .collect();
            let base = daemon.url().replacen("http", "ws", 1);
            let url = format!("{base}{}?{}", call.path, query.join("&"));
            let mut request = url.as_str().into_client_request()?;
            if let Some((name, value)) = self.credential(daemon) {
                request.headers_mut().insert(name, value.parse()?);
            }
            let (mut socket, _) = tokio_tungstenite::connect_async(request)
                .await
                .map_err(|e| anyhow::anyhow!("watch {url}: {e}"))?;
            while let Some(message) = socket.next().await {
                match message? {
                    Message::Text(text) => frames(text.as_bytes().to_vec())?,
                    Message::Binary(bytes) => frames(bytes.to_vec())?,
                    Message::Close(Some(frame))
                        if u16::from(frame.code) == tool_registry::resource::SESSION_ENDED =>
                    {
                        anyhow::bail!("{}", frame.reason);
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                }
            }
            Ok(())
        })
    }
}

const fn local_request(req: net::http::RequestBuilder) -> net::http::RequestBuilder {
    req.follow_redirects(false)
        .no_timeout()
        .max_body(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_dir(session: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if let Some(sid) = session {
            std::fs::write(dir.path().join("session"), sid).unwrap();
        }
        std::fs::create_dir_all(dir.path().join("secrets")).unwrap();
        std::fs::write(dir.path().join("secrets").join("loopback.token"), "tok-1").unwrap();
        dir
    }

    #[test]
    fn a_session_file_is_the_only_credential_even_beside_the_loopback_token() {
        let dir = state_dir(Some("revoked-sid\n"));
        assert_eq!(
            resolve_credential(Some(dir.path()), Some("env-tok")),
            Some(("cookie", "orca_session=revoked-sid".to_owned()))
        );
    }

    #[test]
    fn without_a_session_the_env_token_wins_over_the_loopback_token() {
        let dir = state_dir(None);
        assert_eq!(
            resolve_credential(Some(dir.path()), Some("env-tok")),
            Some(("authorization", "Bearer env-tok".to_owned()))
        );
    }

    #[test]
    fn the_env_token_authenticates_a_daemon_without_a_state_dir() {
        assert_eq!(
            resolve_credential(None, Some("env-tok")),
            Some(("authorization", "Bearer env-tok".to_owned()))
        );
    }

    #[test]
    fn a_blank_env_token_falls_through_to_the_loopback_token() {
        let dir = state_dir(None);
        assert_eq!(
            resolve_credential(Some(dir.path()), Some("  ")),
            Some(("authorization", "Bearer tok-1".to_owned()))
        );
    }

    #[test]
    fn without_a_session_or_env_token_the_loopback_token_is_presented() {
        let dir = state_dir(None);
        assert_eq!(
            resolve_credential(Some(dir.path()), None),
            Some(("authorization", "Bearer tok-1".to_owned()))
        );
    }
}
