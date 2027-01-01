use anyhow::Result;
use notifications::dismissable::{RaiseInput, Severity};
use pki::{PeerRole, SignedEnvelope};
use rusqlite::Connection;
use tracing::{info, warn};

use super::pki_dir;
use super::refusal::{PeerRefusal, refuse, refuse_unless};
use db::mesh as pdb;
use utils::time::now_secs_since_epoch as now_secs;

pub(crate) const METHOD: &str = "mesh/re-enroll";
const CHALLENGE_TTL_SECS: i64 = 120;
const SPIKE_WINDOW_SECS: i64 = 3_600;
const SPIKE_THRESHOLD: i64 = 6;
const SPIKE_KEY_PREFIX: &str = "mesh.re_enroll_spike";
const NOTIFY_SOURCE: &str = "mesh.re_enroll";

#[orca::object(no_schema, verbatim, no_clone)]
pub(crate) struct ReEnrollBody {
    pub(crate) system_id: String,
    #[orca(optional)]
    pub(crate) csr_client_pem: Option<String>,
    #[orca(optional)]
    pub(crate) csr_server_pem: Option<String>,
}

#[orca::object(no_schema, verbatim, no_clone)]
pub(crate) struct ReEnrollChallenge {
    pub(crate) nonce: String,
    pub(crate) expires_at: i64,
}

#[orca::object(no_schema, verbatim, no_clone)]
pub(crate) struct ReEnrolled {
    #[orca(rename = "client_cert_pem")]
    pub(crate) client: String,
    #[orca(rename = "server_cert_pem")]
    pub(crate) server: String,
    #[orca(rename = "ca_cert_pem")]
    pub(crate) ca: String,
}

#[orca::object(no_schema, verbatim, no_clone)]
#[orca(untagged)]
pub(crate) enum ReEnrollReply {
    Enrolled(ReEnrolled),
    Challenge(ReEnrollChallenge),
}

pub(crate) fn handle(env: &SignedEnvelope, own_id: &str) -> Result<ReEnrollReply> {
    let pki_d = pki_dir();
    refuse_unless!(
        pki::has_mesh_ca_key(&pki_d),
        "re-enrol refused: this member does not hold the mesh CA key"
    );
    let (body, signer) = pki::verify_envelope::<ReEnrollBody>(env)?;
    let key_fp = pki::bootstrap_pubkey_fingerprint(&signer);
    let now = now_secs();
    let conn = db::open_default()?;
    admit(&conn, &pki_d, &body.system_id, &key_fp, now)?;
    pki::leaf::ensure_not_self_renewal(own_id, &body.system_id)?;
    let Some(binding) = env.binding.as_ref() else {
        let challenge = ReEnrollChallenge {
            nonce: utils::id::new(),
            expires_at: now + CHALLENGE_TTL_SECS,
        };
        pdb::issue_reenroll_challenge(
            &conn,
            &body.system_id,
            &challenge.nonce,
            challenge.expires_at,
            now,
        )?;
        return Ok(ReEnrollReply::Challenge(challenge));
    };
    binding
        .verify(
            &signer,
            pki::EnvelopeRoute {
                method: METHOD,
                sender: &body.system_id,
                receiver: own_id,
            },
            env.payload.as_bytes(),
            now,
        )
        .map_err(|e| PeerRefusal::from(format!("re-enrol refused: bad challenge answer: {e:#}")))?;
    refuse_unless!(
        pdb::consume_reenroll_challenge(&conn, &binding.nonce, &body.system_id, now)?,
        "re-enrol refused: the challenge is unknown, expired or already used"
    );
    let (Some(client_csr), Some(server_csr)) = (&body.csr_client_pem, &body.csr_server_pem) else {
        refuse!("re-enrol refused: the answer carries no CSRs");
    };
    let (client_cert_pem, ca_cert_pem) =
        pki::sign_peer_csr(&pki_d, client_csr, &body.system_id, PeerRole::Client)?;
    let (server_cert_pem, _) =
        pki::sign_peer_csr(&pki_d, server_csr, &body.system_id, PeerRole::Server)?;
    audit(&conn, &body.system_id, &key_fp, now)?;
    Ok(ReEnrollReply::Enrolled(ReEnrolled {
        client: client_cert_pem,
        server: server_cert_pem,
        ca: ca_cert_pem,
    }))
}

fn admit(
    conn: &Connection,
    pki_d: &std::path::Path,
    system_id: &str,
    key_fp: &str,
    now: i64,
) -> Result<()> {
    refuse_unless!(
        !pdb::is_peer_forgotten(conn, system_id)?,
        "re-enrol refused: {system_id} was forgotten; rejoin with a join token"
    );
    let Some(peer) = pdb::list_peers(conn)?
        .into_iter()
        .find(|p| p.peer_id == system_id && p.departed_at.is_none())
    else {
        refuse!("re-enrol refused: {system_id} is not an active member; rejoin with a join token");
    };
    refuse_unless!(
        peer.pubkey_fp.as_deref() == Some(key_fp),
        "re-enrol refused: the signing key does not match the identity pinned for {system_id}"
    );
    refuse_unless!(
        !pki::revocation::bars_identity(
            &pdb::verified_revocations(conn, pki_d)?,
            system_id,
            peer.first_seen_at,
            key_fp
        ),
        "re-enrol refused: {system_id} or its identity key is revoked; rejoin with a join token"
    );
    let window = crate::trust_registry::max_offline(conn, pki_d);
    refuse_unless!(
        now - peer.last_seen_at <= window.secs(),
        "re-enrol refused: {system_id} was offline longer than the {}-day window; rejoin with a join token",
        window.days()
    );
    Ok(())
}

fn audit(conn: &Connection, system_id: &str, key_fp: &str, now: i64) -> Result<()> {
    info!(target: "audit", system = %system_id, key_fp = %key_fp, "mesh re-enrolment");
    let recent = pdb::record_reenrollment(conn, system_id, key_fp, now, now - SPIKE_WINDOW_SECS)?;
    if recent < SPIKE_THRESHOLD {
        return Ok(());
    }
    let input = RaiseInput {
        key: format!("{SPIKE_KEY_PREFIX}:{system_id}"),
        source: NOTIFY_SOURCE.to_owned(),
        kind: String::new(),
        subject: system_id.to_owned(),
        source_ref: Some(system_id.to_owned()),
        severity: Severity::Error,
        actionable: true,
        fix: Some(notifications::dismissable::Fix {
            url: None,
            remediation: Some(contract::Remediation::Automatic {
                tool: "systems.delete".to_owned(),
                args: contract::JsonAny::default(),
            }),
        }),
        title: format!("{system_id} re-enrolled {recent} times in the last hour"),
        body: Some(format!(
            "Identity key {key_fp} keeps re-enrolling. If this system is not restarting on \
             purpose, its identity key may be copied: kick it with `systems.delete`, then \
             rejoin it with a join token and rotate its identity with `systems.rotate_identity`."
        )),
        user_id: None,
    };
    if let Err(e) = notifications::dismissable::raise(&input) {
        warn!("[re-enroll] notify raise failed: {e:#}");
    }
    Ok(())
}

pub(crate) async fn rotate_identity(ctx: &contract::ToolCtx) -> Result<u32> {
    let pki_d = pki_dir();
    let own = system::host_identity::machine_id().to_owned();
    let new_key = pki::new_bootstrap_key();
    let key_fp = pki::bootstrap_pubkey_fingerprint(&new_key.verifying_key());
    let peers = db::pool::with_pooled_or_open(|conn| {
        Ok(pdb::list_peers(conn)?
            .into_iter()
            .filter(|p| p.departed_at.is_none() && p.peer_id != own)
            .map(|p| {
                let holder = crate::trust_registry::is_registered_secure(conn, &pki_d, &p.peer_id);
                (p.peer_id, holder)
            })
            .collect::<Vec<_>>())
    })?;
    let mut repinned = 0_u32;
    let mut holder_repinned = pki::has_mesh_ca_key(&pki_d);
    for (peer_id, holder) in peers {
        let id = match peer_id.parse::<system::system_id::SystemId>() {
            Ok(id) => id,
            Err(e) => {
                warn!("[re-enroll] {peer_id} did not take the new identity: {e}");
                continue;
            }
        };
        let args = serde_json::json!({ "subject": own, "identity_fp": key_fp });
        match crate::systems::forward::<contract::api::Mutation<crate::MeshInstance>>(
            &id,
            crate::systems::REPIN_TOOL,
            args,
            ctx,
        )
        .await
        {
            Ok(_) => {
                repinned += 1;
                holder_repinned |= holder;
            }
            Err(e) => warn!("[re-enroll] {peer_id} did not take the new identity: {e:#}"),
        }
    }
    anyhow::ensure!(
        holder_repinned,
        "identity rotation refused: no CA holder accepted the new identity; the old key stays"
    );
    db::pool::with_pooled_or_open(|conn| pdb::repin_peer_identity(conn, &own, &key_fp))?;
    pki::install_bootstrap_key(&pki_d, &new_key)?;
    info!(target: "audit", system = %own, key_fp = %key_fp, "mesh identity key rotated");
    Ok(repinned)
}

pub(crate) fn repin(ctx: &contract::ToolCtx, subject: &str, key_fp: &str) -> Result<()> {
    let relaying = ctx.service::<crate::RelayingPeer>().ok().map(|p| p.0);
    refuse_unless!(
        relaying.as_deref() == Some(subject),
        "repin refused: only {subject} itself may move its identity pin"
    );
    let moved =
        db::pool::with_pooled_or_open(|conn| pdb::repin_peer_identity(conn, subject, key_fp))?;
    refuse_unless!(moved, "repin refused: {subject} is not an active member");
    info!(target: "audit", system = %subject, key_fp = %key_fp, "mesh identity pin moved");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fresh_home::with_fresh_home_db as with_home_db;

    const HOLDER: &str = "holder-under-test";

    struct Member {
        id: String,
        key: pki::BootstrapKey,
    }

    fn holder_with_member(home: &std::path::Path) -> Member {
        system::host_identity::init(home).unwrap();
        let conn = db::open_default().unwrap();
        db::schema_fragments::apply_fragments(&conn).unwrap();
        pki::init_mesh_ca(&pki_dir(), HOLDER).unwrap();
        let member = Member {
            id: utils::id::new(),
            key: pki::new_bootstrap_key(),
        };
        let fp = pki::bootstrap_pubkey_fingerprint(&member.key.verifying_key());
        pdb::upsert_peer(
            &conn,
            pdb::PeerEndpoint {
                peer_id: &member.id,
                hostname: "member",
                addr: "127.0.0.1",
                port: 1,
            },
            Some(&fp),
            "",
        )
        .unwrap();
        member
    }

    fn ask(key: &pki::BootstrapKey, id: &str) -> SignedEnvelope {
        let body = ReEnrollBody {
            system_id: id.to_owned(),
            csr_client_pem: None,
            csr_server_pem: None,
        };
        pki::sign_envelope(key, &body).unwrap()
    }

    fn answer(member: &Member, challenge: &ReEnrollChallenge) -> SignedEnvelope {
        let csrs = pki::build_refresh_csrs(&member.id).unwrap();
        let body = ReEnrollBody {
            system_id: member.id.clone(),
            csr_client_pem: Some(csrs.client_csr),
            csr_server_pem: Some(csrs.server_csr),
        };
        pki::sign_bound_envelope(
            &member.key,
            &body,
            pki::EnvelopeRoute {
                method: METHOD,
                sender: &member.id,
                receiver: HOLDER,
            },
            &challenge.nonce,
            challenge.expires_at,
        )
        .unwrap()
    }

    fn challenge(member: &Member) -> ReEnrollChallenge {
        match handle(&ask(&member.key, &member.id), HOLDER).unwrap() {
            ReEnrollReply::Challenge(c) => c,
            ReEnrollReply::Enrolled(_) => panic!("expected a challenge"),
        }
    }

    fn refusal(env: &SignedEnvelope) -> String {
        match handle(env, HOLDER) {
            Ok(_) => "accepted".to_owned(),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_pinned_member_re_enrols_once_per_challenge() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let member = holder_with_member(dir.path());
            let c = challenge(&member);
            let env = answer(&member, &c);
            assert!(matches!(
                handle(&env, HOLDER).unwrap(),
                ReEnrollReply::Enrolled(_)
            ));
            let replay = refusal(&env);
            assert!(replay.contains("already used"), "got: {replay}");
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_wrong_key_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let member = holder_with_member(dir.path());
            let err = refusal(&ask(&pki::new_bootstrap_key(), &member.id));
            assert!(
                err.contains("does not match the identity pinned"),
                "got: {err}"
            );
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_revoked_system_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let member = holder_with_member(dir.path());
            let conn = db::open_default().unwrap();
            let own = system::host_identity::machine_id().to_owned();
            crate::trust_registry::grant(&conn, &pki_dir(), &own).unwrap();
            drop(conn);
            crate::cert_rotation::revoke_here(&member.id).unwrap();
            let err = refusal(&ask(&member.key, &member.id));
            assert!(err.contains("is revoked"), "got: {err}");
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_kicked_system_that_rejoined_with_a_token_re_enrols_after_thirteen_hours() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let old = holder_with_member(dir.path());
            let conn = db::open_default().unwrap();
            let own = system::host_identity::machine_id().to_owned();
            crate::trust_registry::grant(&conn, &pki_dir(), &own).unwrap();
            drop(conn);
            crate::cert_rotation::revoke_here(&old.id).unwrap();
            let rejoined = Member {
                id: old.id.clone(),
                key: pki::new_bootstrap_key(),
            };
            let new_fp = pki::bootstrap_pubkey_fingerprint(&rejoined.key.verifying_key());
            let conn = db::open_default().unwrap();
            conn.execute("DELETE FROM mesh_peers WHERE peer_id = ?1", [&old.id])
                .unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &rejoined.id,
                    hostname: "member",
                    addr: "127.0.0.1",
                    port: 1,
                },
                Some(&new_fp),
                "",
            )
            .unwrap();
            let now = now_secs();
            conn.execute(
                "UPDATE mesh_peers SET first_seen_at = ?1, last_seen_at = ?2 WHERE peer_id = ?3",
                rusqlite::params![now + 1, now - 13 * 3_600, rejoined.id],
            )
            .unwrap();
            drop(conn);
            let err = refusal(&ask(&old.key, &old.id));
            assert!(
                err.contains("does not match the identity pinned"),
                "got: {err}"
            );
            let c = challenge(&rejoined);
            assert!(matches!(
                handle(&answer(&rejoined, &c), HOLDER).unwrap(),
                ReEnrollReply::Enrolled(_)
            ));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_forgotten_system_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let member = holder_with_member(dir.path());
            let conn = db::open_default().unwrap();
            pdb::write_forget_tombstone(&conn, &member.id).unwrap();
            drop(conn);
            let err = refusal(&ask(&member.key, &member.id));
            assert!(err.contains("was forgotten"), "got: {err}");
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_system_past_the_max_offline_window_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let member = holder_with_member(dir.path());
            let conn = db::open_default().unwrap();
            let long_ago = now_secs() - 91 * 86_400;
            conn.execute(
                "UPDATE mesh_peers SET last_seen_at = ?1 WHERE peer_id = ?2",
                rusqlite::params![long_ago, member.id],
            )
            .unwrap();
            drop(conn);
            let err = refusal(&ask(&member.key, &member.id));
            assert!(err.contains("90-day window"), "got: {err}");
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn an_answer_to_another_systems_challenge_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        with_home_db(dir.path(), async {
            let member = holder_with_member(dir.path());
            let c = ReEnrollChallenge {
                nonce: utils::id::new(),
                expires_at: now_secs() + 60,
            };
            let err = refusal(&answer(&member, &c));
            assert!(err.contains("challenge is unknown"), "got: {err}");
        });
    }
}
