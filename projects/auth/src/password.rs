use anyhow::Result;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};

fn fast_test_kdf() -> bool {
    cfg!(debug_assertions) && utils::env::var_os("ORCA_TEST_FAST_KDF").is_some()
}

fn argon() -> Argon2<'static> {
    argon_with(fast_test_kdf())
}

fn argon_with(fast: bool) -> Argon2<'static> {
    use argon2::{Algorithm, Params, Version};
    if fast && let Ok(cheap) = Params::new(8, 1, 1, None) {
        return Argon2::new(Algorithm::Argon2id, Version::V0x13, cheap);
    }
    Argon2::default()
}

pub fn hash_password(plaintext: &str) -> Result<String> {
    use rand::Rng;
    let mut salt_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    Ok(argon()
        .hash_password_with_salt(plaintext.as_bytes(), &salt_bytes)
        .map_err(|e| anyhow::anyhow!("argon2 hash: {e}"))?
        .to_string())
}

pub fn verify_password(plaintext: &str, encoded_hash: &str) -> Result<bool> {
    let parsed = PasswordHash::new(encoded_hash)
        .map_err(|e| anyhow::anyhow!("parse stored password hash: {e}"))?;
    Ok(argon()
        .verify_password(plaintext.as_bytes(), &parsed)
        .is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_mismatch() {
        let h = hash_password("hunter2").unwrap();
        assert!(verify_password("hunter2", &h).unwrap());
        assert!(!verify_password("hunter3", &h).unwrap());
    }

    #[test]
    fn a_hash_stored_by_argon2_0_5_still_verifies() {
        let stored = concat!(
            "$argon2id$v=19$m=19456,t=2,p=1$BwcHBwcHBwcHBwcHBwcHBw$",
            "YKyQnOC5V1VGBUUiy3+cYg1ACUwGP",
            "nP6VMRgR0vdBWA",
        );
        assert!(verify_password("hunter2", stored).unwrap());
        assert!(!verify_password("hunter3", stored).unwrap());
    }

    #[test]
    fn malformed_hash_errors() {
        assert!(verify_password("x", "not-a-phc-string").is_err());
    }

    #[test]
    fn argon_with_covers_both_arms() {
        for fast in [false, true] {
            use rand::Rng;
            let mut salt_bytes = [0u8; 16];
            rand::rng().fill_bytes(&mut salt_bytes);
            let h = argon_with(fast)
                .hash_password_with_salt(b"pw", &salt_bytes)
                .unwrap()
                .to_string();
            let parsed = PasswordHash::new(&h).unwrap();
            assert!(argon_with(fast).verify_password(b"pw", &parsed).is_ok());
        }
    }
}
