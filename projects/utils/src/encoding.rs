use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn base64_encode_into(bytes: &[u8], out: &mut Zeroizing<String>) {
    out.reserve(bytes.len().div_ceil(3) * 4);
    STANDARD.encode_string(bytes, out);
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>> {
    STANDARD.decode(s).context("base64 decode")
}

#[must_use]
pub fn base64url_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn base64url_decode(s: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s).context("base64url decode")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_round_trips() {
        let data = b"hello, orca";
        let enc = base64_encode(data);
        assert_eq!(enc, "aGVsbG8sIG9yY2E=");
        assert_eq!(base64_decode(&enc).unwrap(), data);
    }

    #[test]
    fn encode_into_appends_to_the_buffer() {
        let mut out = Zeroizing::new("x:".to_owned());
        base64_encode_into(b"hello, orca", &mut out);
        assert_eq!(out.as_str(), "x:aGVsbG8sIG9yY2E=");
    }

    #[test]
    fn url_safe_has_no_padding() {
        let enc = base64url_encode(&[0xfb, 0xff]);
        assert_eq!(enc, "-_8");
        assert!(!enc.contains('='));
        assert_eq!(base64url_decode(&enc).unwrap(), vec![0xfb, 0xff]);
    }

    #[test]
    fn decode_rejects_garbage() {
        assert!(base64_decode("!!!not base64!!!").is_err());
    }
}
