use anyhow::Result;
use contract::resource::Method;
use dispatch::cli::{DaemonClient, DaemonEndpoint, FrameFn};
use std::future::Future;
use std::pin::Pin;
use tool_registry::resource::V1Call;
use utils::json::JsonRpcValue;

#[derive(Debug, Clone, Copy)]
pub struct HttpDaemonClient;

impl HttpDaemonClient {
    pub fn install() {
        dispatch::cli::set_daemon_client(Box::new(Self));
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

fn credentials(dir: &std::path::Path) -> Vec<(&'static str, String)> {
    let session = read_session_id(dir).map(|sid| ("cookie", format!("orca_session={sid}")));
    let loopback = read_loopback_token(dir).map(|tok| ("authorization", format!("Bearer {tok}")));
    session.into_iter().chain(loopback).collect()
}

fn daemon_credentials(daemon: &DaemonEndpoint) -> Vec<(&'static str, String)> {
    daemon.state_dir().map(credentials).unwrap_or_default()
}

fn authorized(
    daemon: &DaemonEndpoint,
    req: net::http::RequestBuilder,
) -> net::http::RequestBuilder {
    daemon_credentials(daemon)
        .into_iter()
        .fold(req, |req, (name, value)| req.header(name, value))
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
            let resp = authorized(daemon, local_request(req))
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
            for (name, value) in daemon_credentials(daemon) {
                request.headers_mut().insert(name, value.parse()?);
            }
            let (mut socket, _) = tokio_tungstenite::connect_async(request)
                .await
                .map_err(|e| anyhow::anyhow!("watch {url}: {e}"))?;
            while let Some(message) = socket.next().await {
                match message? {
                    Message::Text(text) => frames(text.as_bytes().to_vec())?,
                    Message::Binary(bytes) => frames(bytes.to_vec())?,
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

    fn state_dir(session: Option<&str>, loopback: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if let Some(sid) = session {
            std::fs::write(dir.path().join("session"), sid).unwrap();
        }
        if let Some(tok) = loopback {
            std::fs::create_dir_all(dir.path().join("secrets")).unwrap();
            std::fs::write(dir.path().join("secrets").join("loopback.token"), tok).unwrap();
        }
        dir
    }

    #[test]
    fn a_session_travels_with_the_loopback_token_so_a_rejected_session_still_authenticates() {
        let dir = state_dir(Some("sid-1\n"), Some("tok-1"));
        assert_eq!(
            credentials(dir.path()),
            vec![
                ("cookie", "orca_session=sid-1".to_owned()),
                ("authorization", "Bearer tok-1".to_owned()),
            ]
        );
    }

    #[test]
    fn only_the_credentials_on_disk_are_presented() {
        let loopback_only = state_dir(None, Some("tok-1"));
        assert_eq!(
            credentials(loopback_only.path()),
            vec![("authorization", "Bearer tok-1".to_owned())]
        );
        let session_only = state_dir(Some("sid-1"), None);
        assert_eq!(
            credentials(session_only.path()),
            vec![("cookie", "orca_session=sid-1".to_owned())]
        );
        assert!(credentials(state_dir(Some("  "), None).path()).is_empty());
    }
}
