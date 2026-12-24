use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

const READ_BUF: usize = 64 * 1024;

/// Raw 32-byte SHA-256 digest of `bytes`. Use when downstream code needs
/// the digest bytes themselves (signing, comparing against an array).
#[must_use]
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().into()
}

/// Lowercase-hex SHA-256 of `bytes` (64 chars). The default for storing in
/// the DB, comparing against external checksums, or printing.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&sha256(bytes))
}

/// Lowercase-hex SHA-256 of the file at `path`, streamed through a 64 KiB
/// buffer — safe for arbitrarily large files.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut h = Sha256::new();
    let f = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut r = BufReader::new(f);
    let mut buf = vec![0u8; READ_BUF];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(buf.get(..n).unwrap_or_default());
    }
    Ok(hex_encode(&h.finalize()))
}

const HMAC_BLOCK: usize = 64;

#[must_use]
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let digest;
    let key = if key.len() > HMAC_BLOCK {
        digest = sha256(key);
        digest.as_slice()
    } else {
        key
    };
    let mut block = [0u8; HMAC_BLOCK];
    for (slot, byte) in block.iter_mut().zip(key) {
        *slot = *byte;
    }
    let pad = |byte: u8| block.map(|b| b ^ byte);
    let mut inner = Sha256::new();
    inner.update(pad(0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(pad(0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

#[must_use]
pub fn hmac_sha256_hex_matches(key: &[u8], message: &[u8], expected_hex: &str) -> bool {
    let actual = hex_encode(&hmac_sha256(key, message));
    let expected = expected_hex.trim().to_ascii_lowercase();
    actual.len() == expected.len()
        && bool::from(subtle::ConstantTimeEq::ct_eq(
            actual.as_bytes(),
            expected.as_bytes(),
        ))
}

/// Lowercase-hex encode a byte slice. Exposed so callers needing only the
/// hex step (e.g. random-token serialization) don't reinvent it.
#[must_use]
pub fn hex_encode(b: &[u8]) -> String {
    b.iter()
        .flat_map(|byte| [byte >> 4, byte & 0x0f])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    // sha256("hello") = 2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824
    const HELLO_SHA256_HEX: &str =
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    #[test]
    fn hmac_sha256_matches_rfc_4231() {
        let mac = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        assert_eq!(
            hex_encode(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            mac
        );
        assert!(hmac_sha256_hex_matches(
            b"Jefe",
            b"what do ya want for nothing?",
            &mac.to_ascii_uppercase()
        ));
        assert!(!hmac_sha256_hex_matches(b"Jefe", b"tampered", mac));
        let long_key = [0xaa_u8; 131];
        assert_eq!(
            hex_encode(&hmac_sha256(
                &long_key,
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(sha256_hex(b"hello"), HELLO_SHA256_HEX);
    }

    #[test]
    fn sha256_raw_round_trips_through_hex_encode() {
        let raw = sha256(b"hello");
        assert_eq!(hex_encode(&raw), HELLO_SHA256_HEX);
    }

    #[test]
    fn sha256_file_streams_files() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("a.bin");
        std::fs::write(&p, b"hello").unwrap();
        assert_eq!(sha256_file(&p).unwrap(), HELLO_SHA256_HEX);
    }

    #[test]
    fn hex_encode_zero_pads_low_bytes() {
        assert_eq!(hex_encode(&[0x00, 0x0f, 0xff]), "000fff");
    }
}
