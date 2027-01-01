use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

use anyhow::{Context, Result};
use contract::OrcaError;

use super::link::TrustAnchor;

pub const INVITE_TTL_SECS: i64 = 600;

#[orca::object(
    eq,
    description = "What an invite token carries: the inviter's trust anchor and a one-time nonce."
)]
pub struct InviteBody {
    pub anchor: TrustAnchor,
    pub nonce: String,
    pub expires_at: i64,
}

#[orca::object(
    eq,
    description = "What the invited mesh sends back to open its half of the link."
)]
pub struct Handshake {
    pub link_id: String,
    pub nonce: String,
    pub anchor: TrustAnchor,
}

#[derive(Debug, Default)]
pub struct Issued {
    nonces: BTreeMap<String, i64>,
}

impl Issued {
    pub fn issue(&mut self, anchor: TrustAnchor, now: i64) -> InviteBody {
        self.nonces.retain(|_, expires| *expires > now);
        let body = InviteBody {
            anchor,
            nonce: utils::id::new(),
            expires_at: now + INVITE_TTL_SECS,
        };
        self.nonces.insert(body.nonce.clone(), body.expires_at);
        body
    }

    pub fn redeem(&mut self, nonce: &str, now: i64) -> Result<()> {
        match self.nonces.remove(nonce) {
            Some(expires) if expires > now => Ok(()),
            Some(_) => Err(expired()),
            None => Err(OrcaError::forbidden(
                "the invite was never issued here or is already used",
            )
            .with_code("federation.invite_used")
            .into()),
        }
    }
}

fn expired() -> anyhow::Error {
    OrcaError::forbidden("the invite has expired")
        .with_code("federation.invite_expired")
        .into()
}

pub static ISSUED: LazyLock<Mutex<Issued>> = LazyLock::new(Mutex::default);

pub fn seal(body: &InviteBody, key: &pki::BootstrapKey) -> Result<String> {
    let envelope = pki::sign_envelope(key, body).context("sign invite")?;
    Ok(utils::encoding::base64url_encode(
        serde_json::to_string(&envelope)?.as_bytes(),
    ))
}

pub fn open(token: &str, now: i64) -> Result<InviteBody> {
    let bad = || OrcaError::invalid_field("token", "not a mesh link invite");
    let raw = utils::encoding::base64url_decode(token.trim()).map_err(|_| bad())?;
    let envelope: pki::SignedEnvelope = serde_json::from_slice(&raw).map_err(|_| bad())?;
    let (body, verifying) = pki::verify_envelope::<InviteBody>(&envelope).map_err(|_| bad())?;
    if pki::bootstrap_pubkey_fingerprint(&verifying) != body.anchor.signer_fp {
        return Err(bad());
    }
    if body.expires_at <= now {
        return Err(expired());
    }
    Ok(body)
}
