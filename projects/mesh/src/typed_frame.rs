use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::AsyncRead;
use wire::mesh_frame::{Codec, FRAME_VERSION, FrameKind, MAX_DEPTH};
use zeroize::Zeroizing;

pub(crate) async fn read_body<R: AsyncRead + Unpin>(r: &mut R) -> Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(wire::framing::read_frame(r).await?))
}

pub(crate) fn encode_request<T: Serialize>(
    codec: Codec,
    request: &T,
) -> Result<Zeroizing<Vec<u8>>> {
    let body = match codec {
        Codec::Json => utils::secret::to_zeroizing_json(request)?,
        Codec::Binary => {
            let mut body = Zeroizing::new(vec![FrameKind::Request.tag(), FRAME_VERSION]);
            ciborium::ser::into_writer(request, &mut *body)
                .map_err(|e| anyhow!("encode mesh frame: {e:?}"))?;
            body
        }
    };
    let len = u32::try_from(body.len()).context("mesh frame length overflows u32")?;
    ensure!(
        len <= FrameKind::Request.cap(),
        "request frame of {len} bytes exceeds its cap"
    );
    Ok(body)
}

pub(crate) fn decode_request<T: DeserializeOwned>(codec: Codec, body: &[u8]) -> Result<T> {
    match codec {
        Codec::Json => serde_json::from_slice(body).context("decode JSON mesh frame"),
        Codec::Binary => {
            let [tag, version, payload @ ..] = body else {
                bail!("mesh frame shorter than its header");
            };
            ensure!(
                *tag == FrameKind::Request.tag() && *version == FRAME_VERSION,
                "expected a version {FRAME_VERSION} request frame"
            );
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::jsonrpc::{Message, Request};

    #[orca::object(no_schema, verbatim, no_clone, no_debug)]
    struct Probe {
        method: String,
        params: Option<Secret>,
    }

    #[orca::object(no_schema, verbatim, no_clone, no_debug)]
    struct Secret {
        key_pem: Zeroizing<String>,
    }

    #[test]
    fn a_typed_request_round_trips_in_both_codecs_and_reads_as_a_message() {
        for codec in [Codec::Json, Codec::Binary] {
            let sent = Probe {
                method: "mesh/push-ca-key".to_owned(),
                params: Some(Secret {
                    key_pem: Zeroizing::new("k".to_owned()),
                }),
            };
            let wrapped = serde_json::json!({"jsonrpc": "2.0", "id": 1});
            let body =
                encode_request(codec, &Request::new(1, &sent.method, Some(wrapped))).unwrap();
            assert!(matches!(
                wire::mesh_frame::decode(codec, &body).unwrap(),
                Message::Request(_)
            ));
            let body = encode_request(codec, &sent).unwrap();
            let got: Probe = decode_request(codec, &body).unwrap();
            assert_eq!(got.method, "mesh/push-ca-key");
            assert_eq!(got.params.unwrap().key_pem.as_str(), "k");
        }
    }
}
