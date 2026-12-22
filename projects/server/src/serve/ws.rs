use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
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
    if !is_valid_websocket_key(key.as_bytes()) {
        return Err(WebSocketUpgradeRejection::InvalidWebSocketKeyHeader);
    }
    HeaderValue::try_from(derive_accept_key(key.as_bytes()))
        .map_err(|_| WebSocketUpgradeRejection::InvalidWebSocketKeyHeader)
}

fn is_valid_websocket_key(key: &[u8]) -> bool {
    STANDARD
        .decode(key)
        .is_ok_and(|nonce| nonce.len() == WEBSOCKET_NONCE_LEN)
}

const WEBSOCKET_NONCE_LEN: usize = 16;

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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    const RFC_6455_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
    const RFC_6455_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";

    fn http1_parts(edit: impl FnOnce(&mut Parts)) -> Parts {
        let (mut parts, ()) = Request::builder()
            .method(Method::GET)
            .uri("/ws")
            .header(header::CONNECTION, "keep-alive, Upgrade")
            .header(header::UPGRADE, "websocket")
            .header(header::SEC_WEBSOCKET_VERSION, "13")
            .header(header::SEC_WEBSOCKET_KEY, RFC_6455_KEY)
            .body(())
            .unwrap()
            .into_parts();
        let mut upgradable = Request::new(());
        parts.extensions.insert(hyper::upgrade::on(&mut upgradable));
        edit(&mut parts);
        parts
    }

    async fn rejection(mut parts: Parts) -> WebSocketUpgradeRejection {
        WebSocketUpgrade::from_request_parts(&mut parts, &())
            .await
            .err()
            .unwrap()
    }

    fn status(rejection: WebSocketUpgradeRejection) -> StatusCode {
        rejection.into_response().status()
    }

    #[tokio::test]
    async fn valid_http1_handshake_switches_protocols_with_rfc_accept_key() {
        let mut parts = http1_parts(|_| {});
        let upgrade = WebSocketUpgrade::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        let resp = upgrade.on_upgrade(|_| async {});
        assert_eq!(resp.status(), StatusCode::SWITCHING_PROTOCOLS);
        assert_eq!(
            resp.headers()[header::SEC_WEBSOCKET_ACCEPT],
            RFC_6455_ACCEPT
        );
        assert_eq!(resp.headers()[header::UPGRADE], "websocket");
        assert_eq!(resp.headers()[header::CONNECTION], "upgrade");
    }

    #[tokio::test]
    async fn non_get_http1_request_is_405() {
        let r = rejection(http1_parts(|p| p.method = Method::POST)).await;
        assert_eq!(r, WebSocketUpgradeRejection::MethodNotGet);
        assert_eq!(status(r), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn missing_connection_upgrade_is_400() {
        let r = rejection(http1_parts(|p| {
            p.headers
                .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
        }))
        .await;
        assert_eq!(r, WebSocketUpgradeRejection::InvalidConnectionHeader);
        assert_eq!(status(r), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn non_websocket_upgrade_is_400() {
        let r = rejection(http1_parts(|p| {
            p.headers
                .insert(header::UPGRADE, HeaderValue::from_static("h2c"));
        }))
        .await;
        assert_eq!(r, WebSocketUpgradeRejection::InvalidUpgradeHeader);
        assert_eq!(status(r), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn wrong_websocket_version_is_400() {
        let r = rejection(http1_parts(|p| {
            p.headers
                .insert(header::SEC_WEBSOCKET_VERSION, HeaderValue::from_static("8"));
        }))
        .await;
        assert_eq!(r, WebSocketUpgradeRejection::InvalidWebSocketVersionHeader);
        assert_eq!(status(r), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn missing_key_is_400() {
        let r = rejection(http1_parts(|p| {
            p.headers.remove(header::SEC_WEBSOCKET_KEY);
        }))
        .await;
        assert_eq!(r, WebSocketUpgradeRejection::WebSocketKeyHeaderMissing);
        assert_eq!(status(r), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn malformed_keys_are_400() {
        for bad in [
            "not base64!",
            "AAAA",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "dGhlIHNhbXBsZSBub25jZQ",
        ] {
            let r = rejection(http1_parts(|p| {
                p.headers
                    .insert(header::SEC_WEBSOCKET_KEY, HeaderValue::from_static(bad));
            }))
            .await;
            assert_eq!(
                r,
                WebSocketUpgradeRejection::InvalidWebSocketKeyHeader,
                "{bad}"
            );
            assert_eq!(status(r), StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn request_without_upgrade_state_is_426() {
        let r = rejection(http1_parts(|p| {
            p.extensions.remove::<OnUpgrade>();
        }))
        .await;
        assert_eq!(r, WebSocketUpgradeRejection::ConnectionNotUpgradable);
        assert_eq!(status(r), StatusCode::UPGRADE_REQUIRED);
    }

    #[tokio::test]
    async fn http2_requires_connect_with_websocket_protocol() {
        let r = rejection(http1_parts(|p| p.version = Version::HTTP_2)).await;
        assert_eq!(r, WebSocketUpgradeRejection::MethodNotConnect);
        assert_eq!(status(r), StatusCode::METHOD_NOT_ALLOWED);

        let r = rejection(http1_parts(|p| {
            p.version = Version::HTTP_2;
            p.method = Method::CONNECT;
        }))
        .await;
        assert_eq!(r, WebSocketUpgradeRejection::InvalidProtocolPseudoheader);
        assert_eq!(status(r), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn key_must_decode_to_exactly_sixteen_bytes() {
        assert!(is_valid_websocket_key(RFC_6455_KEY.as_bytes()));
        assert!(!is_valid_websocket_key(b"AAAAAAAAAAAAAAAAAAAA"));
        assert!(!is_valid_websocket_key(b""));
    }
}
