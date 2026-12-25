use anyhow::Result;
pub use contract::config_format::RequiredAuthority;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::git::{CommitMeta, Signature};

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "An orca user a signed commit or an operator maps to.")]
pub struct Approver {
    pub user_id: String,
    pub username: String,
    pub role: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignatureState {
    #[schemars(description = "The signature verified against the configured allowed signers.")]
    Verified,
    Unsigned,
    #[schemars(description = "Signed, but the signature did not verify.")]
    Unverified,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Who a commit maps to in orca, and how much it can authorize.")]
pub struct CommitIdentity {
    pub commit: String,
    pub author_email: String,
    pub signature: SignatureState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The verified signing principal.")]
    pub signer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The orca user the verified signer is bound to.")]
    pub user: Option<Approver>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The highest authority this commit carries on its own; absent when it carries none."
    )]
    pub authorizes: Option<RequiredAuthority>,
}

#[must_use]
pub fn authority_of_role(role: &str) -> Option<RequiredAuthority> {
    if contract::roles::satisfies(role, RequiredAuthority::Billable.required_role()) {
        Some(RequiredAuthority::Billable)
    } else if contract::roles::satisfies(role, RequiredAuthority::Admin.required_role()) {
        Some(RequiredAuthority::Admin)
    } else {
        None
    }
}

pub fn identify(
    conn: &Connection,
    meta: &CommitMeta,
    require_signed: bool,
) -> Result<CommitIdentity> {
    let (signature, signer) = match &meta.signature {
        Signature::Verified { signer } => (SignatureState::Verified, Some(signer.clone())),
        Signature::Unsigned => (SignatureState::Unsigned, None),
        Signature::Unverified { .. } => (SignatureState::Unverified, None),
    };
    let user = signer
        .as_deref()
        .map(|s| crate::signers::user_for(conn, s))
        .transpose()?
        .flatten()
        .map(|u| Approver {
            user_id: u.id,
            username: u.username,
            role: u.role,
        });
    let authorizes = match (&user, signature) {
        (Some(u), _) => authority_of_role(&u.role),
        (None, SignatureState::Unsigned | SignatureState::Verified) if !require_signed => {
            Some(RequiredAuthority::Admin)
        }
        (None, _) => None,
    };
    Ok(CommitIdentity {
        commit: meta.sha.clone(),
        author_email: meta.author_email.clone(),
        signature,
        signer,
        user,
        authorizes,
    })
}
