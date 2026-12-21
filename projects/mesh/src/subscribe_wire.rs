//! Wire protocol for `mesh/subscribe` (slice B).
//!
//! Pure framing/serialization layer. Works over any
//! `AsyncRead + AsyncWrite + Unpin` stream so it's exercisable via
//! `tokio::io::duplex` in unit tests — no TLS pair required. The TLS shim
//! that wraps this for real mesh connections is slice C.
//!
//! Wire shape:
//! ```text
//! client → server:  Request      { method = METHOD,        params = SubscribeParams }
//! server → client:  Response     { result = SubscribeOk }   // accepted
//!                OR Response     { error  = ErrorObject }   // rejected; conn ends
//! server → client:  Notification { method = EVENT_METHOD,  params = EventFrame }  // streamed
//! ```
//!
//! Heartbeat + adaptive cadence are slice D.

use super::refusal::{PeerRefusal, peer_facing_message, refuse};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use utils::framing::{read_frame, write_frame};
use utils::jsonrpc::{ErrorObject, Message, Notification, Request, Response};

use super::subscribe::{HostStatusEvent, subscribe_host_status};
use super::subscribe_demand;

pub const METHOD: &str = "mesh/subscribe";

// Subscribe frame names.
//
// The current names are emitted only once nothing pre-rename remains; until
// then this sends what every peer already understands and accepts both. The
// old spellings live in `utils::mesh_compat`, which owns every remaining
// pre-rename name and carries the deletion trigger.

/// Canonical frame names. Accepted now; emitted once the shim is deleted.
pub const EVENT_METHOD: &str = "mesh/subscribe.event";
pub const HEARTBEAT_METHOD: &str = "mesh/subscribe.heartbeat";

/// What this build puts ON the wire: the name a pre-rename peer understands.
/// A receiver is always upgraded before a sender that depends on it.
const EVENT_METHOD_WIRE: &str = utils::mesh_compat::LEGACY_SUBSCRIBE_EVENT;
/// See [`EVENT_METHOD_WIRE`].
const HEARTBEAT_METHOD_WIRE: &str = utils::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT;

/// Is `m` an event frame under either spelling?
#[must_use]
pub fn is_event_method(m: &str) -> bool {
    m == EVENT_METHOD || m == utils::mesh_compat::LEGACY_SUBSCRIBE_EVENT
}

/// Is `m` a heartbeat frame under either spelling?
#[must_use]
pub fn is_heartbeat_method(m: &str) -> bool {
    m == HEARTBEAT_METHOD || m == utils::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT
}

/// Client-side cadence for heartbeat frames. Sized to land well inside
/// the server's [`subscribe_demand::DEMAND_WINDOW`] so a single dropped
/// heartbeat doesn't flip the publisher into slow mode.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize, Deserialize)]
pub struct SubscribeParams {
    /// Canonical topic string — e.g. `"host:peer.abc123:status"`.
    pub topic: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SubscribeOk {
    pub topic: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct EventFrame {
    pub peer_id: String,
    pub snapshot_at_unix: i64,
    pub payload: String,
}

/// Format the canonical topic string for a host's status stream.
#[must_use]
pub fn host_status_topic(peer_id: &str) -> String {
    format!("host:{peer_id}:status")
}

pub fn parse_host_status_topic(topic: &str) -> Result<&str> {
    let rest = topic
        .strip_prefix("host:")
        .with_context(|| format!("topic missing 'host:' prefix: {topic}"))?;
    let peer_id = rest
        .strip_suffix(":status")
        .with_context(|| format!("topic missing ':status' suffix: {topic}"))?;
    anyhow::ensure!(!peer_id.is_empty(), "topic has empty peer_id: {topic}");
    Ok(peer_id)
}

pub async fn serve_session<S>(mut stream: S, own_peer_id: &str) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let raw = read_frame(&mut stream)
        .await
        .context("read subscribe request")?;
    let msg: Message = serde_json::from_slice(&raw).context("parse subscribe request")?;
    let Message::Request(request) = msg else {
        anyhow::bail!("first frame must be a Request");
    };
    serve_session_with_request(stream, request, own_peer_id).await
}

/// Variant of [`serve_session`] for callers that already parsed the first
/// frame as a `Request` (e.g. the mesh listener dispatcher, which peeks the
/// method to decide whether to take the streaming path).
pub async fn serve_session_with_request<S>(
    mut stream: S,
    request: Request,
    own_peer_id: &str,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let id = request.id.clone();

    let topic_peer_id = match validate_subscribe(&request, own_peer_id) {
        Ok(p) => p,
        Err(e) => {
            let resp = Response::err(
                id,
                ErrorObject::invalid_params(&peer_facing_message(METHOD, &e)),
            );
            let bytes = serde_json::to_vec(&resp).context("serialize error response")?;
            drop(write_frame(&mut stream, &bytes).await);
            return Err(e);
        }
    };

    let ok = SubscribeOk {
        topic: host_status_topic(&topic_peer_id),
    };
    let ok_value = serde_json::to_value(&ok).context("serialize SubscribeOk value")?;
    let resp = Response::ok(id, ok_value);
    let bytes = serde_json::to_vec(&resp).context("serialize SubscribeOk frame")?;
    write_frame(&mut stream, &bytes)
        .await
        .context("write SubscribeOk")?;

    let (mut read_half, mut write_half) = tokio::io::split(stream);
    let mut rx = subscribe_host_status();
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    if ev.peer_id != topic_peer_id {
                        // Bus is global; filter out other producers.
                        continue;
                    }
                    let frame = EventFrame {
                        peer_id: ev.peer_id,
                        snapshot_at_unix: ev.snapshot_at_unix,
                        payload: ev.payload,
                    };
                    let params_value =
                        serde_json::to_value(&frame).context("serialize EventFrame")?;
                    let notif = Notification::new(EVENT_METHOD_WIRE, Some(params_value));
                    let nbytes = serde_json::to_vec(&notif).context("serialize event notif")?;
                    if write_frame(&mut write_half, &nbytes).await.is_err() {
                        return Ok(());
                    }
                }
                Err(RecvError::Lagged(n)) => {
                    tracing::warn!("mesh/subscribe session lagged by {n} events; continuing");
                }
                Err(RecvError::Closed) => return Ok(()),
            },
            frame = read_frame(&mut read_half) => match frame {
                Ok(bytes) => {
                    if is_heartbeat_frame(&bytes) {
                        subscribe_demand::touch();
                    }
                    // Silently ignore non-heartbeat client frames.
                }
                Err(_) => return Ok(()), // client closed
            },
        }
    }
}

/// True iff the bytes parse as a `Notification` whose method is
/// [`HEARTBEAT_METHOD`]. Bad/unrelated frames silently return false so
/// the server treats unknown traffic as "ignore, but don't disconnect".
#[must_use]
pub fn is_heartbeat_frame(bytes: &[u8]) -> bool {
    matches!(
        serde_json::from_slice::<Message>(bytes),
        Ok(Message::Notification(n)) if is_heartbeat_method(&n.method)
    )
}

fn validate_subscribe(request: &Request, own_peer_id: &str) -> Result<String> {
    check_subscribe(request, own_peer_id)
        .map_err(|e| anyhow::Error::new(PeerRefusal(format!("{e:#}"))))
}

fn check_subscribe(request: &Request, own_peer_id: &str) -> Result<String> {
    anyhow::ensure!(
        request.method == METHOD,
        "unexpected method '{}' (expected '{METHOD}')",
        request.method
    );
    let params: SubscribeParams = match &request.params {
        Some(v) => serde_json::from_value(v.clone()).context("parse SubscribeParams")?,
        None => refuse!("mesh/subscribe requires params"),
    };
    let peer_id = parse_host_status_topic(&params.topic)?.to_owned();
    // Peer ids are canonical uuidv7s, so the topic id must match ours exactly.
    anyhow::ensure!(
        peer_id == own_peer_id,
        "topic peer_id '{peer_id}' is not owned by this daemon ('{own_peer_id}')"
    );
    Ok(peer_id)
}

pub async fn run_client<S>(
    mut stream: S,
    topic_peer_id: &str,
    tx: mpsc::Sender<HostStatusEvent>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let params = SubscribeParams {
        topic: host_status_topic(topic_peer_id),
    };
    let params_value = serde_json::to_value(&params).context("serialize SubscribeParams")?;
    let req = Request::new(1, METHOD, Some(params_value));
    let bytes = serde_json::to_vec(&req).context("serialize subscribe request")?;
    write_frame(&mut stream, &bytes)
        .await
        .context("write subscribe request")?;

    let raw = read_frame(&mut stream)
        .await
        .context("read subscribe ack")?;
    let msg: Message = serde_json::from_slice(&raw).context("parse subscribe ack")?;
    let Message::Response(response) = msg else {
        anyhow::bail!("expected Response ack, got another frame type");
    };
    if let Some(err) = response.error {
        anyhow::bail!("subscribe rejected: {}", err.message);
    }

    let (mut read_half, write_half) = tokio::io::split(stream);
    let heartbeat_task = tokio::spawn(send_heartbeats(write_half, HEARTBEAT_INTERVAL));

    let result = run_event_loop(&mut read_half, tx).await;
    heartbeat_task.abort();
    result
}

/// Background task: send a heartbeat notification every `interval` until
/// the write half errors (server closed) or the task is aborted.
async fn send_heartbeats<W>(mut write_half: W, interval: Duration)
where
    W: AsyncWrite + Unpin,
{
    let notif = Notification::new(HEARTBEAT_METHOD_WIRE, None);
    let Ok(bytes) = serde_json::to_vec(&notif) else {
        return;
    };
    loop {
        tokio::time::sleep(interval).await;
        if write_frame(&mut write_half, &bytes).await.is_err() {
            return;
        }
    }
}

async fn run_event_loop<R>(read_half: &mut R, tx: mpsc::Sender<HostStatusEvent>) -> Result<()>
where
    R: AsyncRead + Unpin,
{
    loop {
        let Ok(raw) = read_frame(read_half).await else {
            return Ok(());
        };
        let msg: Message = serde_json::from_slice(&raw).context("parse event frame")?;
        let Message::Notification(notif) = msg else {
            continue;
        };
        if !is_event_method(&notif.method) {
            continue;
        }
        let params = notif.params.unwrap_or(serde_json::Value::Null);
        let frame: EventFrame = serde_json::from_value(params).context("parse EventFrame")?;
        let ev = HostStatusEvent {
            peer_id: frame.peer_id,
            snapshot_at_unix: frame.snapshot_at_unix,
            payload: frame.payload,
        };
        if tx.send(ev).await.is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscribe::publish_host_status;
    use std::time::Duration;

    fn req<P: Serialize>(method: &str, params: Option<P>) -> Request {
        Request::new(1, method, params.map(|p| serde_json::to_value(p).unwrap()))
    }

    fn subscribe_params(topic: &str) -> SubscribeParams {
        SubscribeParams {
            topic: topic.into(),
        }
    }

    async fn ack_subscribe(server_io: &mut tokio::io::DuplexStream, topic_peer: &str) {
        let raw = read_frame(server_io).await.unwrap();
        let msg: Message = serde_json::from_slice(&raw).unwrap();
        let Message::Request(req) = msg else {
            panic!("expected request");
        };
        let ok = SubscribeOk {
            topic: host_status_topic(topic_peer),
        };
        let resp = Response::ok(req.id, serde_json::to_value(&ok).unwrap());
        write_frame(server_io, &serde_json::to_vec(&resp).unwrap())
            .await
            .unwrap();
    }

    #[test]
    fn host_status_topic_round_trips() {
        let t = host_status_topic("abc");
        assert_eq!(t, "host:abc:status");
        assert_eq!(parse_host_status_topic(&t).unwrap(), "abc");
    }

    #[test]
    fn parse_topic_rejects_missing_prefix() {
        let e = parse_host_status_topic("abc:status").unwrap_err();
        assert!(e.to_string().contains("'host:' prefix"));
    }

    #[test]
    fn parse_topic_rejects_missing_suffix() {
        let e = parse_host_status_topic("host:abc:metrics").unwrap_err();
        assert!(e.to_string().contains("':status' suffix"));
    }

    #[test]
    fn parse_topic_rejects_empty_peer_id() {
        let e = parse_host_status_topic("host::status").unwrap_err();
        assert!(e.to_string().contains("empty peer_id"));
    }

    #[test]
    fn validate_rejects_wrong_method() {
        let r = req("mesh/ping", Some(subscribe_params("host:peer.x:status")));
        let e = validate_subscribe(&r, "x").unwrap_err();
        assert!(e.to_string().contains("unexpected method"));
    }

    #[test]
    fn validate_rejects_missing_params() {
        let r = req(METHOD, None::<SubscribeParams>);
        let e = validate_subscribe(&r, "x").unwrap_err();
        assert!(e.to_string().contains("requires params"));
    }

    #[test]
    fn validate_rejects_unparseable_params() {
        let r = req(METHOD, Some("not an object"));
        let e = validate_subscribe(&r, "x").unwrap_err();
        assert!(e.to_string().contains("SubscribeParams"));
    }

    #[test]
    fn validate_rejects_bad_topic() {
        let r = req(METHOD, Some(subscribe_params("not-a-topic")));
        let e = validate_subscribe(&r, "x").unwrap_err();
        assert!(e.to_string().contains("'host:' prefix"));
    }

    #[test]
    fn validate_rejects_foreign_peer_id() {
        let r = req(METHOD, Some(subscribe_params("host:other:status")));
        let e = validate_subscribe(&r, "self").unwrap_err();
        assert!(e.to_string().contains("not owned by this daemon"));
    }

    #[test]
    fn is_heartbeat_frame_recognizes_heartbeat_notification() {
        let bytes = serde_json::to_vec(&Notification::new(HEARTBEAT_METHOD, None)).unwrap();
        assert!(is_heartbeat_frame(&bytes));
    }

    #[test]
    fn is_heartbeat_frame_rejects_other_notifications() {
        let bytes = serde_json::to_vec(&Notification::new("mesh/something.else", None)).unwrap();
        assert!(!is_heartbeat_frame(&bytes));
    }

    #[test]
    fn is_heartbeat_frame_rejects_non_notifications() {
        let bytes = serde_json::to_vec(&Request::new(1, HEARTBEAT_METHOD, None)).unwrap();
        assert!(!is_heartbeat_frame(&bytes));
    }

    #[test]
    fn is_heartbeat_frame_rejects_garbage() {
        assert!(!is_heartbeat_frame(b"not json at all"));
    }

    #[test]
    fn validate_accepts_matching_topic() {
        let r = req(METHOD, Some(subscribe_params("host:self:status")));
        let p = validate_subscribe(&r, "self").unwrap();
        assert_eq!(p, "self");
    }

    #[tokio::test]
    async fn end_to_end_subscribe_streams_matching_events() {
        let own = "e2e-happy";
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (tx, mut rx) = mpsc::channel::<HostStatusEvent>(8);

        let own_for_server = own.to_owned();
        let server = tokio::spawn(async move {
            drop(serve_session(server_io, &own_for_server).await);
        });
        let own_for_client = own.to_owned();
        let client = tokio::spawn(async move {
            drop(run_client(client_io, &own_for_client, tx).await);
        });

        // Let the handshake (subscribe → ack) complete before publishing.
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Publish a foreign-peer event first to exercise the filter branch.
        publish_host_status(HostStatusEvent {
            peer_id: "e2e-foreign".into(),
            snapshot_at_unix: 1,
            payload: "ignored".into(),
        });
        // Then a matching event the client should receive.
        publish_host_status(HostStatusEvent {
            peer_id: own.into(),
            snapshot_at_unix: 99,
            payload: "good".into(),
        });

        let got = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("timed out")
            .expect("recv ok");
        assert_eq!(got.peer_id, own);
        assert_eq!(got.snapshot_at_unix, 99);
        assert_eq!(got.payload, "good");

        // Dropping the receiver makes run_client exit; dropping that side of
        // the duplex makes serve_session's next write fail and exit.
        drop(rx);
        drop(tokio::time::timeout(Duration::from_secs(2), client).await);
        drop(tokio::time::timeout(Duration::from_secs(2), server).await);
    }

    /// End-to-end: client's auto-heartbeat reaches the server. Drive the
    /// loop with a short heartbeat interval so we don't have to wait 5s.
    #[tokio::test]
    async fn server_observes_client_heartbeats() {
        let own = "e2e-heartbeat";
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let own_for_server = own.to_owned();
        let server = tokio::spawn(async move {
            drop(serve_session(server_io, &own_for_server).await);
        });
        // Manually drive the subscribe handshake on the client side, then
        // inject a heartbeat frame so the test doesn't have to wait for
        // the production 5s interval.
        let driver = tokio::spawn(async move {
            let mut s = client_io;
            // Subscribe.
            let req = Request::new(
                1,
                METHOD,
                Some(serde_json::to_value(subscribe_params("host:e2e-heartbeat:status")).unwrap()),
            );
            write_frame(&mut s, &serde_json::to_vec(&req).unwrap())
                .await
                .unwrap();
            // Read ack.
            drop(read_frame(&mut s).await.unwrap());
            // Send a single heartbeat.
            let hb = Notification::new(HEARTBEAT_METHOD, None);
            write_frame(&mut s, &serde_json::to_vec(&hb).unwrap())
                .await
                .unwrap();
            // Keep the connection open briefly so the server has time to
            // observe and touch the demand counter.
            tokio::time::sleep(Duration::from_millis(50)).await;
            s
        });

        let before = subscribe_demand::heartbeats_seen();
        let _client_io = driver.await.unwrap();
        // Give the server task a tick to process the heartbeat.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let after = subscribe_demand::heartbeats_seen();
        assert!(
            after > before,
            "expected heartbeats_seen to advance; before={before} after={after}"
        );

        drop(tx);
        drop(tokio::time::timeout(Duration::from_secs(2), server).await);
    }

    #[tokio::test]
    async fn end_to_end_subscribe_rejected_when_topic_invalid() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            // own_peer_id mismatches the client's request → rejection.
            serve_session(server_io, "server-owns-this").await
        });
        let client_err = run_client(client_io, "something-else", tx)
            .await
            .expect_err("client should see rejection");
        assert!(
            client_err.to_string().contains("subscribe rejected"),
            "got: {client_err}"
        );

        let server_res = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("server task hung");
        assert!(server_res.unwrap().is_err(), "server should report error");
    }

    #[tokio::test]
    async fn serve_session_rejects_non_request_first_frame() {
        let (mut client_io, server_io) = tokio::io::duplex(64 * 1024);
        let notif = Notification::new("mesh/ping", None);
        let bytes = serde_json::to_vec(&notif).unwrap();
        write_frame(&mut client_io, &bytes).await.unwrap();
        let err = serve_session(server_io, "any").await.unwrap_err();
        assert!(err.to_string().contains("first frame must be a Request"));
    }

    #[tokio::test]
    async fn run_client_errors_on_malformed_event_payload() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            ack_subscribe(&mut server_io, "bad-payload").await;
            // Correct method, wrong shape (number where EventFrame expected).
            let notif = Notification::new(EVENT_METHOD, Some(serde_json::json!(7)));
            write_frame(&mut server_io, &serde_json::to_vec(&notif).unwrap())
                .await
                .unwrap();
        });

        let err = run_client(client_io, "bad-payload", tx)
            .await
            .expect_err("expected EventFrame parse error");
        assert!(err.to_string().contains("EventFrame"), "got: {err}");
        drop(server.await);
    }

    #[tokio::test]
    async fn run_client_handles_event_notification_with_no_params() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            ack_subscribe(&mut server_io, "no-params").await;
            let notif = Notification::new(EVENT_METHOD, None);
            write_frame(&mut server_io, &serde_json::to_vec(&notif).unwrap())
                .await
                .unwrap();
        });

        let err = run_client(client_io, "no-params", tx)
            .await
            .expect_err("expected EventFrame parse error from Null");
        assert!(err.to_string().contains("EventFrame"), "got: {err}");
        drop(server.await);
    }

    #[tokio::test]
    async fn run_client_errors_on_invalid_event_frame_bytes() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            ack_subscribe(&mut server_io, "garbage").await;
            // Not valid JSON.
            write_frame(&mut server_io, b"not json").await.unwrap();
        });

        let err = run_client(client_io, "garbage", tx)
            .await
            .expect_err("expected parse error");
        assert!(err.to_string().contains("parse event frame"), "got: {err}");
        drop(server.await);
    }

    #[tokio::test]
    async fn run_client_rejects_non_response_ack() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        // Client side will send subscribe request first; we read & discard,
        // then send a Notification back (wrong type for ack).
        let server = tokio::spawn(async move {
            drop(read_frame(&mut server_io).await.unwrap());
            let notif = Notification::new("mesh/ping", None);
            let bytes = serde_json::to_vec(&notif).unwrap();
            write_frame(&mut server_io, &bytes).await.unwrap();
        });

        let err = run_client(client_io, "x", tx).await.unwrap_err();
        assert!(err.to_string().contains("expected Response ack"));
        drop(server.await);
    }

    #[tokio::test]
    async fn run_client_skips_unrelated_frames_then_processes_event() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, mut rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            ack_subscribe(&mut server_io, "skip-test").await;
            // Send a non-Notification frame (a Request) → client should skip.
            let stray = Request::new(2, "mesh/ping", None);
            write_frame(&mut server_io, &serde_json::to_vec(&stray).unwrap())
                .await
                .unwrap();
            // Send a Notification with the wrong method → client should skip.
            let wrong = Notification::new("mesh/other.event", None);
            write_frame(&mut server_io, &serde_json::to_vec(&wrong).unwrap())
                .await
                .unwrap();
            // Send a real event → client should forward.
            let frame = EventFrame {
                peer_id: "skip-test".into(),
                snapshot_at_unix: 7,
                payload: "yes".into(),
            };
            let notif =
                Notification::new(EVENT_METHOD, Some(serde_json::to_value(&frame).unwrap()));
            write_frame(&mut server_io, &serde_json::to_vec(&notif).unwrap())
                .await
                .unwrap();
            // Close the stream so client exits via read_frame Err path.
            drop(server_io);
        });

        let client = tokio::spawn(async move {
            drop(run_client(client_io, "skip-test", tx).await);
        });

        let got = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("timed out")
            .expect("recv ok");
        assert_eq!(got.snapshot_at_unix, 7);
        assert_eq!(got.payload, "yes");

        drop(tokio::time::timeout(Duration::from_secs(2), server).await);
        drop(tokio::time::timeout(Duration::from_secs(2), client).await);
    }

    // ── frame-name compat direction (see the constants' rationale) ─────────

    #[test]
    fn both_spellings_of_each_frame_are_accepted() {
        assert!(is_event_method("mesh/subscribe.event"));
        assert!(is_event_method(utils::mesh_compat::LEGACY_SUBSCRIBE_EVENT));
        assert!(is_heartbeat_method("mesh/subscribe.heartbeat"));
        assert!(is_heartbeat_method(
            utils::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT
        ));
        // An unrelated method is still not a subscribe frame.
        assert!(!is_event_method("mesh/subscribe.heartbeat"));
        assert!(!is_heartbeat_method("mesh/subscribe.event"));
    }

    #[test]
    fn this_build_still_sends_the_legacy_frame_names() {
        // The guard against repeating the SNI mistake: a receiver must be
        // upgraded before a sender that depends on it. Flipping these to the
        // canonical names is a DELIBERATE later step, taken only once every
        // host runs a build that accepts both — so if this assertion is
        // changed, that precondition must actually hold across the fleet.
        assert_eq!(
            EVENT_METHOD_WIRE,
            utils::mesh_compat::LEGACY_SUBSCRIBE_EVENT
        );
        assert_eq!(
            HEARTBEAT_METHOD_WIRE,
            utils::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT
        );
    }

    #[test]
    fn a_peer_sending_canonical_names_is_understood_today() {
        // The forward half: a future build that has flipped its sender is
        // readable by THIS build. Without this, the flip breaks the fleet the
        // same way the SNI flip did.
        let hb = Notification::new(HEARTBEAT_METHOD, None);
        let bytes = serde_json::to_vec(&hb).unwrap();
        assert!(is_heartbeat_frame(&bytes));
    }
}
