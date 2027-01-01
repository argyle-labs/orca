use rand::Rng;
use utils::hash;

pub const CLI_SESSION_TTL_SECS: u64 = 24 * 60 * 60;

fn mint_token(raw: &[u8]) -> (String, String) {
    let plaintext = format!("orca_{}", hash::hex_encode(raw));
    let token_hash = hash::sha256_hex(plaintext.as_bytes());
    (plaintext, token_hash)
}

fn compute_expires_at(base: utils::time::Timestamp, days: Option<u32>) -> Option<String> {
    let days = days?;
    Some(
        base.plus(std::time::Duration::from_secs(u64::from(days) * 86_400))
            .to_rfc3339(),
    )
}

pub(crate) fn mint(
    name: &str,
    role: &str,
    expires_in_days: Option<u32>,
    can_mutate: bool,
    user_id: &str,
) -> anyhow::Result<(String, String)> {
    let mut raw = [0u8; 16];
    rand::rng().fill_bytes(&mut raw);
    let (plaintext, token_hash) = mint_token(&raw);
    let id = utils::id::new();
    let now = utils::time::now_rfc3339();
    let expires_at = compute_expires_at(utils::time::now(), expires_in_days);
    let conn = db::open_default()?;
    crate::api_tokens::insert(
        &conn,
        &crate::api_tokens::NewApiToken {
            id: &id,
            name,
            token_hash: &token_hash,
            role,
            created_at: &now,
            expires_at: expires_at.as_deref(),
            user_id: Some(user_id),
            can_mutate,
        },
    )?;
    Ok((id, plaintext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use utils::time::Timestamp;

    #[test]
    fn mint_token_has_orca_prefix_and_32_hex_body() {
        let raw = [0u8; 16];
        let (plaintext, _hash) = mint_token(&raw);
        assert!(plaintext.starts_with("orca_"));
        let body = plaintext.strip_prefix("orca_").unwrap();
        assert_eq!(body.len(), 32);
        assert!(body.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(body, "00000000000000000000000000000000");
    }

    #[test]
    fn mint_token_hash_is_deterministic_and_sha256_of_plaintext() {
        let raw: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let (plaintext, token_hash) = mint_token(&raw);
        assert_eq!(plaintext, "orca_0123456789abcdeffedcba9876543210");
        assert_eq!(token_hash, hash::sha256_hex(plaintext.as_bytes()));
        assert_eq!(token_hash.len(), 64);
        let (p2, h2) = mint_token(&raw);
        assert_eq!((plaintext, token_hash), (p2, h2));
    }

    #[test]
    fn mint_token_differs_with_input() {
        let (_, h_a) = mint_token(&[0u8; 16]);
        let (_, h_b) = mint_token(&[1u8; 16]);
        assert_ne!(h_a, h_b);
    }

    fn base() -> Timestamp {
        Timestamp::from_unix_seconds(1_609_459_200).unwrap()
    }

    #[test]
    fn compute_expires_at_none_never_expires() {
        assert_eq!(compute_expires_at(base(), None), None);
    }

    #[test]
    fn compute_expires_at_one_day_adds_86400s() {
        let got = compute_expires_at(base(), Some(1)).unwrap();
        assert_eq!(got, "2021-01-02T00:00:00Z");
    }

    #[test]
    fn compute_expires_at_thirty_days() {
        let got = compute_expires_at(base(), Some(30)).unwrap();
        assert_eq!(got, "2021-01-31T00:00:00Z");
    }

    #[test]
    fn compute_expires_at_zero_days_is_base_instant() {
        let got = compute_expires_at(base(), Some(0)).unwrap();
        assert_eq!(got, "2021-01-01T00:00:00Z");
    }

    #[test]
    fn compute_expires_at_is_parseable_rfc3339() {
        let got = compute_expires_at(base(), Some(7)).unwrap();
        let parsed = Timestamp::parse_rfc3339(&got).unwrap();
        assert_eq!(parsed.unix_seconds(), 1_609_459_200 + 7 * 86_400);
    }

    #[test]
    fn cli_session_ttl_is_24h() {
        assert_eq!(CLI_SESSION_TTL_SECS, 86_400);
    }
}
