use super::refusal::{PeerRefusal, peer_facing_message, refuse};
use anyhow::{Context, Result};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use wire::jsonrpc::{ErrorObject, Message, Notification, Request, RpcResponse};
use wire::mesh_frame::{Codec, read_message, write_message};

use super::subscribe::{HostStatusEvent, subscribe_host_status};
use super::subscribe_demand;

pub const METHOD: &str = "mesh/subscribe";

pub const EVENT_METHOD: &str = "mesh/subscribe.event";
pub const HEARTBEAT_METHOD: &str = "mesh/subscribe.heartbeat";

const EVENT_METHOD_WIRE: &str = pki::mesh_compat::LEGACY_SUBSCRIBE_EVENT;
const HEARTBEAT_METHOD_WIRE: &str = pki::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT;

#[must_use]
pub fn is_event_method(m: &str) -> bool {
    m == EVENT_METHOD || m == pki::mesh_compat::LEGACY_SUBSCRIBE_EVENT
}

#[must_use]
pub fn is_heartbeat_method(m: &str) -> bool {
    m == HEARTBEAT_METHOD || m == pki::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT
}

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

#[orca::object(no_schema, verbatim, no_clone)]
pub struct SubscribeParams {
    pub topic: String,
}

#[orca::object(no_schema, verbatim, no_clone)]
pub struct SubscribeOk {
    pub topic: String,
}

#[orca::object(no_schema, verbatim, no_clone)]
pub struct EventFrame {
    pub peer_id: String,
    pub snapshot_at_unix: i64,
    pub payload: String,
}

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

pub async fn serve_session<S>(mut stream: S, codec: Codec, own_peer_id: &str) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let msg = read_message(&mut stream, codec)
        .await
        .context("read subscribe request")?;
    let Message::Request(request) = msg else {
        anyhow::bail!("first frame must be a Request");
    };
    serve_session_with_request(stream, codec, request, own_peer_id).await
}

pub async fn serve_session_with_request<S>(
    mut stream: S,
    codec: Codec,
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
            let resp = RpcResponse::err(
                id,
                ErrorObject::invalid_params(&peer_facing_message(METHOD, &e)),
            );
            drop(write_message(&mut stream, codec, &Message::Response(resp)).await);
            return Err(e);
        }
    };

    let ok = SubscribeOk {
        topic: host_status_topic(&topic_peer_id),
    };
    let ok_value = serde_json::to_value(&ok).context("serialize SubscribeOk value")?;
    let resp = RpcResponse::ok(id, ok_value);
    write_message(&mut stream, codec, &Message::Response(resp))
        .await
        .context("write SubscribeOk")?;

    let (mut read_half, mut write_half) = tokio::io::split(stream);
    let mut rx = subscribe_host_status();
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    if ev.peer_id != topic_peer_id {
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
                    let sent =
                        write_message(&mut write_half, codec, &Message::Notification(notif)).await;
                    if sent.is_err() {
                        return Ok(());
                    }
                }
                Err(RecvError::Lagged(n)) => {
                    tracing::warn!("mesh/subscribe session lagged by {n} events; continuing");
                }
                Err(RecvError::Closed) => return Ok(()),
            },
            frame = read_message(&mut read_half, codec) => match frame {
                Ok(message) => {
                    if is_heartbeat(&message) {
                        subscribe_demand::touch();
                    }
                }
                Err(_) => return Ok(()),
            },
        }
    }
}

fn is_closed(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|cause| cause.downcast_ref::<std::io::Error>().is_some())
}

#[must_use]
pub fn is_heartbeat(message: &Message) -> bool {
    matches!(message, Message::Notification(n) if is_heartbeat_method(&n.method))
}

#[must_use]
pub fn is_heartbeat_frame(codec: Codec, bytes: &[u8]) -> bool {
    wire::mesh_frame::decode(codec, bytes).is_ok_and(|m| is_heartbeat(&m))
}

fn validate_subscribe(request: &Request, own_peer_id: &str) -> Result<String> {
    check_subscribe(request, own_peer_id)
        .map_err(|e| anyhow::Error::new(PeerRefusal::from(format!("{e:#}"))))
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
    anyhow::ensure!(
        peer_id == own_peer_id,
        "topic peer_id '{peer_id}' is not owned by this daemon ('{own_peer_id}')"
    );
    Ok(peer_id)
}

pub async fn run_client<S>(
    mut stream: S,
    codec: Codec,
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
    write_message(&mut stream, codec, &Message::Request(req))
        .await
        .context("write subscribe request")?;

    let msg = read_message(&mut stream, codec)
        .await
        .context("read subscribe ack")?;
    let Message::Response(response) = msg else {
        anyhow::bail!("expected Response ack, got another frame type");
    };
    if let Some(err) = response.error {
        anyhow::bail!("subscribe rejected: {}", err.message);
    }

    let (mut read_half, write_half) = tokio::io::split(stream);
    let heartbeat_task = tokio::spawn(send_heartbeats(write_half, codec, HEARTBEAT_INTERVAL));

    let result = run_event_loop(&mut read_half, codec, tx).await;
    heartbeat_task.abort();
    result
}

async fn send_heartbeats<W>(mut write_half: W, codec: Codec, interval: Duration)
where
    W: AsyncWrite + Unpin,
{
    let beat = Message::Notification(Notification::new(HEARTBEAT_METHOD_WIRE, None));
    loop {
        tokio::time::sleep(interval).await;
        if write_message(&mut write_half, codec, &beat).await.is_err() {
            return;
        }
    }
}

async fn run_event_loop<R>(
    read_half: &mut R,
    codec: Codec,
    tx: mpsc::Sender<HostStatusEvent>,
) -> Result<()>
where
    R: AsyncRead + Unpin,
{
    loop {
        let msg = match read_message(read_half, codec).await {
            Ok(msg) => msg,
            Err(e) if is_closed(&e) => return Ok(()),
            Err(e) => return Err(e.context("parse event frame")),
        };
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
    use serde::Serialize;
    use std::time::Duration;
    use wire::framing::{read_frame, write_frame};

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
        let resp = RpcResponse::ok(req.id, serde_json::to_value(&ok).unwrap());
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
        assert!(is_heartbeat_frame(Codec::Json, &bytes));
    }

    #[test]
    fn is_heartbeat_frame_rejects_other_notifications() {
        let bytes = serde_json::to_vec(&Notification::new("mesh/something.else", None)).unwrap();
        assert!(!is_heartbeat_frame(Codec::Json, &bytes));
    }

    #[test]
    fn is_heartbeat_frame_rejects_non_notifications() {
        let bytes = serde_json::to_vec(&Request::new(1, HEARTBEAT_METHOD, None)).unwrap();
        assert!(!is_heartbeat_frame(Codec::Json, &bytes));
    }

    #[test]
    fn is_heartbeat_frame_rejects_garbage() {
        assert!(!is_heartbeat_frame(Codec::Json, b"not json at all"));
    }

    #[test]
    fn validate_accepts_matching_topic() {
        let r = req(METHOD, Some(subscribe_params("host:self:status")));
        let p = validate_subscribe(&r, "self").unwrap();
        assert_eq!(p, "self");
    }

    async fn streams_matching_events(codec: Codec, own: &'static str) {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (tx, mut rx) = mpsc::channel::<HostStatusEvent>(8);

        let own_for_server = own.to_owned();
        let server = tokio::spawn(async move {
            drop(serve_session(server_io, codec, &own_for_server).await);
        });
        let own_for_client = own.to_owned();
        let client = tokio::spawn(async move {
            drop(run_client(client_io, codec, &own_for_client, tx).await);
        });

        tokio::time::sleep(Duration::from_millis(50)).await;

        publish_host_status(HostStatusEvent {
            peer_id: "e2e-foreign".into(),
            snapshot_at_unix: 1,
            payload: "ignored".into(),
        });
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

        drop(rx);
        drop(tokio::time::timeout(Duration::from_secs(2), client).await);
        drop(tokio::time::timeout(Duration::from_secs(2), server).await);
    }

    #[tokio::test]
    async fn end_to_end_subscribe_streams_matching_events() {
        streams_matching_events(Codec::Json, "e2e-happy").await;
    }

    #[tokio::test]
    async fn end_to_end_subscribe_streams_over_the_binary_codec() {
        streams_matching_events(Codec::Binary, "e2e-binary").await;
    }

    #[tokio::test]
    async fn server_observes_client_heartbeats() {
        let own = "e2e-heartbeat";
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let own_for_server = own.to_owned();
        let server = tokio::spawn(async move {
            drop(serve_session(server_io, Codec::Json, &own_for_server).await);
        });
        let driver = tokio::spawn(async move {
            let mut s = client_io;
            let req = Request::new(
                1,
                METHOD,
                Some(serde_json::to_value(subscribe_params("host:e2e-heartbeat:status")).unwrap()),
            );
            write_frame(&mut s, &serde_json::to_vec(&req).unwrap())
                .await
                .unwrap();
            drop(read_frame(&mut s).await.unwrap());
            let hb = Notification::new(HEARTBEAT_METHOD, None);
            write_frame(&mut s, &serde_json::to_vec(&hb).unwrap())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            s
        });

        let before = subscribe_demand::heartbeats_seen();
        let _client_io = driver.await.unwrap();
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

        let server =
            tokio::spawn(
                async move { serve_session(server_io, Codec::Json, "server-owns-this").await },
            );
        let client_err = run_client(client_io, Codec::Json, "something-else", tx)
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
        let err = serve_session(server_io, Codec::Json, "any")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("first frame must be a Request"));
    }

    #[tokio::test]
    async fn run_client_errors_on_malformed_event_payload() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            ack_subscribe(&mut server_io, "bad-payload").await;
            let notif = Notification::new(EVENT_METHOD, Some(serde_json::json!(7)));
            write_frame(&mut server_io, &serde_json::to_vec(&notif).unwrap())
                .await
                .unwrap();
        });

        let err = run_client(client_io, Codec::Json, "bad-payload", tx)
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

        let err = run_client(client_io, Codec::Json, "no-params", tx)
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
            write_frame(&mut server_io, b"not json").await.unwrap();
        });

        let err = run_client(client_io, Codec::Json, "garbage", tx)
            .await
            .expect_err("expected parse error");
        assert!(err.to_string().contains("parse event frame"), "got: {err}");
        drop(server.await);
    }

    #[tokio::test]
    async fn run_client_rejects_non_response_ack() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, _rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            drop(read_frame(&mut server_io).await.unwrap());
            let notif = Notification::new("mesh/ping", None);
            let bytes = serde_json::to_vec(&notif).unwrap();
            write_frame(&mut server_io, &bytes).await.unwrap();
        });

        let err = run_client(client_io, Codec::Json, "x", tx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("expected Response ack"));
        drop(server.await);
    }

    #[tokio::test]
    async fn run_client_skips_unrelated_frames_then_processes_event() {
        let (client_io, mut server_io) = tokio::io::duplex(64 * 1024);
        let (tx, mut rx) = mpsc::channel::<HostStatusEvent>(8);

        let server = tokio::spawn(async move {
            ack_subscribe(&mut server_io, "skip-test").await;
            let stray = Request::new(2, "mesh/ping", None);
            write_frame(&mut server_io, &serde_json::to_vec(&stray).unwrap())
                .await
                .unwrap();
            let wrong = Notification::new("mesh/other.event", None);
            write_frame(&mut server_io, &serde_json::to_vec(&wrong).unwrap())
                .await
                .unwrap();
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
            drop(server_io);
        });

        let client = tokio::spawn(async move {
            drop(run_client(client_io, Codec::Json, "skip-test", tx).await);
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

    #[test]
    fn both_spellings_of_each_frame_are_accepted() {
        assert!(is_event_method("mesh/subscribe.event"));
        assert!(is_event_method(pki::mesh_compat::LEGACY_SUBSCRIBE_EVENT));
        assert!(is_heartbeat_method("mesh/subscribe.heartbeat"));
        assert!(is_heartbeat_method(
            pki::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT
        ));
        assert!(!is_event_method("mesh/subscribe.heartbeat"));
        assert!(!is_heartbeat_method("mesh/subscribe.event"));
    }

    #[test]
    fn this_build_still_sends_the_legacy_frame_names() {
        assert_eq!(EVENT_METHOD_WIRE, pki::mesh_compat::LEGACY_SUBSCRIBE_EVENT);
        assert_eq!(
            HEARTBEAT_METHOD_WIRE,
            pki::mesh_compat::LEGACY_SUBSCRIBE_HEARTBEAT
        );
    }

    #[test]
    fn a_peer_sending_canonical_names_is_understood_today() {
        let hb = Notification::new(HEARTBEAT_METHOD, None);
        let bytes = serde_json::to_vec(&hb).unwrap();
        assert!(is_heartbeat_frame(Codec::Json, &bytes));
    }
}
