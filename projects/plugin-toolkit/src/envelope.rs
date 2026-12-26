use serde_json::value::RawValue;
use std::collections::HashMap;

pub const MAX_ENVELOPE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("response body exceeds the {MAX_ENVELOPE_BYTES}-byte envelope cap")]
pub struct EnvelopeTooLarge;

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("response body exceeds the request's size cap")]
pub struct BodyTooLarge;

pub(crate) fn peel_envelope(body: &[u8], key: &str) -> Option<Vec<u8>> {
    serde_json::from_slice::<HashMap<String, Box<RawValue>>>(body)
        .ok()
        .and_then(|mut envelope| envelope.remove(key))
        .map(|inner| inner.get().as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peels_the_keyed_member() {
        let inner = peel_envelope(br#"{"data":{"v":1},"meta":2}"#, "data");
        assert_eq!(inner.as_deref(), Some(br#"{"v":1}"#.as_slice()));
    }

    #[test]
    fn non_envelope_body_is_left_alone() {
        assert_eq!(peel_envelope(b"[1,2]", "data"), None);
        assert_eq!(peel_envelope(br#"{"v":1}"#, "data"), None);
    }
}
