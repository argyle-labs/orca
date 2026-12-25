use anyhow::Result;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::git::{CommitMeta, Signature};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "The authority a change needs. `admin` changes apply from any commit on the configured branch; `elevated` and `billable` changes need an approver with the `super-admin` role."
)]
pub enum RequiredAuthority {
    Admin,
    Elevated,
    Billable,
}

impl RequiredAuthority {
    #[must_use]
    pub const fn required_role(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Elevated | Self::Billable => "super-admin",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DeclaredNoun {
    pub noun: &'static str,
    pub authority: RequiredAuthority,
}

inventory::collect!(DeclaredNoun);

#[must_use]
pub fn noun_authority(noun: &str) -> RequiredAuthority {
    inventory::iter::<DeclaredNoun>
        .into_iter()
        .filter(|d| d.noun == noun)
        .map(|d| d.authority)
        .max()
        .unwrap_or(RequiredAuthority::Admin)
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "An orca user a commit or an operator maps to.")]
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
    #[schemars(
        description = "The orca user the commit maps to: the verified signer, or the author email when unsigned commits are trusted."
    )]
    pub user: Option<Approver>,
    #[schemars(description = "The highest authority this commit carries on its own.")]
    pub authorizes: RequiredAuthority,
}

fn approver(conn: &Connection, email: &str) -> Result<Option<Approver>> {
    Ok(
        identities::users::find_by_email(conn, email)?.map(|u| Approver {
            user_id: u.id,
            username: u.username,
            role: u.role,
        }),
    )
}

#[must_use]
pub fn authority_of_role(role: &str) -> RequiredAuthority {
    if contract::roles::satisfies(role, RequiredAuthority::Billable.required_role()) {
        RequiredAuthority::Billable
    } else {
        RequiredAuthority::Admin
    }
}

pub fn identify(
    conn: &Connection,
    meta: &CommitMeta,
    require_signed: bool,
) -> Result<CommitIdentity> {
    let (signature, trusted_email) = match &meta.signature {
        Signature::Verified { signer } => (SignatureState::Verified, Some(signer.as_str())),
        Signature::Unsigned => (
            SignatureState::Unsigned,
            (!require_signed).then_some(meta.author_email.as_str()),
        ),
        Signature::Unverified { .. } => (SignatureState::Unverified, None),
    };
    let user = trusted_email
        .map(|e| approver(conn, e))
        .transpose()?
        .flatten();
    let authorizes = user
        .as_ref()
        .map_or(RequiredAuthority::Admin, |u| authority_of_role(&u.role));
    Ok(CommitIdentity {
        commit: meta.sha.clone(),
        author_email: meta.author_email.clone(),
        signature,
        user,
        authorizes,
    })
}
