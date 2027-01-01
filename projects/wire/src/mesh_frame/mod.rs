mod json;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

use crate::framing::{MAX_FRAME, read_exact_vec, read_frame, read_frame_len, write_frame};
use crate::jsonrpc::{Message, Notification, Request, RpcResponse};

pub const ALPN_BINARY: &[u8] = b"orca-mesh/cbor1";
pub const ALPN_JSON: &[u8] = b"orca-mesh/json";
pub const ALPN_PROTOCOLS: [&[u8]; 2] = [ALPN_BINARY, ALPN_JSON];

pub const FRAME_VERSION: u8 = 1;
pub const MAX_DEPTH: usize = 64;
const HEADER_LEN: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Binary,
    Json,
}

impl Codec {
    #[must_use]
    pub fn negotiated(alpn: Option<&[u8]>) -> Self {
        if alpn == Some(ALPN_BINARY) {
            Self::Binary
        } else {
            Self::Json
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Request,
    Response,
    Notification,
}

impl FrameKind {
    #[must_use]
    pub const fn tag(self) -> u8 {
        match self {
            Self::Request => 1,
            Self::Response => 2,
            Self::Notification => 3,
        }
    }

    #[must_use]
    pub const fn cap(self) -> u32 {
        match self {
            Self::Request => 8 * 1024 * 1024,
            Self::Response => MAX_FRAME,
            Self::Notification => 1024 * 1024,
        }
    }

    #[must_use]
    pub const fn of(message: &Message) -> Self {
        match message {
            Message::Request(_) => Self::Request,
            Message::Response(_) => Self::Response,
            Message::Notification(_) => Self::Notification,
        }
    }

    fn from_tag(tag: u8) -> Result<Self> {
        match tag {
            1 => Ok(Self::Request),
            2 => Ok(Self::Response),
            3 => Ok(Self::Notification),
            other => bail!("unknown mesh frame tag {other}"),
        }
    }

    fn admit(tag: u8, version: u8, len: u32) -> Result<Self> {
        let kind = Self::from_tag(tag)?;
        ensure!(
            version == FRAME_VERSION,
            "unsupported {kind:?} frame version {version}"
        );
        kind.ensure_within_cap(len)?;
        Ok(kind)
    }

    fn ensure_within_cap(self, len: u32) -> Result<()> {
        ensure!(
            len <= self.cap(),
            "{self:?} frame of {len} bytes exceeds its {} byte cap",
            self.cap()
        );
        Ok(())
    }
}

pub fn encode(codec: Codec, message: &Message) -> Result<Vec<u8>> {
    let body = match codec {
        Codec::Binary => encode_binary(message)?,
        Codec::Json => json::encode(message)?,
    };
    FrameKind::of(message).ensure_within_cap(body_len(&body)?)?;
    Ok(body)
}

pub fn decode(codec: Codec, body: &[u8]) -> Result<Message> {
    let message = match codec {
        Codec::Binary => decode_binary(body)?,
        Codec::Json => json::decode(body)?,
    };
    FrameKind::of(&message).ensure_within_cap(body_len(body)?)?;
    Ok(message)
}

pub async fn write_message<W: AsyncWrite + Unpin>(
    w: &mut W,
    codec: Codec,
    message: &Message,
) -> Result<()> {
    write_frame(w, &encode(codec, message)?).await
}

pub async fn read_message<R: AsyncRead + Unpin>(r: &mut R, codec: Codec) -> Result<Message> {
    match codec {
        Codec::Binary => read_binary(r).await,
        Codec::Json => decode(codec, &read_frame(r).await?),
    }
}

async fn read_binary<R: AsyncRead + Unpin>(r: &mut R) -> Result<Message> {
    let len = read_frame_len(r).await?;
    ensure!(len >= HEADER_LEN, "mesh frame shorter than its header");
    let mut head = [0u8; 2];
    r.read_exact(&mut head).await?;
    let [tag, version] = head;
    let kind = FrameKind::admit(tag, version, len)?;
    let payload = read_exact_vec(r, len - HEADER_LEN).await?;
    decode_payload(kind, &payload)
}

fn encode_binary(message: &Message) -> Result<Vec<u8>> {
    let mut body = vec![FrameKind::of(message).tag(), FRAME_VERSION];
    match message {
        Message::Request(r) => to_cbor(r, &mut body),
        Message::Response(r) => to_cbor(r, &mut body),
        Message::Notification(n) => to_cbor(n, &mut body),
    }?;
    Ok(body)
}

fn decode_binary(body: &[u8]) -> Result<Message> {
    let [tag, version, payload @ ..] = body else {
        bail!("mesh frame shorter than its header");
    };
    let kind = FrameKind::admit(*tag, *version, body_len(body)?)?;
    decode_payload(kind, payload)
}

fn decode_payload(kind: FrameKind, payload: &[u8]) -> Result<Message> {
    Ok(match kind {
        FrameKind::Request => Message::Request(from_cbor::<Request>(payload)?),
        FrameKind::Response => Message::Response(from_cbor::<RpcResponse>(payload)?),
        FrameKind::Notification => Message::Notification(from_cbor::<Notification>(payload)?),
    })
}

fn to_cbor<T: Serialize>(value: &T, out: &mut Vec<u8>) -> Result<()> {
    ciborium::ser::into_writer(value, out).map_err(|e| anyhow!("encode mesh frame: {e:?}"))
}

fn from_cbor<T: DeserializeOwned>(payload: &[u8]) -> Result<T> {
    let mut rest = payload;
    let value = ciborium::de::from_reader_with_recursion_limit(&mut rest, MAX_DEPTH)
        .map_err(|e| anyhow!("decode mesh frame: {e:?}"))?;
    ensure!(
        rest.is_empty(),
        "{} trailing bytes after mesh frame",
        rest.len()
    );
    Ok(value)
}

fn body_len(body: &[u8]) -> Result<u32> {
    u32::try_from(body.len()).context("mesh frame length overflows u32")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonrpc::ErrorObject;
    use serde_json::json;

    fn every_message() -> Vec<Message> {
        vec![
            Message::Request(Request::new(
                7u64,
                "mesh/exec",
                Some(json!({"tool": "systems.list", "args": {"limit": 5, "ratio": 0.5}})),
            )),
            Message::Request(Request::new(8u64, "mesh/ping", None)),
            Message::Response(RpcResponse::ok(
                json!(7),
                json!({"entities": {"hosts": [{"id": "a", "n": -3}]}}),
            )),
            Message::Response(RpcResponse::err(
                json!("x"),
                ErrorObject::method_not_found("mesh/nope"),
            )),
            Message::Notification(Notification::new(
                "mesh/subscribe.event",
                Some(json!({"seq": 1})),
            )),
            Message::Notification(Notification::new("mesh/subscribe.heartbeat", None)),
        ]
    }

    fn deep_request(levels: usize) -> Message {
        let mut params = json!(0);
        for _ in 0..levels {
            params = json!([params]);
        }
        Message::Request(Request::new(1u64, "mesh/exec", Some(params)))
    }

    async fn roundtrip(codec: Codec, message: &Message) -> Message {
        let mut buf = Vec::new();
        write_message(&mut buf, codec, message).await.unwrap();
        read_message(&mut buf.as_slice(), codec).await.unwrap()
    }

    #[tokio::test]
    async fn every_message_roundtrips_in_both_codecs() {
        for codec in [Codec::Binary, Codec::Json] {
            for message in every_message() {
                assert_eq!(roundtrip(codec, &message).await, message, "{codec:?}");
            }
        }
    }

    #[tokio::test]
    async fn oversized_frame_is_refused_before_allocation() {
        let mut frame = (FrameKind::Notification.cap() + 1).to_be_bytes().to_vec();
        frame.extend([FrameKind::Notification.tag(), FRAME_VERSION]);
        let err = read_message(&mut frame.as_slice(), Codec::Binary)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("exceeds its"), "{err}");

        let global = (MAX_FRAME + 1).to_be_bytes();
        let err = read_message(&mut global.as_slice(), Codec::Binary)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("frame too large"), "{err}");
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let message = Message::Request(Request::new(1u64, "mesh/ping", None));
        let mut body = encode(Codec::Binary, &message).unwrap();
        body.push(0);
        let err = decode(Codec::Binary, &body).unwrap_err();
        assert!(err.to_string().contains("trailing"), "{err}");

        let mut body = encode(Codec::Json, &message).unwrap();
        body.extend(b"{}");
        assert!(decode(Codec::Json, &body).is_err());
    }

    #[test]
    fn unknown_tag_is_refused() {
        let message = Message::Request(Request::new(1u64, "mesh/ping", None));
        let mut body = encode(Codec::Binary, &message).unwrap();
        *body.first_mut().unwrap() = 9;
        let err = decode(Codec::Binary, &body).unwrap_err();
        assert!(err.to_string().contains("unknown mesh frame tag"), "{err}");
    }

    #[test]
    fn too_deep_nesting_is_refused() {
        let message = deep_request(MAX_DEPTH + 8);
        let body = encode_binary(&message).unwrap();
        assert!(decode(Codec::Binary, &body).is_err());
        let body = json::encode(&message).unwrap();
        let err = decode(Codec::Json, &body).unwrap_err();
        assert!(err.to_string().contains("nests deeper"), "{err}");
        let shallow = deep_request(MAX_DEPTH / 2);
        assert_eq!(
            decode(Codec::Binary, &encode_binary(&shallow).unwrap()).unwrap(),
            shallow
        );
    }

    #[test]
    fn alpn_selects_binary_only_when_negotiated() {
        assert_eq!(Codec::negotiated(Some(ALPN_BINARY)), Codec::Binary);
        assert_eq!(Codec::negotiated(Some(ALPN_JSON)), Codec::Json);
        assert_eq!(Codec::negotiated(None), Codec::Json);
    }

    #[tokio::test]
    async fn json_peer_and_binary_peer_exchange_every_message() {
        let codec = Codec::negotiated(None);
        for message in every_message() {
            let mut from_old = Vec::new();
            write_frame(&mut from_old, &serde_json::to_vec(&message).unwrap())
                .await
                .unwrap();
            assert_eq!(
                read_message(&mut from_old.as_slice(), codec).await.unwrap(),
                message
            );

            let mut from_new = Vec::new();
            write_message(&mut from_new, codec, &message).await.unwrap();
            let old_sees: Message =
                serde_json::from_slice(&read_frame(&mut from_new.as_slice()).await.unwrap())
                    .unwrap();
            assert_eq!(old_sees, message);
        }
    }
}
