use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

pub(crate) type WebSocket = WebSocketStream<TokioIo<Upgraded>>;

#[derive(Debug)]
pub(crate) struct WebSocketUpgrade {
    accept_key: Option<HeaderValue>,
    on_upgrade: OnUpgrade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WebSocketUpgradeRejection {
    MethodNotGet,
    MethodNotConnect,
    InvalidConnectionHeader,
    InvalidUpgradeHeader,
    InvalidProtocolPseudoheader,
    InvalidWebSocketVersionHeader,
    WebSocketKeyHeaderMissing,
    InvalidWebSocketKeyHeader,
    ConnectionNotUpgradable,
}

impl WebSocketUpgradeRejection {
    const fn status_and_reason(self) -> (StatusCode, &'static str) {
        match self {
            Self::MethodNotGet => (
                StatusCode::METHOD_NOT_ALLOWED,
                "Request method must be `GET`",
            ),
            Self::MethodNotConnect => (
                StatusCode::METHOD_NOT_ALLOWED,
                "Request method must be `CONNECT`",
            ),
            Self::InvalidConnectionHeader => (
                StatusCode::BAD_REQUEST,
                "Connection header did not include 'upgrade'",
            ),
            Self::InvalidUpgradeHeader => (
                StatusCode::BAD_REQUEST,
                "`Upgrade` header did not include 'websocket'",
            ),
            Self::InvalidProtocolPseudoheader => (
                StatusCode::BAD_REQUEST,
                "`:protocol` pseudo-header did not include 'websocket'",
            ),
            Self::InvalidWebSocketVersionHeader => (
                StatusCode::BAD_REQUEST,
                "`Sec-WebSocket-Version` header did not include '13'",
            ),
            Self::WebSocketKeyHeaderMissing => (
                StatusCode::BAD_REQUEST,
                "`Sec-WebSocket-Key` header missing",
            ),
            Self::InvalidWebSocketKeyHeader => (
                StatusCode::BAD_REQUEST,
                "`Sec-WebSocket-Key` header is invalid",
            ),
            Self::ConnectionNotUpgradable => (
                StatusCode::UPGRADE_REQUIRED,
                "WebSocket request couldn't be upgraded since no upgrade state was present",
            ),
        }
    }
}

impl IntoResponse for WebSocketUpgradeRejection {
    fn into_response(self) -> Response {
        self.status_and_reason().into_response()
    }
}

impl<S: Send + Sync> FromRequestParts<S> for WebSocketUpgrade {
    type Rejection = WebSocketUpgradeRejection;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let accept_key = if parts.version <= Version::HTTP_11 {
            Some(http1_accept_key(parts)?)
        } else {
            check_http2_connect(parts)?;
            None
        };

        if !header_eq(&parts.headers, &header::SEC_WEBSOCKET_VERSION, "13") {
            return Err(WebSocketUpgradeRejection::InvalidWebSocketVersionHeader);
        }

        let on_upgrade = parts
            .extensions
            .remove::<OnUpgrade>()
            .ok_or(WebSocketUpgradeRejection::ConnectionNotUpgradable)?;

        Ok(Self {
            accept_key,
            on_upgrade,
        })
    }
}

impl WebSocketUpgrade {
    pub(crate) fn on_upgrade<C, Fut>(self, callback: C) -> Response
    where
        C: FnOnce(WebSocket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let on_upgrade = self.on_upgrade;
        tokio::spawn(async move {
            let Ok(upgraded) = on_upgrade.await else {
                return;
            };
            let socket =
                WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;
            callback(socket).await;
        });

        let mut response = Response::new(Body::empty());
        if let Some(accept_key) = self.accept_key {
            *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
            let headers = response.headers_mut();
            headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
            headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
            headers.insert(header::SEC_WEBSOCKET_ACCEPT, accept_key);
        }
        response
    }
}

fn http1_accept_key(parts: &Parts) -> Result<HeaderValue, WebSocketUpgradeRejection> {
    if parts.method != Method::GET {
        return Err(WebSocketUpgradeRejection::MethodNotGet);
    }
    if !header_contains(&parts.headers, &header::CONNECTION, "upgrade") {
        return Err(WebSocketUpgradeRejection::InvalidConnectionHeader);
    }
    if !header_eq(&parts.headers, &header::UPGRADE, "websocket") {
        return Err(WebSocketUpgradeRejection::InvalidUpgradeHeader);
    }
    let key = parts
        .headers
        .get(header::SEC_WEBSOCKET_KEY)
        .ok_or(WebSocketUpgradeRejection::WebSocketKeyHeaderMissing)?;
    HeaderValue::try_from(derive_accept_key(key.as_bytes()))
        .map_err(|_| WebSocketUpgradeRejection::InvalidWebSocketKeyHeader)
}

fn check_http2_connect(parts: &Parts) -> Result<(), WebSocketUpgradeRejection> {
    if parts.method != Method::CONNECT {
        return Err(WebSocketUpgradeRejection::MethodNotConnect);
    }
    let is_websocket = parts
        .extensions
        .get::<hyper::ext::Protocol>()
        .is_some_and(|p| p.as_str() == "websocket");
    if !is_websocket {
        return Err(WebSocketUpgradeRejection::InvalidProtocolPseudoheader);
    }
    Ok(())
}

fn header_eq(headers: &HeaderMap, key: &HeaderName, value: &str) -> bool {
    headers
        .get(key)
        .is_some_and(|h| h.as_bytes().eq_ignore_ascii_case(value.as_bytes()))
}

fn header_contains(headers: &HeaderMap, key: &HeaderName, value: &str) -> bool {
    headers
        .get(key)
        .and_then(|h| std::str::from_utf8(h.as_bytes()).ok())
        .is_some_and(|h| h.to_ascii_lowercase().contains(value))
}
