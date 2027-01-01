use std::marker::PhantomData;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio_tungstenite::tungstenite::Message;
use utils::json::{UpstreamJson, UpstreamObject};

use super::{Step, StreamClient, StreamProtocol};

const EVENT_TAG: &str = "event";
const ARGS_TAG: &str = "args";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketIoReply(Vec<UpstreamJson>);

impl SocketIoReply {
    pub fn parse<R: DeserializeOwned>(self) -> Result<R> {
        serde_json::from_value(args_content(self.0)).context("decode the socket.io ack")
    }
}

pub struct SocketIo<In, Out> {
    silence: Option<Duration>,
    types: PhantomData<fn(Out) -> In>,
}

impl<In, Out> std::fmt::Debug for SocketIo<In, Out> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SocketIo")
            .field("silence", &self.silence)
            .finish()
    }
}

impl<In, Out> Default for SocketIo<In, Out> {
    fn default() -> Self {
        Self {
            silence: None,
            types: PhantomData,
        }
    }
}

#[orca::object(deserialize_only, no_schema, no_clone, no_debug)]
struct EngineOpen {
    ping_interval: u64,
    ping_timeout: u64,
}

fn args_content(mut args: Vec<UpstreamJson>) -> UpstreamJson {
    match args.len() {
        0 => UpstreamJson::Null,
        1 => args.pop().unwrap_or(UpstreamJson::Null),
        _ => UpstreamJson::Array(args),
    }
}

fn split_ack_id(body: &str) -> (Option<u64>, &str) {
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let (id, rest) = body.split_at(digits);
    (id.parse().ok(), rest)
}

impl<In, Out> SocketIo<In, Out>
where
    In: DeserializeOwned,
{
    fn packet(body: &str) -> Result<Vec<Step<In, SocketIoReply>>> {
        let (kind, rest) = body.split_at(body.len().min(1));
        Ok(match kind {
            "0" => vec![Step::Ready],
            "1" => vec![Step::Restart(
                "the server disconnected the socket".to_owned(),
            )],
            "2" => {
                let (ack, json) = split_ack_id(rest);
                let mut steps = Self::event(json);
                if let Some(id) = ack {
                    steps.push(Step::Send(Message::text(format!("43{id}[]"))));
                }
                steps
            }
            "3" => {
                let (Some(request), json) = split_ack_id(rest) else {
                    bail!("socket.io ack without an id");
                };
                let args: Vec<UpstreamJson> =
                    serde_json::from_str(json).context("decode a socket.io ack")?;
                vec![Step::Reply {
                    request,
                    reply: SocketIoReply(args),
                }]
            }
            "4" => vec![Step::Restart(format!(
                "socket.io refused the connection: {rest}"
            ))],
            other => {
                tracing::debug!(kind = other, "socket.io packet ignored");
                Vec::new()
            }
        })
    }

    fn event(json: &str) -> Vec<Step<In, SocketIoReply>> {
        let decoded = serde_json::from_str::<Vec<UpstreamJson>>(json)
            .context("decode a socket.io event")
            .and_then(|mut args| {
                anyhow::ensure!(!args.is_empty(), "socket.io event without a name");
                let name = args.remove(0);
                let mut tagged = UpstreamObject::new();
                tagged.insert(EVENT_TAG.to_owned(), name);
                if !args.is_empty() {
                    tagged.insert(ARGS_TAG.to_owned(), args_content(args));
                }
                serde_json::from_value::<In>(UpstreamJson::Object(tagged))
                    .context("unknown socket.io event")
            });
        match decoded {
            Ok(event) => vec![Step::Event(event)],
            Err(e) => {
                tracing::debug!(error = %format!("{e:#}"), "socket.io event skipped");
                Vec::new()
            }
        }
    }
}

impl<In, Out> StreamProtocol for SocketIo<In, Out>
where
    In: DeserializeOwned + Send + 'static,
    Out: Serialize + Send + 'static,
{
    type In = In;
    type Out = Out;
    type Reply = SocketIoReply;

    fn endpoint(&self, url: &str) -> Result<String> {
        let (scheme, rest) = url.split_once("://").context("the URL has no scheme")?;
        let scheme = match scheme {
            "http" | "ws" => "ws",
            "https" | "wss" => "wss",
            other => bail!("unsupported socket.io scheme {other:?}"),
        };
        Ok(format!(
            "{scheme}://{}/socket.io/?EIO=4&transport=websocket",
            rest.trim_end_matches('/')
        ))
    }

    fn reset(&mut self) -> Vec<Message> {
        self.silence = None;
        Vec::new()
    }

    fn decode(&mut self, frame: Message) -> Result<Vec<Step<In, SocketIoReply>>> {
        let Message::Text(text) = frame else {
            return Ok(Vec::new());
        };
        let (kind, body) = text.as_str().split_at(text.len().min(1));
        Ok(match kind {
            "0" => {
                let open: EngineOpen =
                    serde_json::from_str(body).context("decode the engine.io open")?;
                self.silence = Some(Duration::from_millis(
                    open.ping_interval.saturating_add(open.ping_timeout),
                ));
                vec![Step::Send(Message::text("40"))]
            }
            "1" => vec![Step::Restart("engine.io closed the session".to_owned())],
            "2" => vec![Step::Send(Message::text("3"))],
            "4" => Self::packet(body)?,
            _ => Vec::new(),
        })
    }

    fn encode(&mut self, out: Out, request: Option<u64>) -> Result<Message> {
        let UpstreamJson::Object(mut tagged) =
            serde_json::to_value(out).context("encode a socket.io event")?
        else {
            bail!(
                "a socket.io event must serialize as {{\"{EVENT_TAG}\": .., \"{ARGS_TAG}\": ..}}"
            );
        };
        let name = tagged.remove(EVENT_TAG).context("the event has no name")?;
        let mut frame = vec![name];
        match tagged.remove(ARGS_TAG) {
            Some(UpstreamJson::Array(args)) => frame.extend(args),
            Some(arg) => frame.push(arg),
            None => {}
        }
        let id = request.map(|id| id.to_string()).unwrap_or_default();
        Ok(Message::text(format!(
            "42{id}{}",
            serde_json::to_string(&frame)?
        )))
    }

    fn silence_limit(&self) -> Option<Duration> {
        self.silence
    }
}

impl<In, Out> StreamClient<SocketIo<In, Out>>
where
    In: DeserializeOwned + Send + 'static,
    Out: Serialize + Send + 'static,
{
    pub async fn ask<R: DeserializeOwned>(&self, out: Out, timeout: Duration) -> Result<R> {
        self.request(out, timeout).await?.parse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_client::{ReconnectBackoff, StreamConfig};
    use futures_util::{SinkExt, StreamExt};
    use tokio_util::sync::CancellationToken;

    #[orca::object(
        deserialize_only,
        no_schema,
        partial_eq,
        no_clone,
        rename_all = "camelCase"
    )]
    #[orca(tag = "event", content = "args")]
    enum Push {
        MonitorList(UpstreamObject),
        Info { version: String },
        Heartbeat,
    }

    #[orca::object(serialize_only, no_schema, no_clone, rename_all = "camelCase")]
    #[orca(tag = "event", content = "args")]
    enum Call {
        Login { username: String, password: String },
        Pause(u32, bool),
        Logout,
    }

    #[orca::object(deserialize_only, no_schema, eq, no_clone)]
    struct LoginAck {
        ok: bool,
        token: String,
    }

    type Dockge = SocketIo<Push, Call>;

    const OPEN: &str = r#"0{"sid":"Zx1","upgrades":[],"pingInterval":25000,"pingTimeout":20000,"maxPayload":1000000}"#;

    fn text(frame: &Message) -> &str {
        let Message::Text(t) = frame else {
            panic!("expected text, got {frame:?}");
        };
        t.as_str()
    }

    #[test]
    fn endpoint_maps_http_schemes_to_the_websocket_transport() {
        let p = Dockge::default();
        assert_eq!(
            p.endpoint("https://dockge.lan:5001/").unwrap(),
            "wss://dockge.lan:5001/socket.io/?EIO=4&transport=websocket"
        );
        assert_eq!(
            p.endpoint("http://h:3001").unwrap(),
            "ws://h:3001/socket.io/?EIO=4&transport=websocket"
        );
        assert!(p.endpoint("ftp://h").is_err());
        assert!(p.endpoint("h:1").is_err());
    }

    #[test]
    fn recorded_handshake_pings_and_events_decode() {
        let mut p = Dockge::default();
        let steps = p.decode(Message::text(OPEN)).unwrap();
        assert!(matches!(&steps[..], [Step::Send(f)] if text(f) == "40"));
        assert_eq!(p.silence_limit(), Some(Duration::from_secs(45)));

        let steps = p.decode(Message::text(r#"40{"sid":"nsp1"}"#)).unwrap();
        assert!(matches!(&steps[..], [Step::Ready]));

        let steps = p.decode(Message::text("2")).unwrap();
        assert!(matches!(&steps[..], [Step::Send(f)] if text(f) == "3"));

        let steps = p
            .decode(Message::text(r#"42["info",{"version":"1.23.0"}]"#))
            .unwrap();
        assert!(matches!(&steps[..], [Step::Event(Push::Info { version })] if version == "1.23.0"));

        let steps = p.decode(Message::text(r#"42["heartbeat"]"#)).unwrap();
        assert!(matches!(&steps[..], [Step::Event(Push::Heartbeat)]));

        let steps = p
            .decode(Message::text(r#"427["monitorList",{"1":{}}]"#))
            .unwrap();
        assert!(
            matches!(&steps[..], [Step::Event(Push::MonitorList(m)), Step::Send(f)] if m.contains_key("1") && text(f) == "437[]")
        );

        assert!(
            p.decode(Message::text(r#"42["unknownEvent",1]"#))
                .unwrap()
                .is_empty()
        );

        let steps = p
            .decode(Message::text(r#"433[{"ok":true,"token":"jwt"}]"#))
            .unwrap();
        let [Step::Reply { request: 3, reply }] = &steps[..] else {
            panic!("expected a reply, got {steps:?}");
        };
        assert_eq!(
            reply.clone().parse::<LoginAck>().unwrap(),
            LoginAck {
                ok: true,
                token: "jwt".into()
            }
        );

        assert!(matches!(
            &p.decode(Message::text("41")).unwrap()[..],
            [Step::Restart(_)]
        ));
        assert!(matches!(
            &p.decode(Message::text("1")).unwrap()[..],
            [Step::Restart(_)]
        ));
        assert!(matches!(
            &p.decode(Message::text(r#"44{"message":"nope"}"#)).unwrap()[..],
            [Step::Restart(r)] if r.contains("nope")
        ));
        assert!(p.decode(Message::binary(vec![1, 2])).unwrap().is_empty());
        assert_eq!(p.reset().len(), 0);
        assert_eq!(p.silence_limit(), None);
    }

    fn assert_same_frame(sent: &str, recorded: &str) {
        let split = |frame: &str| {
            let at = frame.find(['[', '{']).unwrap_or(frame.len());
            let (prefix, body) = frame.split_at(at);
            (
                prefix.to_owned(),
                serde_json::from_str::<utils::json::JsonRpcValue>(body).ok(),
            )
        };
        assert_eq!(split(sent), split(recorded), "{sent}");
    }

    #[test]
    fn calls_encode_as_recorded_frames() {
        let mut p = Dockge::default();
        let login = Call::Login {
            username: "admin".into(),
            password: "pw".into(),
        };
        assert_same_frame(
            text(&p.encode(login, Some(0)).unwrap()),
            r#"420["login",{"password":"pw","username":"admin"}]"#,
        );
        assert_eq!(
            text(&p.encode(Call::Pause(4, true), None).unwrap()),
            r#"42["pause",4,true]"#
        );
        assert_eq!(
            text(&p.encode(Call::Logout, None).unwrap()),
            r#"42["logout"]"#
        );
    }

    async fn recorded_server(listener: tokio::net::TcpListener, sessions: usize) {
        for session in 0..sessions {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::text(OPEN)).await.unwrap();
            assert_eq!(text(&ws.next().await.unwrap().unwrap()), "40");
            ws.send(Message::text(r#"40{"sid":"nsp"}"#)).await.unwrap();
            ws.send(Message::text(format!(
                r#"42["info",{{"version":"{session}"}}]"#
            )))
            .await
            .unwrap();
            if session + 1 < sessions {
                ws.close(None).await.ok();
                continue;
            }
            let login = ws.next().await.unwrap().unwrap();
            assert_same_frame(
                text(&login),
                r#"420["login",{"password":"pw","username":"admin"}]"#,
            );
            ws.send(Message::text(r#"430[{"ok":true,"token":"jwt"}]"#))
                .await
                .unwrap();
            while let Some(Ok(frame)) = ws.next().await {
                if frame.is_close() {
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn replays_a_recorded_exchange_and_reconnects() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(recorded_server(listener, 2));

        let cancel = CancellationToken::new();
        let cfg = StreamConfig::new(url).backoff(ReconnectBackoff {
            initial: Duration::from_millis(10),
            max: Duration::from_millis(50),
        });
        let mut client = StreamClient::connect(cfg, Dockge::default(), &cancel)
            .await
            .unwrap();

        assert_eq!(
            client.next_event().await,
            Some(Push::Info {
                version: "0".into()
            })
        );
        assert_eq!(
            client.next_event().await,
            Some(Push::Info {
                version: "1".into()
            })
        );
        let ack: LoginAck = client
            .ask(
                Call::Login {
                    username: "admin".into(),
                    password: "pw".into(),
                },
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert!(ack.ok);

        cancel.cancel();
        assert_eq!(client.next_event().await, None);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_first_connect_fails_fast() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let cancel = CancellationToken::new();
        let err = StreamClient::connect(StreamConfig::new(url), Dockge::default(), &cancel)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("connect to"));
    }
}
