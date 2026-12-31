use std::sync::{Arc, Mutex};
use std::time::Duration;
use utils::json::UpstreamJson;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::FutureExt;
use rust_socketio::Payload;
use rust_socketio::asynchronous::{Client, ClientBuilder};

pub type PushHandler = Arc<dyn Fn(UpstreamJson) + Send + Sync + 'static>;

#[derive(Debug, Clone)]
pub struct SocketConfig {
    pub url: String,
    pub accept_invalid_certs: bool,
    pub connect_timeout: Duration,
}

impl SocketConfig {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            accept_invalid_certs: false,
            connect_timeout: Duration::from_secs(20),
        }
    }

    #[must_use]
    pub const fn insecure(mut self, on: bool) -> Self {
        self.accept_invalid_certs = on;
        self
    }

    #[must_use]
    pub const fn connect_timeout(mut self, dur: Duration) -> Self {
        self.connect_timeout = dur;
        self
    }
}

pub struct SocketSession {
    client: Client,
}

impl std::fmt::Debug for SocketSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SocketSession").finish_non_exhaustive()
    }
}

fn fire_once(slot: &Mutex<Option<tokio::sync::oneshot::Sender<()>>>) {
    if let Ok(mut guard) = slot.lock()
        && let Some(tx) = guard.take()
    {
        tx.send(()).ok();
    }
}

impl SocketSession {
    pub async fn connect(cfg: SocketConfig) -> Result<Self> {
        Self::connect_with(cfg, Vec::new()).await
    }

    pub async fn connect_with(
        cfg: SocketConfig,
        handlers: Vec<(String, PushHandler)>,
    ) -> Result<Self> {
        let mut builder = ClientBuilder::new(cfg.url.clone()).reconnect(true);

        if cfg.accept_invalid_certs {
            let connector = native_tls::TlsConnector::builder()
                .danger_accept_invalid_certs(true)
                .danger_accept_invalid_hostnames(true)
                .build()
                .context("build insecure TLS connector")?;
            builder = builder.tls_config(connector);
        }

        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
        {
            let ready_tx = Arc::clone(&ready_tx);
            builder = builder.on(
                rust_socketio::Event::Connect,
                move |_payload: Payload, _client: Client| {
                    let ready_tx = Arc::clone(&ready_tx);
                    async move { fire_once(&ready_tx) }.boxed()
                },
            );
        }

        for (event, handler) in handlers {
            builder = builder.on(event, move |payload: Payload, _client: Client| {
                let handler = Arc::clone(&handler);
                async move {
                    handler(payload_to_value(payload));
                }
                .boxed()
            });
        }

        let client = ::utils::time::bounded(
            cfg.connect_timeout,
            format!("socket.io connect to {}", cfg.url),
            Box::pin(builder.connect()),
        )
        .await?
        .with_context(|| format!("socket.io connect to {}", cfg.url))?;

        let _readiness = tokio::time::timeout(cfg.connect_timeout, ready_rx).await;

        Ok(Self { client })
    }

    pub async fn emit_ack(
        &self,
        event: &str,
        args: UpstreamJson,
        timeout: Duration,
    ) -> Result<UpstreamJson> {
        self.emit_ack_args(event, vec![args], timeout).await
    }

    pub async fn emit_ack_args(
        &self,
        event: &str,
        args: Vec<UpstreamJson>,
        timeout: Duration,
    ) -> Result<UpstreamJson> {
        let (tx, rx) = tokio::sync::oneshot::channel::<UpstreamJson>();
        let tx = Arc::new(Mutex::new(Some(tx)));

        self.client
            .emit_with_ack(
                event.to_owned(),
                Payload::Text(args),
                timeout,
                move |payload: Payload, _client: Client| {
                    let tx = Arc::clone(&tx);
                    async move {
                        let Ok(mut guard) = tx.lock() else { return };
                        if let Some(tx) = guard.take() {
                            tx.send(payload_to_value(payload)).ok();
                        }
                    }
                    .boxed()
                },
            )
            .await
            .map_err(|e| anyhow!("emit_with_ack '{event}': {e}"))?;

        match ::utils::time::bounded(
            timeout + Duration::from_secs(1),
            format!("ack for '{event}'"),
            rx,
        )
        .await?
        {
            Ok(v) => Ok(unwrap_ack(v)),
            Err(_) => bail!("ack channel closed for '{event}'"),
        }
    }

    pub async fn emit(&self, event: &str, args: UpstreamJson) -> Result<()> {
        self.emit_args(event, vec![args]).await
    }

    pub async fn emit_args(&self, event: &str, args: Vec<UpstreamJson>) -> Result<()> {
        self.client
            .emit(event.to_owned(), Payload::Text(args))
            .await
            .map_err(|e| anyhow!("emit '{event}': {e}"))
    }

    pub async fn disconnect(self) -> Result<()> {
        self.client
            .disconnect()
            .await
            .map_err(|e| anyhow!("disconnect: {e}"))
    }
}

fn unwrap_ack(v: UpstreamJson) -> UpstreamJson {
    match v {
        UpstreamJson::Array(mut items) if items.len() == 1 => items.remove(0),
        other @ (UpstreamJson::Null
        | UpstreamJson::Bool(_)
        | UpstreamJson::Number(_)
        | UpstreamJson::String(_)
        | UpstreamJson::Array(_)
        | UpstreamJson::Object(_)) => other,
    }
}

fn payload_to_value(payload: Payload) -> UpstreamJson {
    if let Payload::Text(mut items) = payload {
        if items.len() == 1 {
            items.pop().unwrap_or(UpstreamJson::Null)
        } else {
            UpstreamJson::Array(items)
        }
    } else if let Payload::Binary(bytes) = payload {
        UpstreamJson::String(format!("<binary {} bytes>", bytes.len()))
    } else {
        UpstreamJson::Null
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_defaults_are_secure() {
        let c = SocketConfig::new("wss://dockge.lan:5001");
        assert_eq!(c.url, "wss://dockge.lan:5001");
        assert!(!c.accept_invalid_certs);
        assert_eq!(c.connect_timeout, Duration::from_secs(20));
        assert!(c.insecure(true).accept_invalid_certs);
    }

    #[test]
    fn payload_single_arg_is_unwrapped() {
        let p = Payload::Text(vec![json!({ "ok": true })]);
        assert_eq!(payload_to_value(p), json!({ "ok": true }));
    }

    #[test]
    fn payload_multi_arg_is_array() {
        let p = Payload::Text(vec![json!("a"), json!("b")]);
        assert_eq!(payload_to_value(p), json!(["a", "b"]));
    }

    #[test]
    fn unwrap_ack_strips_single_arg_array() {
        assert_eq!(
            unwrap_ack(json!([{ "ok": true, "token": "jwt" }])),
            json!({ "ok": true, "token": "jwt" })
        );
    }

    #[test]
    fn unwrap_ack_leaves_multi_arg_and_scalars() {
        assert_eq!(unwrap_ack(json!(["a", "b"])), json!(["a", "b"]));
        assert_eq!(unwrap_ack(json!({ "ok": true })), json!({ "ok": true }));
        assert_eq!(unwrap_ack(json!(null)), json!(null));
    }
}
