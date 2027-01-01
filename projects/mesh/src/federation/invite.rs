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
    #[orca(description = "The CA fingerprint of the one mesh that may redeem it.")]
    pub expected_ca_fp: String,
}

#[orca::object(
    eq,
    description = "What the invited mesh sends back to open its half of the link."
)]
pub struct FederationHandshake {
    pub link_id: String,
    pub nonce: String,
    pub anchor: TrustAnchor,
}

#[derive(Debug, Clone)]
struct PendingInvite {
    expires_at: i64,
    expected_ca_fp: String,
}

#[derive(Debug, Default)]
pub struct Issued {
    nonces: BTreeMap<String, PendingInvite>,
}

impl Issued {
    pub fn prune(&mut self, now: i64) -> Vec<String> {
        let expired: Vec<String> = self
            .nonces
            .iter()
            .filter(|(_, p)| p.expires_at <= now)
            .map(|(nonce, _)| nonce.clone())
            .collect();
        for nonce in &expired {
            self.nonces.remove(nonce);
        }
        expired
    }

    pub fn issue(&mut self, anchor: TrustAnchor, expected_ca_fp: String, now: i64) -> InviteBody {
        let body = InviteBody {
            anchor,
            nonce: utils::id::new(),
            expires_at: now + INVITE_TTL_SECS,
            expected_ca_fp: expected_ca_fp.clone(),
        };
        self.nonces.insert(
            body.nonce.clone(),
            PendingInvite {
                expires_at: body.expires_at,
                expected_ca_fp,
            },
        );
        body
    }

    pub fn redeem(&mut self, nonce: &str, from_ca_fp: &str, now: i64) -> Result<()> {
        let Some(pending) = self.nonces.get(nonce).cloned() else {
            return Err(OrcaError::forbidden(
                "the invite was never issued here or is already used",
            )
            .with_code("federation.invite_used")
            .into());
        };
        if pending.expires_at <= now {
            self.nonces.remove(nonce);
            return Err(expired());
        }
        if pending.expected_ca_fp != from_ca_fp {
            return Err(OrcaError::forbidden(
                "the handshake came from a CA this invite is not pinned to",
            )
            .with_code("federation.wrong_anchor")
            .into());
        }
        self.nonces.remove(nonce);
        Ok(())
    }

    pub fn revoke(&mut self, nonce: &str) -> bool {
        self.nonces.remove(nonce).is_some()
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

pub fn close_window(nonce: &str) {
    crate::federation_transport::close_invite_window(nonce);
}
