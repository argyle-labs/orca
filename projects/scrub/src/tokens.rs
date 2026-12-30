use std::collections::BTreeMap;

const PREFIXED: &[(&str, usize)] = &[
    ("ghp_", 20),
    ("gho_", 20),
    ("ghs_", 20),
    ("github_pat_", 20),
    ("glpat-", 20),
    ("xoxa-", 10),
    ("xoxb-", 10),
    ("xoxp-", 10),
    ("xoxr-", 10),
    ("sk_live_", 16),
    ("rk_live_", 16),
    ("sk-", 20),
];

const AWS_KEY_ID_PREFIXES: &[&str] = &["AKIA", "ASIA"];
const AWS_KEY_ID_TAIL: usize = 16;
const JWT_HEADER: &str = "eyJ";
const JWT_SEGMENTS: usize = 3;
const PEM_BEGIN: &str = "-----BEGIN ";
const PEM_DASHES: &str = "-----";
const PEM_PRIVATE_KEY: &str = "PRIVATE KEY";
const RANDOM_MIN_LEN: usize = 32;
const RANDOM_MIN_BITS: f64 = 4.0;
const NON_SECRET_PREFIXES: &[&str] = &[";base64,"];
const HEX_MIN_LEN: usize = 32;
const DIGEST_LENS: &[usize] = &[40, 64, 128];
const DIGEST_PREFIXES: &[&str] = &["sha1:", "sha256:", "sha512:"];
const DIGEST_KEYS: &[&str] = &["digest", "sha", "checksum", "commit", "rev", "revision"];
const UUID_HYPHENS: [usize; 4] = [8, 13, 18, 23];
const UUID_LEN: usize = 36;

#[must_use]
pub fn looks_like_token(value: &str) -> bool {
    opens_private_key(value)
        || words(value, is_token_char)
            .into_iter()
            .any(|(_, word)| is_prefixed(word) || is_aws_key_id(word))
        || words(value, |c| is_token_char(c) || c == '.')
            .into_iter()
            .any(|(_, word)| is_jwt(word))
        || words(value, is_base64_char)
            .into_iter()
            .any(|(at, word)| is_random(value, at, word))
}

const fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

const fn is_base64_char(c: char) -> bool {
    is_token_char(c) || matches!(c, '+' | '/' | '=')
}

fn words(text: &str, member: fn(char) -> bool) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let mut start = None;
    for (at, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (member(c) && at < text.len(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                found.push((from, text.get(from..at).unwrap_or_default()));
                start = None;
            }
            _ => {}
        }
    }
    found
}

fn opens_private_key(value: &str) -> bool {
    value.match_indices(PEM_BEGIN).any(|(at, _)| {
        value
            .get(at + PEM_BEGIN.len()..)
            .and_then(|rest| rest.split_once(PEM_DASHES))
            .is_some_and(|(label, _)| label.ends_with(PEM_PRIVATE_KEY))
    })
}

fn is_prefixed(word: &str) -> bool {
    PREFIXED.iter().any(|(prefix, min)| {
        word.strip_prefix(prefix)
            .is_some_and(|rest| rest.len() >= *min)
    })
}

fn is_aws_key_id(word: &str) -> bool {
    AWS_KEY_ID_PREFIXES.iter().any(|prefix| {
        word.strip_prefix(prefix).is_some_and(|rest| {
            rest.len() == AWS_KEY_ID_TAIL && rest.chars().all(|c| c.is_ascii_alphanumeric())
        })
    })
}

fn is_jwt(word: &str) -> bool {
    let segments = word.split('.').collect::<Vec<_>>();
    segments.len() == JWT_SEGMENTS
        && word.starts_with(JWT_HEADER)
        && segments
            .iter()
            .all(|s| !s.is_empty() && s.chars().all(is_token_char))
}

fn is_uuid(word: &str) -> bool {
    word.len() == UUID_LEN
        && word.char_indices().all(|(at, c)| {
            if UUID_HYPHENS.contains(&at) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

fn is_random(text: &str, at: usize, word: &str) -> bool {
    word.len() >= RANDOM_MIN_LEN
        && !text.get(..at).is_some_and(|before| {
            NON_SECRET_PREFIXES
                .iter()
                .any(|prefix| before.ends_with(prefix))
        })
        && !is_uuid(word)
        && is_random_mix(text, at, word)
}

fn is_random_mix(text: &str, at: usize, word: &str) -> bool {
    if word.chars().all(|c| c.is_ascii_hexdigit()) {
        return word.len() >= HEX_MIN_LEN && !is_digest(text, at, word);
    }
    word.chars().any(|c| c.is_ascii_digit())
        && word.chars().any(|c| c.is_ascii_alphabetic())
        && shannon_bits(word) >= RANDOM_MIN_BITS
}

fn is_digest(text: &str, at: usize, word: &str) -> bool {
    DIGEST_LENS.contains(&word.len())
        && text
            .get(..at)
            .is_some_and(|before| follows_digest_prefix(before) || follows_digest_key(before))
}

fn follows_digest_prefix(before: &str) -> bool {
    DIGEST_PREFIXES
        .iter()
        .any(|prefix| before.to_ascii_lowercase().ends_with(prefix))
}

fn follows_digest_key(before: &str) -> bool {
    let unquoted = before.trim_end_matches(['"', '\'']).trim_end();
    let Some(key_end) = unquoted.strip_suffix(['=', ':']) else {
        return false;
    };
    let key = key_end
        .trim_end()
        .trim_end_matches(['"', '\''])
        .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .next()
        .unwrap_or_default();
    is_digest_key(key)
}

fn is_digest_key(key: &str) -> bool {
    DIGEST_KEYS
        .iter()
        .any(|name| key.eq_ignore_ascii_case(name))
}

#[must_use]
pub fn is_digest_field(name: &str, value: &str) -> bool {
    is_digest_key(name)
        && DIGEST_LENS.contains(&value.len())
        && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn shannon_bits(word: &str) -> f64 {
    let mut counts = BTreeMap::<char, u32>::new();
    for c in word.chars() {
        *counts.entry(c).or_default() += 1;
    }
    let total = f64::from(counts.values().sum::<u32>());
    counts
        .values()
        .map(|&n| {
            let p = f64::from(n) / total;
            -p * p.log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_and_chat_tokens_are_detected() {
        for token in [
            "ghp_aaaaBBBBccccDDDDeeee1234",
            "gho_aaaaBBBBccccDDDDeeee1234",
            "ghs_aaaaBBBBccccDDDDeeee1234",
            "github_pat_aaaaBBBBccccDDDDeeee1234",
            "glpat-aaaaBBBBccccDDDDeeee",
            "xoxb-1234-abcdef",
            "xoxa-1234-abcdef",
            "xoxp-1234-abcdef",
            "xoxr-1234-abcdef",
        ] {
            assert!(looks_like_token(token), "{token}");
        }
        assert!(!looks_like_token("ghp_short"));
        assert!(!looks_like_token("xoxs-1234-abcdef"));
    }

    #[test]
    fn cloud_access_key_ids_are_detected() {
        assert!(looks_like_token("AKIAABCDEFGHIJKLMNOP"));
        assert!(looks_like_token("id=ASIA0123456789ABCDEF"));
        assert!(!looks_like_token("AKIAABCDEFGHIJKLMNO"));
        assert!(!looks_like_token("AKIAABCDEFGHIJKLMNOPQ"));
    }

    #[test]
    fn payment_and_model_api_keys_are_detected() {
        for token in [
            "sk-aaaaBBBBccccDDDDeeee",
            "sk_live_aaaaBBBBcccc1234",
            "rk_live_aaaaBBBBcccc1234",
        ] {
            assert!(looks_like_token(token), "{token}");
        }
        assert!(!looks_like_token("sk-short"));
    }

    #[test]
    fn jwts_are_detected() {
        assert!(looks_like_token(
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl"
        ));
        assert!(!looks_like_token("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0"));
        assert!(!looks_like_token("abc.def.ghi"));
    }

    #[test]
    fn private_key_blocks_are_detected() {
        assert!(looks_like_token(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n"
        ));
        assert!(looks_like_token("-----BEGIN PRIVATE KEY-----"));
        assert!(!looks_like_token("-----BEGIN PUBLIC KEY-----"));
    }

    #[test]
    fn long_random_strings_are_detected() {
        assert!(looks_like_token("q8Z3vR7mK2pX9wL4tN6yB1cF5hJ0sD3gA8eU"));
        assert!(looks_like_token("bG9uZytSYW5kb20vQmFzZTY0K1Rva2VuPT1xWg=="));
    }

    #[test]
    fn bare_hex_secrets_are_detected() {
        assert!(looks_like_token("0123456789abcdef0123456789abcdef"));
        assert!(looks_like_token("2ec6e419c7d1a8b3f05e6d4c9a2b1f0e3d5c7a9b"));
        assert!(looks_like_token(
            "c0ffee00deadbeef0123456789abcdef0123456789abcdef0123456789abcdef"
        ));
        assert!(looks_like_token("sha256:0123456789abcdef0123456789abcdef"));
        assert!(looks_like_token(
            "token = \"2ec6e419c7d1a8b3f05e6d4c9a2b1f0e3d5c7a9b\""
        ));
    }

    #[test]
    fn digests_uuids_and_low_entropy_strings_are_not_tokens() {
        let digest = "c0ffee00deadbeef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert!(!looks_like_token(&format!("sha256:{digest}")));
        assert!(!looks_like_token(&format!("example/app@sha256:{digest}")));
        assert!(!looks_like_token(
            "commit = \"2ec6e419c7d1a8b3f05e6d4c9a2b1f0e3d5c7a9b\""
        ));
        assert!(!looks_like_token(
            "\"rev\": \"2ec6e419c7d1a8b3f05e6d4c9a2b1f0e3d5c7a9b\""
        ));
        assert!(!looks_like_token(
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk"
        ));
        assert!(is_digest_field(
            "commit",
            "2ec6e419c7d1a8b3f05e6d4c9a2b1f0e3d5c7a9b"
        ));
        assert!(!is_digest_field(
            "token",
            "2ec6e419c7d1a8b3f05e6d4c9a2b1f0e3d5c7a9b"
        ));
        assert!(!is_digest_field(
            "commit",
            "0123456789abcdef0123456789abcdef"
        ));
        assert!(!looks_like_token("01a2a5a3-c85b-71e3-a459-764976aaacc0"));
        assert!(!looks_like_token(
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
        ));
        assert!(!looks_like_token(
            "/usr/share/keyrings/debian-archive-keyring.gpg"
        ));
        assert!(!looks_like_token(
            "example-vault/release-signing/public-key"
        ));
        assert!(!looks_like_token("plain words that are not secret"));
    }
}
