use anyhow::Result;
pub use contract::config_format::RequiredAuthority;
use rusqlite::Connection;

use crate::git::{CommitMeta, MergedCommit, Signature};

pub const PROPOSAL_EMAIL_PREFIX: &str = "orca+";
pub const PROPOSAL_EMAIL_DOMAIN: &str = "@orca.invalid";

#[derive::snake_aliases]
#[derive::orca_struct(
    eq,
    description = "An orca user a signed commit or an operator maps to."
)]
pub struct Approver {
    pub user_id: String,
    pub username: String,
    pub role: String,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum SignatureState {
    #[orca(description = "The signature verified against the configured allowed signers.")]
    Verified,
    Unsigned,
    #[orca(description = "Signed, but the signature did not verify.")]
    Unverified,
}

#[derive::snake_aliases]
#[derive::orca_struct(
    eq,
    description = "Who a commit maps to in orca, and how much it can authorize."
)]
pub struct CommitIdentity {
    pub commit: String,
    pub author_email: String,
    pub signature: SignatureState,
    #[orca(optional, description = "The verified signing principal.")]
    pub signer: Option<String>,
    #[orca(
        optional,
        description = "The orca user the verified signer is bound to."
    )]
    pub user: Option<Approver>,
    #[orca(
        optional,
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

#[must_use]
pub fn proposal_email(system_id: &str) -> String {
    format!("{PROPOSAL_EMAIL_PREFIX}{system_id}{PROPOSAL_EMAIL_DOMAIN}")
}

#[must_use]
pub fn is_proposal_identity(email: &str) -> bool {
    email.to_ascii_lowercase().ends_with(PROPOSAL_EMAIL_DOMAIN)
}

fn admitted_proposal(m: &MergedCommit, documents: &[String]) -> bool {
    let system = m
        .author_email
        .strip_prefix(PROPOSAL_EMAIL_PREFIX)
        .and_then(|rest| rest.strip_suffix(PROPOSAL_EMAIL_DOMAIN));
    system.is_some_and(utils::id::is_valid)
        && m.parents == 1
        && matches!(m.files.as_slice(), [one] if documents.contains(one))
}

fn merges_admitted_proposals(
    meta: &CommitMeta,
    user: Option<&Approver>,
    documents: &[String],
) -> Option<bool> {
    let proposals: Vec<&MergedCommit> = meta
        .merged
        .iter()
        .filter(|m| is_proposal_identity(&m.author_email))
        .collect();
    if proposals.is_empty() {
        return None;
    }
    let admin_signed = matches!(meta.signature, Signature::Verified { .. })
        && user.and_then(|u| authority_of_role(&u.role)).is_some();
    Some(
        admin_signed
            && proposals
                .into_iter()
                .all(|m| admitted_proposal(m, documents)),
    )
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
    let blocked = is_proposal_identity(&meta.author_email)
        || merges_admitted_proposals(meta, user.as_ref(), &crate::fleet_docs::known_paths())
            == Some(false);
    let authorizes = match (&user, signature) {
        _ if blocked => None,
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

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = "019a0000-0000-7000-8000-0000000000a1";
    const ROLLOUT: &str = "config/_fleet/rollout.toml";

    fn documents() -> Vec<String> {
        vec![ROLLOUT.to_owned()]
    }

    fn proposal(files: &[&str]) -> MergedCommit {
        MergedCommit {
            sha: "p".repeat(40),
            author_email: proposal_email(SYSTEM),
            parents: 1,
            files: files.iter().map(|f| (*f).to_owned()).collect(),
        }
    }

    fn commit(author: &str, signature: Signature, merged: Vec<MergedCommit>) -> CommitMeta {
        CommitMeta {
            sha: "m".repeat(40),
            author_email: author.to_owned(),
            subject: "merge".to_owned(),
            signature,
            merged,
        }
    }

    fn admin() -> Approver {
        Approver {
            user_id: "u".to_owned(),
            username: "maria".to_owned(),
            role: "admin".to_owned(),
        }
    }

    fn signed() -> Signature {
        Signature::Verified {
            signer: "maria@example.net".to_owned(),
        }
    }

    fn admitted(meta: &CommitMeta, user: Option<&Approver>) -> Option<bool> {
        merges_admitted_proposals(meta, user, &documents())
    }

    #[test]
    fn the_proposal_identity_never_authorizes_even_when_unsigned_commits_may() {
        assert!(is_proposal_identity(&proposal_email(SYSTEM)));
        assert!(is_proposal_identity("ORCA+x@ORCA.INVALID"));
        assert!(!is_proposal_identity("maria@example.net"));
        let conn = Connection::open_in_memory().unwrap();
        let direct = commit(&proposal_email(SYSTEM), Signature::Unsigned, Vec::new());
        assert_eq!(identify(&conn, &direct, false).unwrap().authorizes, None);
        let human = commit("maria@example.net", Signature::Unsigned, Vec::new());
        assert_eq!(
            identify(&conn, &human, false).unwrap().authorizes,
            Some(RequiredAuthority::Admin),
            "everything else is as before"
        );
        let unsigned_merge = commit(
            "maria@example.net",
            Signature::Unsigned,
            vec![proposal(&[ROLLOUT])],
        );
        assert_eq!(
            identify(&conn, &unsigned_merge, false).unwrap().authorizes,
            None
        );
    }

    #[test]
    fn a_proposal_lands_only_through_an_admin_signed_merge_of_its_one_document() {
        let good = commit("maria@example.net", signed(), vec![proposal(&[ROLLOUT])]);
        assert_eq!(admitted(&good, Some(&admin())), Some(true));
        assert_eq!(admitted(&good, None), Some(false));
        let member = Approver {
            role: "member".to_owned(),
            ..admin()
        };
        assert_eq!(admitted(&good, Some(&member)), Some(false));
        let unsigned = commit(
            "maria@example.net",
            Signature::Unsigned,
            vec![proposal(&[ROLLOUT])],
        );
        assert_eq!(admitted(&unsigned, Some(&admin())), Some(false));
        let extra = commit(
            "maria@example.net",
            signed(),
            vec![proposal(&[ROLLOUT, "config/host/services.toml"])],
        );
        assert_eq!(admitted(&extra, Some(&admin())), Some(false));
        let other_file = commit(
            "maria@example.net",
            signed(),
            vec![proposal(&["config/host/services.toml"])],
        );
        assert_eq!(admitted(&other_file, Some(&admin())), Some(false));
        let mut forged = proposal(&[ROLLOUT]);
        forged.author_email = "orca+not-an-id@orca.invalid".to_owned();
        let forged = commit("maria@example.net", signed(), vec![forged]);
        assert_eq!(admitted(&forged, Some(&admin())), Some(false));
        let mut nested = proposal(&[ROLLOUT]);
        nested.parents = 2;
        let nested = commit("maria@example.net", signed(), vec![nested]);
        assert_eq!(admitted(&nested, Some(&admin())), Some(false));
        let plain = commit("maria@example.net", signed(), Vec::new());
        assert_eq!(admitted(&plain, Some(&admin())), None);
    }
}
