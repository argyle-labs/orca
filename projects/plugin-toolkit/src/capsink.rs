//! Out-of-process capability sink — the plugin end of the capability channel.
//!
//! In the subprocess model there is no `set_host` FFI. Instead the toolkit's
//! serve loop installs a **capability sink** — a closure over the session socket
//! — for the duration of each `Invoke`, and delegated operations
//! (`db.op` / `secret.op` / `http.request`) route their typed payload through it
//! as a capability round-trip to orca.
//!
//! Thread-local because a plugin's serve loop and its dispatch run on ONE thread,
//! serially: the sink is valid exactly while a tool is executing, so tool code
//! deep in the call graph reaches the socket without threading a channel through
//! every signature. When no sink is installed (in-process cdylib, or in-core
//! `endpoint_resource!`) callers fall through to their FFI / pooled paths.
//!
//! This module is dependency-light on purpose (serde_json + the ABI types only,
//! no rusqlite): the delegated-HTTP shim reaches [`http_request`] without pulling
//! the `db` feature.

use anyhow::{Result, anyhow};

use crate::abi::{HttpRequest, HttpResponse};

/// Brackets a `CapResult.error_kind` the serve loop prefixes onto a sink error,
/// so the kind survives the `String` sink signature.
pub(crate) const ERROR_KIND_MARKER: char = '\u{1e}';

/// An `http.request` failure core classified as a timeout or a connect failure
/// (refused, DNS, unreachable). Reach it with `err.downcast_ref()`.
#[derive(Debug)]
pub struct HttpTransportError {
    kind: String,
    message: String,
}

impl HttpTransportError {
    pub fn is_timeout(&self) -> bool {
        self.kind == plugin_proto::HTTP_TIMEOUT
    }

    pub fn is_connect(&self) -> bool {
        self.kind == plugin_proto::HTTP_CONNECT
    }

    pub fn is_pin_mismatch(&self) -> bool {
        self.kind == plugin_proto::HTTP_PIN_MISMATCH
    }
}

impl std::fmt::Display for HttpTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HttpTransportError {}

/// A capability round-trip: `(cap_name, op_json) -> reply_json | error`.
pub type CapSink = Box<dyn FnMut(&str, &str) -> std::result::Result<String, String>>;

/// A STREAMING capability sink: `(cap_name, op_json, on_chunk) -> () | error`.
/// The sink drives the capability and calls `on_chunk(seq, chunk_json)` for each
/// `CapStreamChunk` as it arrives, returning once the stream ends. `on_chunk`'s
/// own `Err` aborts consumption. Installed by the serve loop alongside [`CapSink`].
pub type CapStreamSink = Box<
    dyn FnMut(
        &str,
        &str,
        &mut dyn FnMut(u64, String) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String>,
>;

/// Run a privileged capability through core when a sink is installed; `None`
/// means no tool is executing, so the caller must take its direct path.
pub(crate) fn privileged_route(
    cap: &str,
    op_json: &str,
) -> Option<Result<crate::abi::HelperOutput>> {
    cap_route(cap, op_json).map(|reply| Ok(serde_json::from_str(&reply?)?))
}

thread_local! {
    static CAP_SINK: std::cell::RefCell<Option<CapSink>> =
        const { std::cell::RefCell::new(None) };
    static CAP_STREAM_SINK: std::cell::RefCell<Option<CapStreamSink>> =
        const { std::cell::RefCell::new(None) };
}

/// Install `sink` for the current thread, run `body`, then restore the previous
/// sink (even on panic). The serve loop wraps each `Invoke` dispatch in this.
/// Non-reentrant: a nested call replaces the sink for the inner scope.
pub fn with_cap_sink<R>(sink: CapSink, body: impl FnOnce() -> R) -> R {
    struct Restore(Option<CapSink>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAP_SINK.with(|c| *c.borrow_mut() = self.0.take());
        }
    }
    let prev = CAP_SINK.with(|c| c.borrow_mut().replace(sink));
    let _restore = Restore(prev);
    body()
}

/// Route one op through the installed capability sink. `Some(_)` in subprocess
/// mode; `None` when no sink is installed (fall through to FFI / in-core).
pub(crate) fn cap_route(cap: &str, op_json: &str) -> Option<Result<String>> {
    CAP_SINK.with(|c| {
        c.borrow_mut()
            .as_mut()
            .map(|sink| sink(cap, op_json).map_err(|e| anyhow!("capability {cap}: {e}")))
    })
}

/// Install a streaming sink for the current thread for the duration of `body`,
/// then restore the previous one (even on panic). The serve loop wraps each
/// `Invoke` dispatch in this alongside [`with_cap_sink`].
pub fn with_cap_stream_sink<R>(sink: CapStreamSink, body: impl FnOnce() -> R) -> R {
    struct Restore(Option<CapStreamSink>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAP_STREAM_SINK.with(|c| *c.borrow_mut() = self.0.take());
        }
    }
    let prev = CAP_STREAM_SINK.with(|c| c.borrow_mut().replace(sink));
    let _restore = Restore(prev);
    body()
}

/// Route one streaming op through the installed stream sink, delivering each
/// chunk to `on_chunk`. `Some(_)` in subprocess mode; `None` when no stream sink
/// is installed.
pub(crate) fn cap_route_stream(
    cap: &str,
    op_json: &str,
    on_chunk: &mut dyn FnMut(u64, String) -> std::result::Result<(), String>,
) -> Option<Result<()>> {
    CAP_STREAM_SINK.with(|c| {
        c.borrow_mut()
            .as_mut()
            .map(|sink| sink(cap, op_json, on_chunk).map_err(|e| anyhow!("capability {cap}: {e}")))
    })
}

/// Perform an HTTP request through orca's runtime instead of a plugin-local
/// client. In subprocess mode this routes over the capability sink as an
/// `http.request` round-trip, so the plugin links **no** reqwest/rustls/hyper —
/// the single largest source of plugin bloat. The daemon executes it on its one
/// HTTP/TLS stack and relays the response for any status.
///
/// Errors if no capability sink is installed (i.e. not running as an orca
/// subprocess): an in-process cdylib still uses its own linked HTTP client, and
/// the delegated path is only meaningful when orca is on the other end of the
/// socket. This is the seam the delegated-HTTP shim (and Phase B'd progenitor
/// clients) execute through.
pub fn http_request(req: &HttpRequest) -> Result<HttpResponse> {
    let wire = serde_json::to_string(req)?;
    let route = CAP_SINK.with(|c| {
        c.borrow_mut()
            .as_mut()
            .map(|sink| sink("http.request", &wire).map_err(http_error))
    });
    match route {
        Some(reply_json) => Ok(serde_json::from_str(&reply_json?)?),
        None => Err(anyhow!(
            "http.request capability unavailable: this plugin is not running as an orca subprocess"
        )),
    }
}

fn http_error(e: String) -> anyhow::Error {
    let kinded = e
        .strip_prefix(ERROR_KIND_MARKER)
        .and_then(|rest| rest.split_once(ERROR_KIND_MARKER));
    match kinded {
        Some((kind, message)) => HttpTransportError {
            kind: kind.to_string(),
            message: format!("capability http.request: {message}"),
        }
        .into(),
        None => anyhow!("capability http.request: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_sink_falls_through() {
        assert!(cap_route("db.op", "{}").is_none());
    }

    #[test]
    fn sink_routes_within_scope_and_restores_after() {
        let out = with_cap_sink(
            Box::new(|cap: &str, json: &str| Ok(format!("reply:{cap}:{json}"))),
            || cap_route("secret.op", "{\"x\":1}"),
        );
        assert_eq!(out.unwrap().unwrap(), "reply:secret.op:{\"x\":1}");
        assert!(cap_route("secret.op", "{}").is_none());
    }

    #[test]
    fn sink_error_maps_to_anyhow() {
        let r = with_cap_sink(Box::new(|_: &str, _: &str| Err("boom".to_string())), || {
            cap_route("db.op", "{}")
        });
        let err = r.unwrap().unwrap_err().to_string();
        assert!(err.contains("db.op") && err.contains("boom"), "got: {err}");
    }

    fn post(body: &[u8]) -> HttpRequest {
        HttpRequest {
            method: "POST".into(),
            url: "https://example.test/x".into(),
            headers: vec![("accept".into(), "application/json".into())],
            body: body.to_vec(),
            timeout_ms: None,
            insecure: false,
            max_body_bytes: None,
            follow_redirects: None,
            connect_timeout_ms: None,
            retry: None,
            pin_sha256: None,
        }
    }

    #[test]
    fn http_request_sends_a_base64_body_and_reads_a_base64_reply() {
        let out = with_cap_sink(
            Box::new(|cap: &str, json: &str| {
                assert_eq!(cap, "http.request");
                assert!(json.contains(r#""body":"aGk=""#), "{json}");
                Ok(r#"{"status":200,"headers":[],"body":"aGk="}"#.to_string())
            }),
            || http_request(&post(b"hi")),
        );
        assert_eq!(out.unwrap().body, b"hi");
    }

    #[test]
    fn http_request_refuses_an_array_body_reply() {
        let out = with_cap_sink(
            Box::new(|_: &str, _: &str| Ok(r#"{"status":200,"headers":[],"body":[104]}"#.into())),
            || http_request(&post(b"")),
        );
        assert!(out.is_err());
    }

    #[test]
    fn pin_and_no_follow_go_to_core_unconditionally() {
        let req = HttpRequest {
            pin_sha256: Some("ab".repeat(32)),
            follow_redirects: Some(false),
            ..post(b"")
        };
        let out = with_cap_sink(
            Box::new(|_: &str, json: &str| {
                assert!(
                    json.contains("pin_sha256") && json.contains(r#""follow_redirects":false"#)
                );
                Ok(r#"{"status":302,"headers":[],"body":""}"#.into())
            }),
            || http_request(&req),
        );
        assert_eq!(out.unwrap().status, 302);
    }

    fn kinded_failure(kind: &str) -> anyhow::Error {
        let req = post(b"");
        let reply =
            format!("{ERROR_KIND_MARKER}{kind}{ERROR_KIND_MARKER}request timed out after 5ms");
        with_cap_sink(Box::new(move |_: &str, _: &str| Err(reply.clone())), || {
            http_request(&req)
        })
        .unwrap_err()
    }

    #[test]
    fn http_timeout_kind_surfaces_as_typed_error() {
        let err = kinded_failure(plugin_proto::HTTP_TIMEOUT);
        let t = err.downcast_ref::<HttpTransportError>().unwrap();
        assert!(t.is_timeout() && !t.is_connect());
        assert_eq!(
            err.to_string(),
            "capability http.request: request timed out after 5ms"
        );
        assert!(
            kinded_failure(plugin_proto::HTTP_CONNECT)
                .downcast_ref::<HttpTransportError>()
                .unwrap()
                .is_connect()
        );
    }

    #[test]
    fn pin_mismatch_kind_surfaces_as_typed_error() {
        let err = kinded_failure(plugin_proto::HTTP_PIN_MISMATCH);
        let t = err.downcast_ref::<HttpTransportError>().unwrap();
        assert!(t.is_pin_mismatch() && !t.is_connect() && !t.is_timeout());
    }

    #[test]
    fn unkinded_http_failure_stays_untyped() {
        let req = post(b"");
        let err = with_cap_sink(Box::new(|_: &str, _: &str| Err("boom".to_string())), || {
            http_request(&req)
        })
        .unwrap_err();
        assert!(err.downcast_ref::<HttpTransportError>().is_none());
        assert_eq!(err.to_string(), "capability http.request: boom");
    }

    #[test]
    fn http_request_without_sink_errors() {
        let err = http_request(&post(b"")).unwrap_err().to_string();
        assert!(
            err.contains("not running as an orca subprocess"),
            "got: {err}"
        );
    }

    #[test]
    fn privileged_route_needs_a_sink() {
        assert!(privileged_route(crate::abi::LXC_EXEC, "{}").is_none());
        let out = with_cap_sink(
            Box::new(|cap: &str, _: &str| {
                assert_eq!(cap, crate::abi::LXC_EXEC);
                Ok(r#"{"success":true,"code":0,"stdout":"{}","stderr":""}"#.into())
            }),
            || privileged_route(crate::abi::LXC_EXEC, "{}"),
        );
        assert_eq!(out.unwrap().unwrap().code, Some(0));
    }
}
